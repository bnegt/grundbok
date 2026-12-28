//! Tester för #314: pluginprocesser, behörighet, biljetter, krasch/omstart, återgång och grundbok.service.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use grundbok_core::auth::hash_token;
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::modul::ModulRegistry;
use grundbok_core::{Bolagsform, Db, FileStore, Metod};
use grundbok_server::events::EventBus;
use grundbok_server::losenord::Aterstallning;
use grundbok_server::plugin::korning::{PluginHanterare, ProcessStatus, MAX_OMSTARTER};
use grundbok_server::plugin::manifest::InstalleratPlugin;
use grundbok_server::{build_router, AppState};
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;

const SERVICE_TOKEN: &str = "test-service-token-314";

async fn anrop(
    app: &axum::Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value, axum::http::HeaderMap) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "127.0.0.1:8100")
        .header(header::ORIGIN, "http://127.0.0.1:8100");
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = match body {
        Some(v) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(v.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let hdrs = resp.headers().clone();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, val, hdrs)
}

fn skapa_skript(path: &Path, innehall_unix: &str, innehall_win: &str) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = innehall_win;
        let fil = path.join("run.sh");
        std::fs::write(&fil, format!("#!/bin/sh\n{innehall_unix}\n")).unwrap();
        std::fs::set_permissions(&fil, std::fs::Permissions::from_mode(0o755)).unwrap();
        "run.sh".to_string()
    }
    #[cfg(windows)]
    {
        let _ = innehall_unix;
        let fil = path.join("run.cmd");
        std::fs::write(&fil, format!("@echo off\r\n{innehall_win}\r\n")).unwrap();
        "run.cmd".to_string()
    }
}

fn installera_lokalt_plugin(
    data_dir: &Path,
    namn: &str,
    version: &str,
    ratter: &[&str],
    innehall_unix: &str,
    innehall_win: &str,
) -> InstalleratPlugin {
    let plugin_dir = data_dir.join("plugins").join(namn);
    let ver_dir = plugin_dir.join(version);
    std::fs::create_dir_all(&ver_dir).unwrap();
    std::fs::create_dir_all(plugin_dir.join("data")).unwrap();
    let startprogram = skapa_skript(&ver_dir, innehall_unix, innehall_win);
    let info = InstalleratPlugin {
        namn: namn.to_string(),
        titel: format!("Testplugin {namn}"),
        version: version.to_string(),
        tidigare_version: None,
        repo: format!("bnegt/grundbok_{namn}"),
        github_repo_id: 12345,
        officiell: true,
        ratter: ratter.iter().map(|s| s.to_string()).collect(),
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
    info
}

async fn bygg_testapp(dir: &Path, plugins: PluginHanterare) -> (Arc<AppState>, axum::Router) {
    let db = Db::connect_memory().await.unwrap();
    let store = FileStore::new(dir.join(grundbok_core::demo::FILKATALOG)).unwrap();
    let state = Arc::new(AppState {
        db,
        store,
        moduler: ModulRegistry::new(),
        events: EventBus::new(),
        service_token_hash: hash_token(SERVICE_TOKEN),
        local_mode: true,
        servernamn: vec![],
        sessioner: Default::default(),
        avslut: Default::default(),
        aterstallning: Aterstallning::i_katalog(dir),
        plugins,
    });
    let app = build_router(state.clone());
    (state, app)
}

#[tokio::test]
async fn plugin_behorighet_biljetter_bokforing_och_uppdatering() {
    let dir = TempDir::new().unwrap();
    let plugins = PluginHanterare::med_tider(Duration::from_secs(5), Duration::from_millis(100));
    let (state, app) = bygg_testapp(dir.path(), plugins.clone()).await;

    // Skapa admin (anna) och läsare (kalle) samt två företag.
    let anna_id = foretag::skapa_anvandare(&state.db, "anna", "Anna Admin", "anna@example.se", "Hemligt123!").await.unwrap();
    let kalle_id = foretag::skapa_anvandare(&state.db, "kalle", "Kalle Läsare", "kalle@example.se", "Hemligt123!").await.unwrap();
    let f1 = foretag::skapa_foretag(
        &state.db,
        anna_id,
        NyttForetag {
            namn: "Testbolag 1 AB".into(),
            orgnr: "556000-0001".into(),
            form: Bolagsform::Ab,
            metod: Metod::Faktura,
            momsregistrerad: true,
            momsperiod: Some("kvartal".into()),
            ar_borjar: None,
        },
    )
    .await
    .unwrap();
    let f2 = foretag::skapa_foretag(
        &state.db,
        anna_id,
        NyttForetag {
            namn: "Testbolag 2 AB".into(),
            orgnr: "556000-0002".into(),
            form: Bolagsform::Ab,
            metod: Metod::Faktura,
            momsregistrerad: true,
            momsperiod: Some("kvartal".into()),
            ar_borjar: None,
        },
    )
    .await
    .unwrap();
    // Installera ett litet plugin som dumpar startuppgifterna från stdin till en fil, skriver port och väntar på EOF.
    let token_fil = dir.path().join("plugins/lon/data/handshake.json");
    installera_lokalt_plugin(
        dir.path(),
        "lon",
        "1.0.0",
        &["las", "skriv"],
        &format!("IFS= read -r line; printf '%s' \"$line\" > \"{}\"; echo 49123; while IFS= read -r _; do :; done", token_fil.display()),
        &format!("set /p line=& >\"{}\" echo !line!& echo 49123& pause >nul", token_fil.display()),
    );

    // Logga in Anna i webbklienten.
    let (st, _, hdrs) = anrop(
        &app,
        Method::POST,
        "/api/v1/auth/session",
        &[],
        Some(json!({ "anvandarnamn": "anna", "losenord": "Hemligt123!" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let anna_cookie = hdrs
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();

    // Anna lägger till Kalle med bara läsrätt i företag 1.
    let (st, _, _) = anrop(
        &app,
        Method::POST,
        &format!("/api/v1/companies/{}/members", f1.id),
        &[("cookie", &anna_cookie)],
        Some(json!({ "anvandarnamn": "kalle", "roll": "las" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // Logga in Kalle i webbklienten.
    let (st, _, hdrs) = anrop(
        &app,
        Method::POST,
        "/api/v1/auth/session",
        &[],
        Some(json!({ "anvandarnamn": "kalle", "losenord": "Hemligt123!" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let kalle_cookie = hdrs
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();

    // Kalle (bara läsrätt) får inte aktivera pluginet.
    let (st, _, _) = anrop(
        &app,
        Method::POST,
        &format!("/api/v1/companies/{}/plugins/lon/activate", f1.id),
        &[("cookie", &kalle_cookie)],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // Anna (admin) aktiverar pluginet i företag 1 -> startar processen.
    let (st, body, _) = anrop(
        &app,
        Method::POST,
        &format!("/api/v1/companies/{}/plugins/lon/activate", f1.id),
        &[("cookie", &anna_cookie)],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "aktivering misslyckades: {body}");
    assert_eq!(body["process"]["status"], "kor");
    assert_eq!(body["process"]["port"], 49123);

    // Läs token som skickades på standard in.
    let handshake: Value = serde_json::from_str(&std::fs::read_to_string(&token_fil).unwrap()).unwrap();
    let plugin_token = handshake["token"].as_str().unwrap().to_string();
    let plugin_auth = format!("Bearer {plugin_token}");
    assert!(!handshake["hemlighet"].as_str().unwrap().is_empty());

    // 1. Fel företag (företag 2 där pluginet inte är aktiverat) -> 401.
    let (st, _, _) = anrop(
        &app,
        Method::GET,
        &format!("/api/v1/companies/{}", f2.id),
        &[("authorization", &plugin_auth)],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 2. Rätt företag: läsning utan biljett fungerar, men skrivning utan biljett nekas (401).
    let (st, _, _) = anrop(
        &app,
        Method::GET,
        &format!("/api/v1/companies/{}", f1.id),
        &[("authorization", &plugin_auth)],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let bokfor_cmd = json!({
        "command": "bokfor_verifikation",
        "payload": {
            "datum": "2026-01-15",
            "text": "Lön januari",
            "motpart": "Anställd",
            "rader": [
                { "konto": 7210, "ore": 3000000 },
                { "konto": 1930, "ore": -3000000 }
            ]
        }
    });
    let (st, _, _) = anrop(
        &app,
        Method::POST,
        &format!("/api/v1/companies/{}/commands", f1.id),
        &[("authorization", &plugin_auth)],
        Some(bokfor_cmd.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 3. Anna hämtar en biljett -> dry_run + riktig bokföring med Idempotency-Key fungerar.
    let (st, sess, _) = anrop(
        &app,
        Method::POST,
        &format!("/api/v1/companies/{}/plugins/lon/session", f1.id),
        &[("cookie", &anna_cookie)],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let anna_biljett = sess["biljett"].as_str().unwrap().to_string();

    let (st, dry, _) = anrop(
        &app,
        Method::POST,
        &format!("/api/v1/companies/{}/commands?dry_run=true", f1.id),
        &[
            ("authorization", &plugin_auth),
            ("x-plugin-ticket", &anna_biljett),
        ],
        Some(bokfor_cmd.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "dry_run misslyckades: {dry}");

    let (st1, res1, _) = anrop(
        &app,
        Method::POST,
        &format!("/api/v1/companies/{}/commands", f1.id),
        &[
            ("authorization", &plugin_auth),
            ("x-plugin-ticket", &anna_biljett),
            ("idempotency-key", "lon-2026-01"),
        ],
        Some(bokfor_cmd.clone()),
    )
    .await;
    assert_eq!(st1, StatusCode::CREATED, "bokföring misslyckades: {res1}");
    let (st2, res2, _) = anrop(
        &app,
        Method::POST,
        &format!("/api/v1/companies/{}/commands", f1.id),
        &[
            ("authorization", &plugin_auth),
            ("x-plugin-ticket", &anna_biljett),
            ("idempotency-key", "lon-2026-01"),
        ],
        Some(bokfor_cmd.clone()),
    )
    .await;
    assert_eq!(st2, StatusCode::CREATED);
    assert_eq!(res1["result"]["verifikation"]["nr"], res2["result"]["verifikation"]["nr"]);

    // 4. Ändringsloggen ska visa Anna som användare och kanalen "plugin:lon", samt "aktivera_plugin".
    let (st, logg, _) = anrop(
        &app,
        Method::GET,
        &format!("/api/v1/companies/{}/event-log", f1.id),
        &[("cookie", &anna_cookie)],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let rader = logg.as_array().unwrap();
    assert!(
        rader.iter().any(|r| r["kommando"] == "bokfor_verifikation"
            && r["via"] == "plugin:lon"
            && r["anvandarnamn"] == "anna"),
        "hittade inte bokfor_verifikation via plugin:lon i händelseloggen: {logg}"
    );
    assert!(
        rader.iter().any(|r| r["kommando"] == "aktivera_plugin"),
        "hittade inte aktivera_plugin i händelseloggen"
    );

    // 5. Vägar som kräver admin nekas alltid för plugin (även med admins biljett).
    let (st, _, _) = anrop(
        &app,
        Method::GET,
        &format!("/api/v1/companies/{}/members", f1.id),
        &[
            ("authorization", &plugin_auth),
            ("x-plugin-ticket", &anna_biljett),
        ],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 6. Användare med bara läsrätt (Kalle) får biljett -> kan läsa, men får inte skriva!
    let (st, kalle_sess, _) = anrop(
        &app,
        Method::POST,
        &format!("/api/v1/companies/{}/plugins/lon/session", f1.id),
        &[("cookie", &kalle_cookie)],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let kalle_biljett = kalle_sess["biljett"].as_str().unwrap().to_string();

    let (st, _, _) = anrop(
        &app,
        Method::GET,
        &format!("/api/v1/companies/{}", f1.id),
        &[
            ("authorization", &plugin_auth),
            ("x-plugin-ticket", &kalle_biljett),
        ],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, _) = anrop(
        &app,
        Method::POST,
        &format!("/api/v1/companies/{}/commands", f1.id),
        &[
            ("authorization", &plugin_auth),
            ("x-plugin-ticket", &kalle_biljett),
        ],
        Some(bokfor_cmd.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 7. Borttagen medlem -> Kalles biljett nekas direkt!
    let (st, _, _) = anrop(
        &app,
        Method::DELETE,
        &format!("/api/v1/companies/{}/members/{}", f1.id, kalle_id),
        &[("cookie", &anna_cookie)],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _, _) = anrop(
        &app,
        Method::GET,
        &format!("/api/v1/companies/{}", f1.id),
        &[
            ("authorization", &plugin_auth),
            ("x-plugin-ticket", &kalle_biljett),
        ],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 8. Utgången biljett efter utloggning -> Annas biljett slutar gälla direkt.
    let (st, _, _) = anrop(
        &app,
        Method::DELETE,
        "/api/v1/auth/session",
        &[("cookie", &anna_cookie)],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _, _) = anrop(
        &app,
        Method::POST,
        &format!("/api/v1/companies/{}/commands", f1.id),
        &[
            ("authorization", &plugin_auth),
            ("x-plugin-ticket", &anna_biljett),
        ],
        Some(bokfor_cmd.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 9. Uppdatering som begär fler rättigheter ("forslag") måste godkännas på nytt.
    let mut uppd = grundbok_server::plugin::installera::hamta_installerat(dir.path(), "lon").unwrap();
    uppd.ratter.push("forslag".to_string());
    std::fs::write(
        dir.path().join("plugins/lon/installerat.json"),
        serde_json::to_string_pretty(&uppd).unwrap(),
    )
    .unwrap();
    let (st, _, _) = anrop(
        &app,
        Method::GET,
        &format!("/api/v1/companies/{}", f1.id),
        &[("authorization", &plugin_auth)],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // Städa upp processen.
    plugins.stoppa_alla();
}

#[tokio::test]
async fn plugin_krasch_max_tre_omstarter() {
    let dir = TempDir::new().unwrap();
    let plugins = PluginHanterare::med_tider(Duration::from_secs(2), Duration::from_millis(50));
    installera_lokalt_plugin(
        dir.path(),
        "krasch",
        "1.0.0",
        &["las"],
        "IFS= read -r _; echo 49124; sleep 0.05; echo 'boom' >&2; exit 1",
        "set /p _=& echo 49124& echo boom 1>&2& exit /b 1",
    );

    let t = plugins.starta(dir.path(), "krasch").await.unwrap();
    assert_eq!(t.status, ProcessStatus::Kor);

    // Vänta tills krasch + 3 omstarter ger upp.
    let mut slut = None;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if let Some(s) = plugins.tillstand("krasch") {
            if s.status == ProcessStatus::Fel {
                slut = Some(s);
                break;
            }
        }
    }
    let slut = slut.expect("pluginet borde hamna i status Fel efter 3 omstarter");
    assert_eq!(slut.omstarter, MAX_OMSTARTER);
    assert!(slut.fel.as_deref().unwrap_or("").contains("3 omstarter"));
}

#[tokio::test]
async fn plugin_hangd_start_atergar_till_gammal_version_med_data() {
    let dir = TempDir::new().unwrap();
    let plugins = PluginHanterare::med_tider(Duration::from_millis(400), Duration::from_millis(50));

    // Version 1.0.0 fungerar och lämnar kvar gammal data i backupen.
    let gammal = installera_lokalt_plugin(
        dir.path(),
        "atergang",
        "1.0.0",
        &["las"],
        "IFS= read -r _; echo 49125; while IFS= read -r _; do :; done",
        "set /p _=& echo 49125& pause >nul",
    );
    let plugin_dir = dir.path().join("plugins/atergang");
    std::fs::create_dir_all(plugin_dir.join("data-backup-1.0.0")).unwrap();
    std::fs::write(plugin_dir.join("data-backup-1.0.0/state.txt"), "gammal-data").unwrap();
    std::fs::write(plugin_dir.join("data/state.txt"), "trasig-ny-data").unwrap();
    std::fs::write(
        plugin_dir.join("installerat-backup-1.0.0.json"),
        serde_json::to_string_pretty(&gammal).unwrap(),
    )
    .unwrap();

    // Version 2.0.0 hänger sig vid start (skriver aldrig någon port).
    let ver2_dir = plugin_dir.join("2.0.0");
    std::fs::create_dir_all(&ver2_dir).unwrap();
    let start2 = skapa_skript(
        &ver2_dir,
        "sleep 30",
        "ping -n 30 127.0.0.1 >nul",
    );
    let ny = InstalleratPlugin {
        version: "2.0.0".to_string(),
        tidigare_version: Some("1.0.0".to_string()),
        startprogram: start2,
        ..gammal
    };
    std::fs::write(
        plugin_dir.join("installerat.json"),
        serde_json::to_string_pretty(&ny).unwrap(),
    )
    .unwrap();

    // Starta -> 2.0.0 timar ut -> återgår till 1.0.0 med data-backup-1.0.0!
    let t = plugins.starta(dir.path(), "atergang").await.unwrap();
    assert_eq!(t.status, ProcessStatus::Kor);
    assert_eq!(t.version, "1.0.0");
    assert_eq!(t.port, Some(49125));
    assert_eq!(t.aterstalld_fran.as_deref(), Some("2.0.0"));
    assert_eq!(
        std::fs::read_to_string(plugin_dir.join("data/state.txt")).unwrap(),
        "gammal-data"
    );

    plugins.stoppa_alla();
}

#[test]
fn grundbok_service_tillater_plugin() {
    let service = include_str!("../../../packaging/linux/grundbok.service");
    assert!(service.contains("ReadWritePaths=/var/lib/grundbok"));
    assert!(service.contains("AF_INET"));
    assert!(!service.lines().any(|l| l.trim() == "MemoryDenyWriteExecute=yes"));
    assert!(!service.lines().any(|l| l.trim().starts_with("NoExecPaths=")));
}
