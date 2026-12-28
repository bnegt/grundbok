//! Händelseloggen genom API:et: nekade anrop, vem som får läsa vad, och strömmen efter en omstart.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, Request, StatusCode};
use grundbok_core::auth::hash_token;
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::modul::ModulRegistry;
use grundbok_core::{Actor, Bolagsform, Db, FileStore, ForetagCtx, Metod};
use grundbok_server::events::EventBus;
use grundbok_server::{build_router, AppState};
use serde_json::{json, Value};
use tokio_stream::StreamExt;
use tower::ServiceExt;

const TJANST: &str = "tjanstens-token";

struct Miljo {
    app: axum::Router,
    db: Db,
    dir: tempfile::TempDir,
    foretag: i64,
    las: String,
}

fn starta(db: &Db, dir: &tempfile::TempDir) -> axum::Router {
    build_router(Arc::new(AppState {
        db: db.clone(),
        store: FileStore::new(dir.path()).unwrap(),
        moduler: ModulRegistry::new(),
        events: EventBus::new(),
        service_token_hash: hash_token(TJANST),
        local_mode: true,
        servernamn: Vec::new(),
        sessioner: Default::default(),
        avslut: Default::default(),
        aterstallning: Default::default(),
        plugins: Default::default(),
    }))
}

impl Miljo {
    async fn ny() -> Self {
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
        let foretag = foretag::skapa_foretag(&db, anna, nytt).await.unwrap().id;
        let ctx = ForetagCtx::new(foretag, Actor::new(anna, "anna", "test"));
        let (_, las) = foretag::skapa_api_nyckel(&db, &ctx, "läsare", &["las".into()]).await.unwrap();
        Self { app: starta(&db, &dir), db, dir, foretag, las }
    }

    async fn anropa(&self, metod: &str, vag: &str, nyckel: &str, kropp: Value) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(metod)
            .uri(vag)
            .header("x-actor-id", "1")
            .header(header::HOST, "localhost")
            .header(header::ORIGIN, "http://localhost")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(kropp.to_string()))
            .unwrap();
        if !nyckel.is_empty() {
            req.headers_mut().insert(header::AUTHORIZATION, format!("Bearer {nyckel}").parse().unwrap());
        }
        req.extensions_mut().insert(ConnectInfo(SocketAddr::from(([192, 0, 2, 7], 5000))));
        let svar = self.app.clone().oneshot(req).await.unwrap();
        let status = svar.status();
        let kropp = axum::body::to_bytes(svar.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&kropp).unwrap_or(Value::Null))
    }

    async fn hamta(&self, vag: &str, nyckel: &str) -> (StatusCode, Value) {
        self.anropa("GET", vag, nyckel, Value::Null).await
    }

    async fn kor(&self, nyckel: &str, kommando: &str, uppgifter: Value) -> (StatusCode, Value) {
        let vag = format!("/api/v1/companies/{}/commands", self.foretag);
        self.anropa("POST", &vag, nyckel, json!({ "command": kommando, "payload": uppgifter })).await
    }

    /// De första `antal` händelserna i strömmen efter `id`.
    async fn strom(&self, id: i64, antal: usize) -> Vec<String> {
        let req = Request::get(format!("/api/v1/companies/{}/events", self.foretag))
            .header(header::AUTHORIZATION, format!("Bearer {TJANST}"))
            .header("last-event-id", id.to_string())
            .body(Body::empty())
            .unwrap();
        let mut strom = self.app.clone().oneshot(req).await.unwrap().into_body().into_data_stream();
        let mut ut = Vec::new();
        for _ in 0..antal {
            let bit = tokio::time::timeout(Duration::from_secs(2), strom.next()).await.expect("timeout").unwrap().unwrap();
            ut.push(String::from_utf8_lossy(&bit).into_owned());
        }
        ut
    }
}

fn kund(namn: &str) -> Value {
    json!({ "namn": namn, "adress": "", "ort": "" })
}

#[tokio::test]
async fn nekade_anrop_sparas_utan_nyckeln() {
    let m = Miljo::ny().await;
    let logg = format!("/api/v1/companies/{}/event-log", m.foretag);
    assert_eq!(m.hamta(&format!("{logg}?hemlig=FRAGA"), "HEMLIG-NYCKEL").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(m.hamta(&logg, "").await.0, StatusCode::UNAUTHORIZED);
    let fel_losenord = json!({ "anvandarnamn": "anna", "losenord": "HEMLIGT-LOSENORD" });
    assert_eq!(m.anropa("POST", "/api/v1/auth/session", "", fel_losenord).await.0, StatusCode::UNAUTHORIZED);
    // En känd nyckel utan behörighet hamnar i företagets egen logg
    assert_eq!(m.kor(&m.las, "skapa_kund", kund("A")).await.0, StatusCode::UNAUTHORIZED);

    let (status, okanda) = m.hamta("/api/v1/event-log?status=nekad", TJANST).await;
    assert_eq!(status, StatusCode::OK);
    let okanda = okanda.as_array().unwrap();
    assert_eq!(okanda.len(), 3, "{okanda:?}");
    assert_eq!(okanda[2]["kommando"], json!(format!("GET {logg}")));
    assert_eq!(okanda[2]["orsak"], "Behörighet saknas: Ogiltig API-nyckel eller token");
    assert!(okanda.iter().all(|h| h["kalla"] == "192.0.2.7" && h["foretag_id"].is_null()));

    let (_, egna) = m.hamta(&format!("{logg}?status=nekad"), &m.las).await;
    assert_eq!(egna.as_array().unwrap().len(), 1, "{egna}");
    assert_eq!((&egna[0]["anvandarnamn"], &egna[0]["orsak"]), (&json!("anna"), &json!("Behörighet saknas: Saknar behörighet: skriv")));

    let (allt,): (String,) = sqlx::query_as("SELECT GROUP_CONCAT(kommando || orsak || text || kalla) FROM handelse")
        .fetch_one(m.db.pool())
        .await
        .unwrap();
    assert!(!allt.contains("HEMLIG") && !allt.contains("FRAGA"), "{allt}");
}

#[tokio::test]
async fn serverns_logg_och_andras_logg_ar_skyddade() {
    let m = Miljo::ny().await;
    assert_eq!(m.hamta("/api/v1/event-log", &m.las).await.0, StatusCode::UNAUTHORIZED);
    let (_, svar) = m.kor(TJANST, "skapa_kund", kund("A")).await;
    let id = svar["handelse_id"].as_i64().unwrap();
    assert_eq!(m.hamta(&format!("/api/v1/companies/99/event-log/{id}"), &m.las).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(m.hamta(&format!("/api/v1/companies/99/event-log/{id}"), TJANST).await.0, StatusCode::NOT_FOUND);

    let (status, h) = m.hamta(&format!("/api/v1/companies/{}/event-log/{id}", m.foretag), &m.las).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!((&h["kommando"], &h["andringar"][0]["slag"], &h["angra"]["mojligt"]), (&json!("skapa_kund"), &json!("Kund"), &json!(true)));
}

#[tokio::test]
async fn misslyckat_utanfor_kommandokanalen_loggas() {
    let m = Miljo::ny().await;
    let anna = json!({ "anvandarnamn": "anna", "namn": "", "epost": "", "losenord": "ett-langt-losenord" });
    assert_eq!(m.anropa("POST", "/api/v1/auth/users", TJANST, anna).await.0, StatusCode::CONFLICT);
    let (_, logg) = m.hamta("/api/v1/event-log?kommando=skapa_anvandare&status=nekad", TJANST).await;
    assert_eq!(logg.as_array().unwrap().len(), 1, "{logg}");
}

#[tokio::test]
async fn strommen_fortsatter_efter_en_omstart() {
    let mut m = Miljo::ny().await;
    let (_, ett) = m.kor(TJANST, "skapa_kund", kund("Ett")).await;
    let ett = ett["handelse_id"].as_i64().unwrap();
    m.app = starta(&m.db, &m.dir);
    let (_, tva) = m.kor(TJANST, "skapa_kund", kund("Två")).await;
    let tva = tva["handelse_id"].as_i64().unwrap();
    m.kor(TJANST, "skapa_kund", kund("")).await;
    let (_, tre) = m.kor(TJANST, "angra_handelse", json!({ "handelse_id": tva })).await;
    let tre = tre["handelse_id"].as_i64().unwrap_or_else(|| panic!("{tre}"));
    m.app = starta(&m.db, &m.dir);

    let missat = m.strom(ett, 2).await;
    assert!(missat[0].contains(&format!("id: {tva}\n")) && missat[0].contains("event: skapa_kund"), "{missat:?}");
    // Ett nekat försök emellan syns inte i strömmen
    assert!(missat[1].contains(&format!("id: {tre}\n")) && missat[1].contains("event: angra_handelse"), "{missat:?}");
    assert!(m.strom(tre + 1000, 1).await[0].contains("event: resync"));
}
