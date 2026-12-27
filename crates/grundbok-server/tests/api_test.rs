use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use grundbok_core::auth::hash_token;
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::modul::ModulRegistry;
use grundbok_core::{Bolagsform, Db, FileStore, Metod};
use grundbok_server::{build_router, AppState};
use tower::ServiceExt;

async fn test_app() -> (axum::Router, i64, String, tempfile::TempDir) {
    let db = Db::connect_memory().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();
    let uid = foretag::skapa_anvandare(&db, "bengt", "Bengt", "b@example.se", "hemligt123")
        .await
        .unwrap();
    let f = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "API Test AB".into(),
            orgnr: "559000-0001".into(),
            form: Bolagsform::Enskild,
            metod: Metod::Kontant,
            momsregistrerad: true,
            momsperiod: Some("ar".into()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let token = "gb_test_service_token".to_string();
    let state = Arc::new(AppState {
        db,
        store,
        moduler: ModulRegistry::new(),
        service_token_hash: hash_token(&token),
        local_mode: true,
    });
    (build_router(state), f.id, token, dir)
}

#[tokio::test]
async fn origin_guard_openapi_dry_run_och_idempotency() {
    let (app, fid, token, _dir) = test_app().await;

    // 1. Elak extern Origin måste nekas med 403 Forbidden i lokalt läge
    let bad_origin = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/health")
                .header(header::ORIGIN, "https://evil.example.com")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_origin.status(), StatusCode::FORBIDDEN);

    // 2. OpenAPI 3.1 måste returneras giltigt
    let oapi = app
        .clone()
        .oneshot(Request::builder().uri("/openapi.json").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(oapi.status(), StatusCode::OK);

    // 3. Saknad auth måste ge 401
    let unauth = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/accounts"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // 4. Provkörning (?dry_run=true) sparar inget
    let body = serde_json::json!({
        "datum": "2026-03-01",
        "text": "Testköp",
        "motpart": "Jula",
        "rader": [
            {"konto": 5410, "ore": 8000},
            {"konto": 2641, "ore": 2000},
            {"konto": 1930, "ore": -10000}
        ]
    });
    let dry = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/vouchers?dry_run=true"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dry.status(), StatusCode::OK);

    // 5. Idempotency-Key: två identiska POST bokför bara en gång (2026-A1)
    let r1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/vouchers"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("idempotency-key", "req-abc-123")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::CREATED);

    let r2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/vouchers"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("idempotency-key", "req-abc-123")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::CREATED);

    let list = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/vouchers"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(list.into_body(), 1024 * 1024).await.unwrap();
    let vers: Vec<serde_json::Value> = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(vers.len(), 1, "Idempotency-Key måste förhindra dubbelbokföring");

    // 6. Single-lane Command API: GET /api/v1/commands + POST /api/v1/companies/{fid}/commands
    let cat = app
        .clone()
        .oneshot(Request::builder().uri("/api/v1/commands").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(cat.status(), StatusCode::OK);

    let cmd_body = serde_json::json!({
        "command": "skapa_kund",
        "payload": {
            "namn": "Kommandokund AB",
            "adress": "Testgatan 1",
            "ort": "Malmö",
            "orgnr": "556111-2222"
        }
    });
    let cmd_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/commands"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("idempotency-key", "cmd-kund-1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(cmd_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cmd_res.status(), StatusCode::CREATED);
}
