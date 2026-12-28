//! Driftloggen: vad som syns, felkoder vid interna fel och att hemligheter inte hamnar där.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use axum::body::{to_bytes, Body};
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use grundbok_core::auth::hash_token;
use grundbok_core::modul::ModulRegistry;
use grundbok_core::{Db, Fel, FileStore};
use grundbok_server::events::EventBus;
use grundbok_server::{build_router, logg, ApiError, AppState};
use serde_json::{json, Value};
use tower::ServiceExt;

const TOKEN: &str = "hemlig-tjanstetoken";

#[derive(Clone, Default)]
struct Logg(Arc<Mutex<Vec<u8>>>);

impl Write for Logg {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Logg {
    /// Raderna sedan förra anropet.
    fn ta(&self) -> String {
        String::from_utf8(std::mem::take(&mut *self.0.lock().unwrap())).unwrap()
    }

    fn starta(&self) -> tracing::subscriber::DefaultGuard {
        let till = self.clone();
        tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_env_filter(logg::niva(None).unwrap())
                .with_writer(move || till.clone())
                .finish(),
        )
    }
}

async fn server() -> (Router, Db, tempfile::TempDir) {
    let db = Db::connect_memory().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let app = build_router(Arc::new(AppState {
        db: db.clone(),
        store: FileStore::new(dir.path()).unwrap(),
        moduler: ModulRegistry::new(),
        events: EventBus::new(),
        service_token_hash: hash_token(TOKEN),
        local_mode: true,
        servernamn: Vec::new(),
        sessioner: Default::default(),
        avslut: Default::default(),
        aterstallning: Default::default(),
        plugins: Default::default(),
    }));
    (app, db, dir)
}

async fn anropa(app: &Router, metod: Method, adress: &str, token: &str, kropp: Value) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(metod)
        .uri(adress)
        .header(header::HOST, "127.0.0.1:8100")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(kropp.to_string()))
        .unwrap();
    let svar = app.clone().oneshot(req).await.unwrap();
    let status = svar.status();
    let bytes = to_bytes(svar.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn varje_anrop_loggas_utan_hemligheter() {
    let logg = Logg::default();
    let _vakt = logg.starta();
    let (app, _db, _dir) = server().await;
    logg.ta();

    anropa(&app, Method::GET, "/health?nyckel=hemlig-fraga", TOKEN, Value::Null).await;
    let rad = logg.ta();
    assert!(rad.contains("INFO") && rad.contains("GET") && rad.contains("/health") && rad.contains("status=200"), "{rad}");
    assert!(!rad.contains("hemlig"), "{rad}");

    let (status, _) = anropa(&app, Method::GET, "/finns-inte", TOKEN, Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(logg.ta().contains("status=404"));

    let (status, _) = anropa(&app, Method::GET, "/api/v1/companies/1", "hemlig-fel-nyckel", Value::Null).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let rad = logg.ta();
    assert!(rad.contains("WARN") && rad.contains("status=401"), "{rad}");
    assert!(!rad.contains("hemlig"), "{rad}");

    let anvandare = json!({ "anvandarnamn": "anna", "namn": "Anna", "epost": "anna@example.com", "losenord": "hemligt-losenord" });
    let (status, svar) = anropa(&app, Method::POST, "/api/v1/auth/users", TOKEN, anvandare).await;
    assert!(status.is_success(), "{svar}");
    let rad = logg.ta();
    assert!(rad.contains("/api/v1/auth/users"), "{rad}");
    assert!(!rad.contains("hemlig") && !rad.contains("example.com"), "{rad}");
}

#[tokio::test]
async fn internt_fel_ger_samma_felkod_i_svaret_och_loggen() {
    let logg = Logg::default();
    let _vakt = logg.starta();
    let (app, db, _dir) = server().await;
    sqlx::query("ALTER TABLE foretag RENAME TO borta").execute(db.pool()).await.unwrap();
    logg.ta();

    let (status, svar) = anropa(&app, Method::GET, "/api/v1/companies/1", TOKEN, Value::Null).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{svar}");
    let felkod = svar["felkod"].as_str().unwrap();
    let text = svar["fel"].as_str().unwrap();
    assert!(text.contains(felkod) && !text.contains("foretag"), "{text}");

    let rad = logg.ta();
    assert!(rad.contains("ERROR") && rad.contains(felkod) && rad.contains("/api/v1/companies/1"), "{rad}");
    assert!(rad.contains("no such table"), "orsaken ska stå i loggen: {rad}");
    assert!(!rad.contains(TOKEN), "{rad}");
}

#[tokio::test]
async fn databasens_sparrar_forklaras_for_anvandaren() {
    use axum::response::IntoResponse;
    let db = Db::connect_memory().await.unwrap();
    sqlx::raw_sql(
        "CREATE TABLE prov (a INTEGER); INSERT INTO prov VALUES (1); \
         CREATE TRIGGER prov_last BEFORE UPDATE ON prov BEGIN SELECT RAISE(ABORT, 'Får inte ändras.'); END;",
    )
    .execute(db.pool())
    .await
    .unwrap();
    let fel = sqlx::query("UPDATE prov SET a = 2").execute(db.pool()).await.unwrap_err();
    let svar = ApiError(Fel::Databas(fel)).into_response();
    assert_eq!(svar.status(), StatusCode::CONFLICT);
    let bytes = to_bytes(svar.into_body(), 1 << 20).await.unwrap();
    let svar: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(svar, json!({ "fel": "Konflikt: Får inte ändras." }));

    // Men en ändring som inte hör till någon händelse är ett programfel
    let fel = sqlx::query("INSERT INTO anvandare (anvandarnamn) VALUES ('prov')").execute(db.pool()).await.unwrap_err();
    let fel = match fel {
        sqlx::Error::Database(e) if e.code().as_deref() == Some("1811") => sqlx::Error::Database(e),
        annat => panic!("spärren slog inte till: {annat}"),
    };
    assert_eq!(ApiError(Fel::Databas(fel)).into_response().status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[test]
fn nivan_styrs_av_rust_log() {
    assert_eq!(logg::niva(None).unwrap().to_string(), "info");
    assert_eq!(logg::niva(Some(" ")).unwrap().to_string(), "info");
    assert_eq!(logg::niva(Some("warn")).unwrap().to_string(), "warn");
    assert!(logg::niva(Some("sqlx=hejsan")).is_err());
}

#[test]
fn startmeddelandet_syns_utan_rust_log() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = Command::new(env!("CARGO_BIN_EXE_grundbok-server"))
        .args(["--bind", "127.0.0.1:0", "--data-dir"])
        .arg(dir.path())
        .env_remove("RUST_LOG")
        .env("GRUNDBOK_TOKEN", TOKEN)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut utskrift = String::new();
    for rad in BufReader::new(server.stdout.take().unwrap()).lines() {
        utskrift += &(rad.unwrap() + "\n");
        if utskrift.contains("OpenAPI-dokumentation") {
            break;
        }
    }
    server.kill().unwrap();
    server.wait().unwrap();
    assert!(utskrift.contains("Grundbok-server lyssnar på"), "{utskrift}");
    assert!(!utskrift.contains(TOKEN), "{utskrift}");
}
