//! Slut-till-slut-test för #312 (protokoll 1):
//! Installerar det riktiga officiella lönepluginet (`bnegt/grundbok_lon`), aktiverar det på ett
//! påhittat aktiebolag, lägger till två anställda, kör och granskar lön, provkör och bokför
//! genom Grundboks API, hämtar samlat lönebesked som PDF och kontrollerar att `/checks` är grönt.

use std::sync::Arc;
use std::time::Duration;

use grundbok_core::auth::hash_token;
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::modul::ModulRegistry;
use grundbok_core::{Bolagsform, Db, FileStore, Metod};
use grundbok_server::events::EventBus;
use grundbok_server::losenord::Aterstallning;
use grundbok_server::plugin::installera::{self, GitHubKalla};
use grundbok_server::plugin::korning::PluginHanterare;
use grundbok_server::plugin::proxy::PLUGIN_CSP;
use grundbok_server::{build_router, AppState};
use serde_json::{json, Value};
use tempfile::TempDir;

const SERVICE_TOKEN: &str = "test-service-token-312-e2e";

#[tokio::test]
async fn hela_flodet_med_riktigt_loneplugin_och_gront_checks() {
    let dir = TempDir::new().unwrap();
    let db = Db::connect_sqlite(dir.path().join("grundbok.sqlite3"))
        .await
        .unwrap();
    let store = FileStore::new(dir.path().join(grundbok_core::demo::FILKATALOG)).unwrap();
    let plugins = PluginHanterare::med_tider(Duration::from_secs(10), Duration::from_millis(200));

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

    // Starta en riktig lokal Grundbok-server så att lönepluginet kan anropa Grundboks API.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let bas_url = format!("http://127.0.0.1:{port}");
    plugins.satt_grundbok_url(&bas_url);

    let app = build_router(state.clone());
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // 1. Skapa administratör och ett påhittat aktiebolag med räkenskapsår 2026.
    let anna_id = foretag::skapa_anvandare(&db, "anna", "Anna Admin", "anna@example.se", "Hemligt123!")
        .await
        .unwrap();
    let foretag = foretag::skapa_foretag(
        &db,
        anna_id,
        NyttForetag {
            namn: "Löneprov AB".into(),
            orgnr: "556123-4567".into(),
            form: Bolagsform::Ab,
            metod: Metod::Faktura,
            momsregistrerad: true,
            momsperiod: Some("kvartal".into()),
            ar_borjar: None,
        },
    )
    .await
    .unwrap();

    // 2. Installera det riktiga officiella lönepluginet från GitHub-releasen (kontrollerar SHA-256).
    let installerat = installera::installera(
        dir.path(),
        &GitHubKalla::default(),
        "bnegt/grundbok_lon",
        false,
    )
    .await
    .expect("installation av bnegt/grundbok_lon från GitHub misslyckades");
    assert_eq!(installerat.namn, "lon");
    assert!(installerat.officiell);

    // 3. Logga in via webbklientens sessions-API.
    let klient = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap();
    let login = klient
        .post(format!("{bas_url}/api/v1/auth/session"))
        .header(reqwest::header::ORIGIN, &bas_url)
        .json(&json!({ "anvandarnamn": "anna", "losenord": "Hemligt123!" }))
        .send()
        .await
        .unwrap();
    assert_eq!(login.status(), reqwest::StatusCode::OK);
    let cookie = login
        .headers()
        .get(reqwest::header::SET_COOKIE)
        .expect("sessionscookie saknas")
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();

    // 4. Aktivera pluginet för aktiebolaget (startar den riktiga grundbok-lon-binären).
    let akt = klient
        .post(format!(
            "{bas_url}/api/v1/companies/{}/plugins/lon/activate",
            foretag.id
        ))
        .header(reqwest::header::ORIGIN, &bas_url)
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(akt.status(), reqwest::StatusCode::OK, "aktivering av lon misslyckades");

    // 5. Skapa isolerad pluginsession (biljett) för proxyn.
    let sess = klient
        .post(format!(
            "{bas_url}/api/v1/companies/{}/plugins/lon/session",
            foretag.id
        ))
        .header(reqwest::header::ORIGIN, &bas_url)
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(sess.status(), reqwest::StatusCode::OK);
    let sess_json: Value = sess.json().await.unwrap();
    let biljett = sess_json["biljett"].as_str().expect("biljett saknas");
    let plugin_bas = format!("{bas_url}/plugin/lon/{biljett}");

    // 6. Öppna startsidan genom den isolerade proxyn och kontrollera sandbox-CSP.
    let start = klient.get(&plugin_bas).send().await.unwrap();
    assert_eq!(start.status(), reqwest::StatusCode::OK);
    assert_eq!(
        start
            .headers()
            .get(reqwest::header::CONTENT_SECURITY_POLICY)
            .and_then(|v| v.to_str().ok()),
        Some(PLUGIN_CSP)
    );

    // 7. Lägg till två anställda via pluginets API genom proxyn.
    for (namn, pnr, lon_kr, skatt_kr, konto) in [
        ("Anna Ordinarie", "19850101-1236", 40_000, 11_000, 7210),
        ("Erik Ung", "20050101-1233", 25_000, 5_000, 7010),
    ] {
        let r = klient
            .post(format!("{plugin_bas}/api/anstallda"))
            .json(&json!({
                "namn": namn,
                "personnummer": pnr,
                "manadslon_kr": lon_kr,
                "skatteavdrag_kr": skatt_kr,
                "lonekonto": konto,
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), reqwest::StatusCode::CREATED, "skapa {namn}");
    }

    // 8. Skapa lönekörning för 2026-05, granska, provkör (dry_run) och bokför i Grundbok.
    let k_resp = klient
        .post(format!("{plugin_bas}/api/korningar"))
        .json(&json!({ "ar": 2026, "manad": 5, "utbetalningsdag": "2026-05-25" }))
        .send()
        .await
        .unwrap();
    assert_eq!(k_resp.status(), reqwest::StatusCode::CREATED);
    let k_json: Value = k_resp.json().await.unwrap();
    let kid = k_json["id"].as_i64().unwrap();
    assert_eq!(k_json["rader"].as_array().unwrap().len(), 2);

    let granska = klient
        .post(format!("{plugin_bas}/api/korningar/{kid}/granska"))
        .send()
        .await
        .unwrap();
    assert_eq!(granska.status(), reqwest::StatusCode::OK);

    let prov = klient
        .post(format!("{plugin_bas}/api/korningar/{kid}/provkor"))
        .json(&json!({ "bankkonto": 1930 }))
        .send()
        .await
        .unwrap();
    assert_eq!(prov.status(), reqwest::StatusCode::OK);

    let bokfor = klient
        .post(format!("{plugin_bas}/api/korningar/{kid}/bokfor"))
        .json(&json!({ "bankkonto": 1930 }))
        .send()
        .await
        .unwrap();
    assert_eq!(bokfor.status(), reqwest::StatusCode::OK);
    let bokford_json: Value = bokfor.json().await.unwrap();
    assert_eq!(bokford_json["status"], "bokford");
    assert!(bokford_json["verifikation_id"].as_i64().is_some());

    // 9. Ladda ner samlat lönebesked som PDF (2 sidor, en per anställd).
    let pdf_resp = klient
        .get(format!("{plugin_bas}/korningar/{kid}/lonebesked/pdf"))
        .send()
        .await
        .unwrap();
    assert_eq!(pdf_resp.status(), reqwest::StatusCode::OK);
    assert_eq!(
        pdf_resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/pdf")
    );
    let pdf_bytes = pdf_resp.bytes().await.unwrap();
    assert!(pdf_bytes.starts_with(b"%PDF-1.4"));
    assert!(String::from_utf8_lossy(&pdf_bytes).contains("/Count 2"));

    // 10. Kontrollera att Grundboks /checks är helt grönt efter bokföringen!
    let checks = klient
        .get(format!("{bas_url}/api/v1/companies/{}/checks", foretag.id))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(checks.status(), reqwest::StatusCode::OK);
    let checks_json: Value = checks.json().await.unwrap();
    assert_eq!(
        checks_json["ok"],
        Value::Bool(true),
        "/checks var inte ok: {checks_json}"
    );

    // 11. Städa upp barnprocess och testserver snyggt.
    plugins.stoppa("lon");
    server_task.abort();
}
