//! Automatiska tester för #315: isolerad pluginproxy, sandbox-CSP, Origin: null och maskad biljett i loggen.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::extract::Request as AxumRequest;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{any, get};
use axum::{Json, Router};
use grundbok_core::auth::hash_token;
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::modul::ModulRegistry;
use grundbok_core::{Bolagsform, Db, FileStore, Metod};
use grundbok_server::events::EventBus;
use grundbok_server::logg;
use grundbok_server::losenord::Aterstallning;
use grundbok_server::plugin::korning::PluginHanterare;
use grundbok_server::plugin::manifest::InstalleratPlugin;
use grundbok_server::plugin::proxy::PLUGIN_CSP;
use grundbok_server::{build_router, AppState};
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;

const SERVICE_TOKEN: &str = "test-service-token-315";

async fn starta_latsasplugin_http() -> SocketAddr {
    let app = Router::new()
        .route(
            "/echo",
            any(|req: AxumRequest| async move {
                let hdrs = req.headers().clone();
                let metod = req.method().to_string();
                let mut map = serde_json::Map::new();
                for (k, v) in &hdrs {
                    map.insert(k.as_str().to_string(), Value::String(v.to_str().unwrap_or("").to_string()));
                }
                let body = to_bytes(req.into_body(), 64 * 1024).await.unwrap_or_default();
                let mut resp = Json(json!({
                    "metod": metod,
                    "headers": map,
                    "body": String::from_utf8_lossy(&body),
                }))
                .into_response();
                // Försök lätta på CSP och sätta cookie — proxyn måste stoppa detta!
                resp.headers_mut().insert(
                    header::CONTENT_SECURITY_POLICY,
                    "default-src * 'unsafe-eval'".parse().unwrap(),
                );
                resp.headers_mut()
                    .insert(header::SET_COOKIE, "ond_cookie=1; Path=/".parse().unwrap());
                resp.headers_mut()
                    .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*".parse().unwrap());
                resp
            }),
        )
        .route(
            "/download",
            get(|| async {
                (
                    [
                        (header::CONTENT_TYPE, "application/pdf"),
                        (header::CONTENT_DISPOSITION, "attachment; filename=\"lonebesked.pdf\""),
                    ],
                    b"%PDF-1.4 test".as_slice(),
                )
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

fn installera_proxy_plugin(data_dir: &Path, port: u16, token_fil: &Path) {
    let plugin_dir = data_dir.join("plugins").join("lon");
    let ver_dir = plugin_dir.join("1.0.0");
    std::fs::create_dir_all(&ver_dir).unwrap();
    std::fs::create_dir_all(plugin_dir.join("data")).unwrap();

    #[cfg(unix)]
    let startprogram = {
        use std::os::unix::fs::PermissionsExt;
        let fil = ver_dir.join("run.sh");
        std::fs::write(
            &fil,
            format!(
                "#!/bin/sh\nIFS= read -r line\nprintf '%s' \"$line\" > \"{}\"\necho {port}\nwhile IFS= read -r _; do :; done\n",
                token_fil.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fil, std::fs::Permissions::from_mode(0o755)).unwrap();
        "run.sh".to_string()
    };
    #[cfg(windows)]
    let startprogram = {
        let fil = ver_dir.join("run.cmd");
        std::fs::write(
            &fil,
            format!(
                "@echo off\r\nset /p line=\r\n>\"{}\" echo %line%\r\necho {port}\r\npause >nul\r\n",
                token_fil.display()
            ),
        )
        .unwrap();
        "run.cmd".to_string()
    };

    let info = InstalleratPlugin {
        namn: "lon".to_string(),
        titel: "Löneplugin".to_string(),
        version: "1.0.0".to_string(),
        tidigare_version: None,
        repo: "bnegt/grundbok_lon".to_string(),
        github_repo_id: 99,
        officiell: true,
        ratter: vec!["las".into(), "skriv".into()],
        former: vec![],
        startprogram,
        installerad: "2026-01-01T00:00:00Z".to_string(),
        uppdaterad: None,
    };
    std::fs::write(
        plugin_dir.join("installerat.json"),
        serde_json::to_string_pretty(&info).unwrap(),
    )
    .unwrap();
}

async fn skicka(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let req = match body {
        Some(s) => b.body(Body::from(s.to_string())).unwrap(),
        None => b.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let hdrs = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap().to_vec();
    (status, hdrs, bytes)
}

#[test]
fn maska_sokvag_doljer_biljett() {
    assert_eq!(logg::maska_sokvag("/plugin/lon/hemlig123456"), "/plugin/lon/***");
    assert_eq!(logg::maska_sokvag("/plugin/lon/hemlig123456/"), "/plugin/lon/***/");
    assert_eq!(
        logg::maska_sokvag("/plugin/lon/hemlig123456/anstallda/1"),
        "/plugin/lon/***/anstallda/1"
    );
    assert_eq!(logg::maska_sokvag("/api/v1/companies/1"), "/api/v1/companies/1");
}

#[tokio::test]
async fn plugin_proxy_headers_origin_null_och_loggmaskning() {
    let dir = TempDir::new().unwrap();
    let backend = starta_latsasplugin_http().await;
    let token_fil = dir.path().join("plugins/lon/data/handshake.json");
    installera_proxy_plugin(dir.path(), backend.port(), &token_fil);

    let db = Db::connect_memory().await.unwrap();
    let store = FileStore::new(dir.path().join(grundbok_core::demo::FILKATALOG)).unwrap();
    let plugins = PluginHanterare::med_tider(Duration::from_secs(5), Duration::from_millis(100));
    let state = Arc::new(AppState {
        db: db.clone(),
        store,
        moduler: ModulRegistry::new(),
        events: EventBus::new(),
        service_token_hash: hash_token(SERVICE_TOKEN),
        local_mode: true,
        servernamn: vec![],
        sessioner: Default::default(),
        avslut: Default::default(),
        aterstallning: Aterstallning::i_katalog(dir.path()),
        plugins: plugins.clone(),
    });
    let app = build_router(state.clone());

    let anna_id = foretag::skapa_anvandare(&db, "anna", "Anna Admin", "anna@example.se", "Hemligt123!")
        .await
        .unwrap();
    let f = foretag::skapa_foretag(
        &db,
        anna_id,
        NyttForetag {
            namn: "Proxy AB".into(),
            orgnr: "556000-1111".into(),
            form: Bolagsform::Ab,
            metod: Metod::Faktura,
            momsregistrerad: true,
            momsperiod: Some("kvartal".into()),
            ar_borjar: None,
        },
    )
    .await
    .unwrap();

    // Logga in Anna, aktivera pluginet och skapa biljett.
    let (st, hdrs, _) = skicka(
        &app,
        Method::POST,
        "/api/v1/auth/session",
        &[
            ("host", "127.0.0.1:8100"),
            ("origin", "http://127.0.0.1:8100"),
            ("content-type", "application/json"),
        ],
        Some(r#"{"anvandarnamn":"anna","losenord":"Hemligt123!"}"#),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let cookie = hdrs
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();

    let (st, _, _) = skicka(
        &app,
        Method::POST,
        &format!("/api/v1/companies/{}/plugins/lon/activate", f.id),
        &[
            ("host", "127.0.0.1:8100"),
            ("origin", "http://127.0.0.1:8100"),
            ("cookie", &cookie),
        ],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, body) = skicka(
        &app,
        Method::POST,
        &format!("/api/v1/companies/{}/plugins/lon/session", f.id),
        &[
            ("host", "127.0.0.1:8100"),
            ("origin", "http://127.0.0.1:8100"),
            ("cookie", &cookie),
        ],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let sess: Value = serde_json::from_slice(&body).unwrap();
    let biljett = sess["biljett"].as_str().unwrap().to_string();
    let handshake: Value = serde_json::from_str(&std::fs::read_to_string(&token_fil).unwrap()).unwrap();
    let hemlighet = handshake["hemlighet"].as_str().unwrap();

    // 1. Proxat POST-anrop med Origin: null, Cookie och Authorization -> Cookie/Auth tas bort, CSP tvingas på!
    let (st, resp_hdrs, resp_body) = skicka(
        &app,
        Method::POST,
        &format!("/plugin/lon/{biljett}/echo"),
        &[
            ("host", "127.0.0.1:8100"),
            ("origin", "null"),
            ("cookie", &cookie),
            ("authorization", "Bearer hemlig-token"),
            ("content-type", "application/x-www-form-urlencoded"),
        ],
        Some("namn=Anna"),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let csp = resp_hdrs.get(header::CONTENT_SECURITY_POLICY).unwrap().to_str().unwrap();
    assert_eq!(csp, PLUGIN_CSP);
    assert!(!csp.contains("allow-same-origin"));
    assert!(resp_hdrs.get(header::SET_COOKIE).is_none());
    assert!(resp_hdrs.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
    assert_eq!(resp_hdrs.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(), "nosniff");
    assert_eq!(resp_hdrs.get(header::REFERRER_POLICY).unwrap(), "no-referrer");

    let eko: Value = serde_json::from_slice(&resp_body).unwrap();
    assert_eq!(eko["metod"], "POST");
    assert_eq!(eko["body"], "namn=Anna");
    assert!(eko["headers"].get("cookie").is_none());
    assert!(eko["headers"].get("authorization").is_none());
    assert_eq!(eko["headers"]["x-grundbok-secret"], hemlighet);
    assert_eq!(eko["headers"]["x-grundbok-company-id"], f.id.to_string());
    assert_eq!(eko["headers"]["x-grundbok-user-id"], anna_id.to_string());
    assert_eq!(eko["headers"]["x-grundbok-user-name"], "anna");
    assert_eq!(eko["headers"]["x-grundbok-user-rights"], "las,skriv");
    assert_eq!(eko["headers"]["x-grundbok-ticket"], biljett);
    assert_eq!(eko["headers"]["x-grundbok-base-path"], format!("/plugin/lon/{biljett}"));

    // 2. Nedladdning fungerar och får också sandbox-CSP.
    let (st, dl_hdrs, dl_bytes) = skicka(
        &app,
        Method::GET,
        &format!("/plugin/lon/{biljett}/download"),
        &[("host", "127.0.0.1:8100"), ("origin", "null")],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dl_hdrs.get(header::CONTENT_SECURITY_POLICY).unwrap(), PLUGIN_CSP);
    assert!(dl_bytes.starts_with(b"%PDF-1.4"));

    // 3. Origin: null nekas alltid utanför /plugin/!
    let (st, _, _) = skicka(
        &app,
        Method::GET,
        &format!("/api/v1/companies/{}", f.id),
        &[
            ("host", "127.0.0.1:8100"),
            ("origin", "null"),
            ("cookie", &cookie),
        ],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 4. Felsvar på /plugin/ får också sandbox-CSP, och biljetten maskas i händelseloggen!
    let hemlig_ogiltig = "hemlig-biljett-som-aldrig-far-loggas";
    let (st, fel_hdrs, _) = skicka(
        &app,
        Method::GET,
        &format!("/plugin/lon/{hemlig_ogiltig}/sida"),
        &[("host", "127.0.0.1:8100"), ("origin", "null")],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(fel_hdrs.get(header::CONTENT_SECURITY_POLICY).unwrap(), PLUGIN_CSP);

    let logg_rader: Vec<(String,)> = sqlx::query_as("SELECT kommando FROM handelse")
        .fetch_all(db.pool())
        .await
        .unwrap();
    assert!(
        logg_rader.iter().all(|(k,)| !k.contains(hemlig_ogiltig)),
        "biljetten läckte till händelseloggen: {logg_rader:?}"
    );
    assert!(
        logg_rader.iter().any(|(k,)| k == "GET /plugin/lon/***/sida"),
        "saknar maskad sökväg i händelseloggen: {logg_rader:?}"
    );

    // 5. Samma flöde bakom en HTTPS-proxy med --server-name.
    let proxy_app = build_router(Arc::new(AppState {
        local_mode: false,
        servernamn: vec!["bokforing.example.se".to_string()],
        ..(*state).clone()
    }));
    let (st, _, _) = skicka(
        &proxy_app,
        Method::POST,
        &format!("/plugin/lon/{biljett}/echo"),
        &[
            ("host", "bokforing.example.se"),
            ("x-forwarded-proto", "https"),
            ("origin", "null"),
        ],
        Some("ok"),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Origin: null utanför /plugin/ nekas även bakom HTTPS-proxy!
    let (st, _, _) = skicka(
        &proxy_app,
        Method::GET,
        &format!("/api/v1/companies/{}", f.id),
        &[
            ("host", "bokforing.example.se"),
            ("x-forwarded-proto", "https"),
            ("origin", "null"),
        ],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    plugins.stoppa_alla();
}
