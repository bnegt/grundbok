//! Vilka anrop som släpps in: inloggning på alla adresser, och Origin/Host i lokalt läge.

use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use grundbok_core::auth::hash_token;
use grundbok_core::foretag;
use grundbok_core::modul::ModulRegistry;
use grundbok_core::{Actor, Db, FileStore, ForetagCtx};
use grundbok_server::events::EventBus;
use grundbok_server::{build_router, AppState};
use serde_json::{json, Value};
use tower::ServiceExt;

const TOKEN: &str = "tjanst-token-for-test";

async fn tom_server() -> (Router, Db, tempfile::TempDir) {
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

async fn post(app: &Router, adress: &str, huvuden: &[(&str, &str)], body: &Value) -> (StatusCode, Value) {
    let mut req = Request::builder().method(Method::POST).uri(adress).header(header::CONTENT_TYPE, "application/json");
    for (namn, varde) in huvuden {
        req = req.header(*namn, *varde);
    }
    let svar = app.clone().oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let status = svar.status();
    let bytes = to_bytes(svar.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn anvandare(namn: &str) -> Value {
    json!({"anvandarnamn": namn, "namn": namn, "epost": format!("{namn}@example.se"), "losenord": "ett-langt-losenord"})
}

fn foretaget(user_id: i64) -> Value {
    json!({"user_id": user_id, "namn": "Påhittat AB", "orgnr": "559111-2233", "form": "ab", "metod": "faktura",
           "momsregistrerad": true, "momsperiod": "ar"})
}

/// Alla adresser i routern, lästa ur källkoden så att en ny adress inte kan glömmas bort.
fn adresser() -> Vec<(Method, String)> {
    let kod = include_str!("../src/lib.rs");
    let kod = &kod[kod.find("pub fn build_router").unwrap()..];
    let mut ut = Vec::new();
    for del in kod.split(".route(").skip(1) {
        let adress = del.split('"').nth(1).unwrap();
        let hanterare = del.split_once(&format!("\"{adress}\"")).unwrap().1.split(".layer(").next().unwrap();
        let kind = adress.replace("{kind}", "customers");
        let konkret: String = kind
            .split('/')
            .map(|d| if d.starts_with('{') { "1" } else { d })
            .collect::<Vec<_>>()
            .join("/");
        for (ord, metod) in [("get(", Method::GET), ("post(", Method::POST), ("put(", Method::PUT), ("patch(", Method::PATCH), ("delete(", Method::DELETE)] {
            if hanterare.contains(ord) {
                ut.push((metod, konkret.clone()));
            }
        }
    }
    ut
}

#[tokio::test]
async fn alla_adresser_utom_de_oppna_kraver_token() {
    let (app, _db, _dir) = tom_server().await;
    let oppna = ["/", "/webb/1", "/health", "/docs", "/openapi.json", "/api/v1/commands"];
    // Själva inloggningen provas i `webbklient.rs`
    let inloggningen = ["/api/v1/auth/session", "/api/v1/auth/setup", "/api/v1/auth/recovery", "/api/v1/auth/recovery/password"];
    let ver = json!({"datum": "2025-01-01", "text": "t", "motpart": "m", "rader": []});
    let alla = adresser();
    assert!(alla.len() > 60, "routern lästes inte rätt: {} adresser", alla.len());
    let mut fel = Vec::new();
    for (metod, adress) in alla {
        if (metod == Method::GET && oppna.contains(&adress.as_str())) || inloggningen.contains(&adress.as_str()) {
            continue;
        }
        // Giltigt innehåll, så att svaret kommer från inloggningskontrollen och inte från tolkningen
        let body = match adress.rsplit('/').next().unwrap() {
            "commands" => json!({"command": "arsavslut", "payload": {"ar_id": 1}}),
            "users" => anvandare("inkraktare"),
            "members" => json!({"anvandarnamn": "x", "roll": "las"}),
            "api-keys" => json!({"namn": "x", "roll": "las"}),
            "password" => json!({"nuvarande": "x", "nytt": "y"}),
            "companies" => foretaget(1),
            "vouchers" => ver.clone(),
            "proposals" => json!({"motivering": "m", "verifikation": ver}),
            "import" | "preview" => json!({"format": "klistrad", "innehall": "x", "konto": 1930}),
            "webhooks" => json!({"url": "https://example.se/krok"}),
            "modules" => json!({"namn": "m"}),
            _ if adress.contains("/members/") => json!({"roll": "las"}),
            _ => json!({}),
        };
        let typ = if adress.ends_with("/receipts") || adress.ends_with("/template/images") { "multipart/form-data; boundary=x" } else { "application/json" };
        let fraga = if adress.ends_with("/vat") { "?fran=2025-01-01&tom=2025-01-31" } else if adress.ends_with("/template/images") { "?falt=logotyp" } else { "" };
        let req = Request::builder()
            .method(metod.clone())
            .uri(format!("{adress}{fraga}"))
            .header(header::CONTENT_TYPE, typ)
            .body(if metod == Method::GET { Body::empty() } else { Body::from(body.to_string()) })
            .unwrap();
        let status = app.clone().oneshot(req).await.unwrap().status();
        if status != StatusCode::UNAUTHORIZED {
            fel.push(format!("{metod} {adress}: {status}"));
        }
    }
    assert!(fel.is_empty(), "nekar inte anrop utan token:\n{}", fel.join("\n"));
}

#[tokio::test]
async fn forsta_anvandaren_skapas_med_tjanstetoken_och_darefter_kravs_vem() {
    let (app, db, _dir) = tom_server().await;
    let bearer = format!("Bearer {TOKEN}");
    let tjanst = [("authorization", bearer.as_str())];
    let som_ett = [("authorization", bearer.as_str()), ("x-actor-id", "1")];

    let (status, svar) = post(&app, "/api/v1/auth/users", &tjanst, &anvandare("anna")).await;
    assert_eq!((status, &svar["id"]), (StatusCode::CREATED, &json!(1)));
    assert_eq!(post(&app, "/api/v1/auth/users", &tjanst, &anvandare("bo")).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(post(&app, "/api/v1/auth/users", &som_ett, &anvandare("bo")).await.0, StatusCode::CREATED);

    assert_eq!(post(&app, "/api/v1/companies", &tjanst, &foretaget(2)).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(post(&app, "/api/v1/companies", &som_ett, &foretaget(99)).await.0, StatusCode::BAD_REQUEST);
    let (status, svar) = post(&app, "/api/v1/companies", &som_ett, &foretaget(2)).await;
    assert_eq!(status, StatusCode::CREATED);
    let logg = db.lista_andringar(svar["id"].as_i64().unwrap(), Some("Foretag"), None, None).await.unwrap();
    assert_eq!(logg.len(), 1);
    assert_eq!((logg[0].handling.as_str(), logg[0].anvandare_id), ("ny", Some(1)));
    let logg = db.lista_andringar(svar["id"].as_i64().unwrap(), Some("Medlemskap"), None, None).await.unwrap();
    assert!(logg.len() == 1 && logg[0].falt.contains(r#""anvandare_id":2,"admin":1"#), "{logg:?}");
}

#[tokio::test]
async fn api_nyckel_maste_ha_admin_och_skapar_bara_foretag_at_sig_sjalv() {
    let (app, db, _dir) = tom_server().await;
    let bearer = format!("Bearer {TOKEN}");
    let som_ett = [("authorization", bearer.as_str()), ("x-actor-id", "1")];
    post(&app, "/api/v1/auth/users", &som_ett[..1], &anvandare("anna")).await;
    post(&app, "/api/v1/auth/users", &som_ett, &anvandare("bo")).await;
    let fid = post(&app, "/api/v1/companies", &som_ett, &foretaget(1)).await.1["id"].as_i64().unwrap();
    let ctx = ForetagCtx::new(fid, Actor::new(1, "anna", "test"));
    let (_, skriv) = foretag::skapa_api_nyckel(&db, &ctx, "skriv", &["las".into(), "skriv".into()]).await.unwrap();
    let (_, admin) = foretag::skapa_api_nyckel(&db, &ctx, "admin", &["admin".into()]).await.unwrap();
    let (skriv, admin) = (format!("Bearer {skriv}"), format!("Bearer {admin}"));
    let (skriv, admin) = ([("authorization", skriv.as_str())], [("authorization", admin.as_str())]);

    assert_eq!(post(&app, "/api/v1/auth/users", &skriv, &anvandare("cia")).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(post(&app, "/api/v1/companies", &skriv, &foretaget(1)).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(post(&app, "/api/v1/companies", &admin, &foretaget(2)).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(post(&app, "/api/v1/companies", &admin, &foretaget(1)).await.0, StatusCode::CREATED);
    let (status, ny) = post(&app, "/api/v1/auth/users", &admin, &anvandare("cia")).await;
    assert_eq!(status, StatusCode::CREATED);
    let logg = db.lista_andringar(fid, Some("Anvandare"), None, None).await.unwrap();
    assert_eq!((logg[0].objekt, logg[0].anvandare_id), (ny["id"].as_i64().unwrap(), Some(1)));
    let falt: serde_json::Value = serde_json::from_str(&logg[0].falt).unwrap();
    assert_eq!(falt["losenord_hash"], json!({ "dolt": true }), "varken lösenordet eller dess hash får loggas");
    assert!(!logg[0].falt.contains("argon2"));
}

#[tokio::test]
async fn origin_och_host_jamfors_med_hela_vardnamnet() {
    let (app, _db, _dir) = tom_server().await;
    let halsa = |namn: &'static str, varde: &'static str| {
        let app = app.clone();
        async move {
            let req = Request::builder().uri("/health").header(namn, varde).body(Body::empty()).unwrap();
            app.oneshot(req).await.unwrap().status()
        }
    };
    for o in ["http://127.0.0.1", "http://127.0.0.1:8100", "http://localhost:5173", "https://localhost", "http://[::1]:8100", "tauri://localhost"] {
        assert_eq!(halsa("origin", o).await, StatusCode::OK, "{o}");
    }
    for o in [
        "http://127.0.0.1.example.com",
        "http://localhost.example.com",
        "http://localhost@example.com",
        "http://127.0.0.10",
        "tauri://example.com",
        "ftp://localhost",
        "localhost",
        "null",
        "",
    ] {
        assert_eq!(halsa("origin", o).await, StatusCode::FORBIDDEN, "{o:?}");
    }
    for h in ["127.0.0.1:8100", "localhost", "LOCALHOST:8100", "[::1]:8100"] {
        assert_eq!(halsa("host", h).await, StatusCode::OK, "{h}");
    }
    for h in ["example.com", "localhost.example.com:8100", "127.0.0.1.example.com", ""] {
        assert_eq!(halsa("host", h).await, StatusCode::FORBIDDEN, "{h:?}");
    }
}

#[tokio::test]
async fn nyckel_for_forslag_kan_foresla_och_ta_tillbaka_men_inte_godkanna() {
    let (app, db, _dir) = tom_server().await;
    let bearer = format!("Bearer {TOKEN}");
    let som_ett = [("authorization", bearer.as_str()), ("x-actor-id", "1")];
    post(&app, "/api/v1/auth/users", &som_ett[..1], &anvandare("anna")).await;
    let fid = post(&app, "/api/v1/companies", &som_ett, &foretaget(1)).await.1["id"].as_i64().unwrap();
    let ctx = ForetagCtx::new(fid, Actor::new(1, "anna", "test"));
    let (_, nyckel) = foretag::skapa_api_nyckel(&db, &ctx, "ai", &["las".into(), "forslag".into()]).await.unwrap();
    let nyckel = format!("Bearer {nyckel}");
    let nyckel = [("authorization", nyckel.as_str())];
    let adress = format!("/api/v1/companies/{fid}/commands");
    let ver = json!({ "command": "bokfor_verifikation", "payload": { "datum": "2025-03-10", "text": "Köp", "motpart": "Järnia",
        "rader": [{ "konto": 5410, "ore": 100 }, { "konto": 1930, "ore": -100 }] } });
    let foresla = json!({ "command": "foresla_bokforing", "payload": { "motivering": "Prov", "kommando": ver } });
    let med_id = |namn: &str, id: &Value| json!({ "command": namn, "payload": { "forslag_id": id } });

    assert_eq!(post(&app, &adress, &nyckel, &ver).await.0, StatusCode::UNAUTHORIZED);
    let (status, forsta) = post(&app, &adress, &nyckel, &foresla).await;
    assert_eq!(status, StatusCode::CREATED, "{forsta}");
    let id = &forsta["result"]["id"];
    assert_eq!(post(&app, &adress, &nyckel, &med_id("godkann_forslag", id)).await.0, StatusCode::UNAUTHORIZED);
    let (_, svar) = post(&app, &adress, &nyckel, &med_id("ta_tillbaka_forslag", id)).await;
    assert_eq!(svar["result"]["status"], "tillbaka");

    let id = post(&app, &adress, &nyckel, &foresla).await.1["result"]["id"].clone();
    let godkann = format!("/api/v1/companies/{fid}/proposals/{id}/approve");
    let (status, svar) = post(&app, &godkann, &som_ett, &json!({ "svar": "" })).await;
    assert!(status.is_success() && svar["verifikation"]["id"].is_i64(), "{svar}");
}
