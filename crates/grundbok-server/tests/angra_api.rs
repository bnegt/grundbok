//! Ångra genom API:et: samma behörighet som för det som ångras.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use grundbok_core::auth::hash_token;
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::modul::ModulRegistry;
use grundbok_core::{Actor, Bolagsform, Db, FileStore, ForetagCtx, Metod};
use grundbok_server::events::EventBus;
use grundbok_server::{build_router, AppState};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn kor(app: &axum::Router, foretag: i64, nyckel: &str, prov: bool, kommando: Value) -> (StatusCode, Value) {
    let req = Request::post(format!("/api/v1/companies/{foretag}/commands?dry_run={prov}"))
        .header(header::AUTHORIZATION, format!("Bearer {nyckel}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(kommando.to_string()))
        .unwrap();
    let svar = app.clone().oneshot(req).await.unwrap();
    let status = svar.status();
    let kropp = axum::body::to_bytes(svar.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&kropp).unwrap())
}

#[tokio::test]
async fn angra_kraver_samma_behorighet_som_kommandot() {
    let db = Db::connect_memory().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let anna = foretag::skapa_anvandare(&db, "anna", "Anna", "", "ett-langt-losenord").await.unwrap();
    let nytt = NyttForetag {
        namn: "Prov".into(),
        orgnr: "000000-0000".into(),
        form: Bolagsform::Enskild,
        metod: Metod::Kontant,
        momsregistrerad: true,
        momsperiod: Some("ar".into()),
        ar_borjar: Some(1),
    };
    let f = foretag::skapa_foretag(&db, anna, nytt).await.unwrap().id;
    let ctx = ForetagCtx::new(f, Actor::new(anna, "anna", "test"));
    let nyckel = async |namn: &str, ratter: &[&str]| {
        let ratter: Vec<String> = ratter.iter().map(ToString::to_string).collect();
        foretag::skapa_api_nyckel(&db, &ctx, namn, &ratter).await.unwrap().1
    };
    let admin = nyckel("admin", &["admin"]).await;
    let skriv = nyckel("skriv", &["las", "skriv"]).await;
    let las = nyckel("las", &["las"]).await;
    let app = build_router(Arc::new(AppState {
        db: db.clone(),
        store: FileStore::new(dir.path()).unwrap(),
        moduler: ModulRegistry::new(),
        events: EventBus::new(),
        service_token_hash: hash_token("tjanst"),
        local_mode: true,
        servernamn: Vec::new(),
        sessioner: Default::default(),
        avslut: Default::default(),
        aterstallning: Default::default(),
        plugins: Default::default(),
    }));
    let senaste = async || {
        let (id,): (i64,) = sqlx::query_as("SELECT MAX(id) FROM handelse WHERE status = 'ok'").fetch_one(db.pool()).await.unwrap();
        id
    };
    let angra = |id: i64| json!({ "command": "angra_handelse", "payload": { "handelse_id": id } });

    let (status, _) = kor(&app, f, &admin, false, json!({ "command": "uppdatera_foretag", "payload": { "telefon": "000" } })).await;
    assert_eq!(status, StatusCode::CREATED);
    let telefon = senaste().await;
    let (status, _) = kor(&app, f, &skriv, false, json!({ "command": "skapa_kund", "payload": { "namn": "Kund", "adress": "", "ort": "" } })).await;
    assert_eq!(status, StatusCode::CREATED);
    let kund = senaste().await;

    // Vem som helst med läsrätt får fråga, men inte ångra
    let (status, svar) = kor(&app, f, &las, true, angra(kund)).await;
    assert_eq!((status, &svar["result"]["mojligt"]), (StatusCode::OK, &json!(true)), "{svar}");
    assert_eq!(kor(&app, f, &las, false, angra(kund)).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(kor(&app, f, "fel-nyckel", false, angra(kund)).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(kor(&app, f, &skriv, false, angra(telefon)).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(kor(&app, f, &admin, false, angra(telefon)).await.0, StatusCode::CREATED);
    assert_eq!(kor(&app, f, &skriv, false, angra(senaste().await)).await.0, StatusCode::UNAUTHORIZED, "gör om kräver samma");

    assert_eq!(kor(&app, f, &skriv, false, angra(kund)).await.0, StatusCode::CREATED);
    let (status, svar) = kor(&app, f, &skriv, false, angra(kund)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(svar["fel"].as_str().unwrap().contains("redan ångrad"), "{svar}");
    assert_eq!(kor(&app, f, &skriv, false, angra(99_999)).await.0, StatusCode::NOT_FOUND);
}
