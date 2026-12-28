use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use grundbok_core::auth::hash_token;
use grundbok_core::dokument;
use grundbok_core::faktura::{self, NyFakturaRad};
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::modul::ModulRegistry;
use grundbok_core::{Actor, Bolagsform, Db, FileStore, ForetagCtx, Metod};
use grundbok_server::events::EventBus;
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
        events: EventBus::new(),
        service_token_hash: hash_token(&token),
        local_mode: true,
        servernamn: Vec::new(),
        sessioner: Default::default(),
        avslut: Default::default(),
        aterstallning: Default::default(),
        plugins: Default::default(),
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
                .header("x-actor-id", "1")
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
                .header("x-actor-id", "1")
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
                .header("x-actor-id", "1")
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
                .header("x-actor-id", "1")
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
                .header("x-actor-id", "1")
                .header("idempotency-key", "cmd-kund-1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(cmd_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cmd_res.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn app1_bokfor_och_app2_tar_emot_realtidsevent_via_sse() {
    let db = Db::connect_memory().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();
    let uid = foretag::skapa_anvandare(&db, "sara", "Sara", "s@example.se", "hemligt123")
        .await
        .unwrap();
    let f = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "SSE Test AB".into(),
            orgnr: "559444-5566".into(),
            form: Bolagsform::Ab,
            metod: Metod::Faktura,
            momsregistrerad: true,
            momsperiod: Some("ar".into()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let token = "gb_sse_token".to_string();
    let events = EventBus::new();
    let mut app2_rx = events.subscribe();

    let state = Arc::new(AppState {
        db,
        store,
        moduler: ModulRegistry::new(),
        events,
        service_token_hash: hash_token(&token),
        local_mode: true,
        servernamn: Vec::new(),
        sessioner: Default::default(),
        avslut: Default::default(),
        aterstallning: Default::default(),
        plugins: Default::default(),
    });
    let app = build_router(state);

    // APP1 bokför en verifikation via den gemensamma kommandokanalen
    let cmd = serde_json::json!({
        "command": "bokfor_verifikation",
        "payload": {
            "datum": "2026-03-10",
            "text": "Realtidstest",
            "motpart": "Leverantör AB",
            "rader": [
                {"konto": 6110, "ore": 8000},
                {"konto": 2641, "ore": 2000},
                {"konto": 1930, "ore": -10000}
            ]
        }
    });
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{}/commands", f.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header("x-actor-name", "app1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(cmd.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);

    // APP2 tar emot realtidshändelsen direkt
    let ev = app2_rx.recv().await.unwrap();
    assert_eq!(ev.foretag_id, f.id);
    assert_eq!(ev.event, "bokfor_verifikation");
    assert_eq!(ev.actor, "app1");
    assert_eq!(ev.data["nr"], "2026-A1");

    // Verifiera att SSE-endpointen svarar 200 text/event-stream
    let sse_resp = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{}/events", f.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    let ct = sse_resp
        .headers()
        .get(header::CONTENT_TYPE)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(ct.starts_with("text/event-stream"));
}

#[tokio::test]
async fn filuppladdning_lankas_till_verifikation_och_laddas_ner_verifierat() {
    let (app, fid, token, _dir) = test_app().await;

    // 1. Ladda upp kvitto via multipart POST /receipts
    let boundary = "----TestBoundary123";
    let payload = b"%PDF-1.4 kvitto-innehall-for-test";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"kvitto på färg.pdf\"\r\nContent-Type: application/pdf\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(payload);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let up = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/receipts"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header(header::CONTENT_TYPE, format!("multipart/form-data; boundary={boundary}"))
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(up.status(), StatusCode::CREATED);
    let up_json: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(up.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    let uid = up_json["id"].as_i64().unwrap();

    // 2. Bokför verifikation med underlag_ids: [uid] via kommandokanalen
    let cmd = serde_json::json!({
        "command": "bokfor_verifikation",
        "payload": {
            "datum": "2026-03-10",
            "text": "Kvitto inköp",
            "motpart": "Butiken AB",
            "rader": [
                {"konto": 6110, "ore": 8000},
                {"konto": 2641, "ore": 2000},
                {"konto": 1930, "ore": -10000}
            ],
            "underlag_ids": [uid]
        }
    });
    let bok = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/commands"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(cmd.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bok.status(), StatusCode::CREATED);
    let bok_json: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(bok.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    let vid = bok_json["result"]["verifikation"]["id"].as_i64().unwrap();

    // 3. Verifiera att underlaget är kopplat på GET /vouchers/{vid}/attachments
    let att = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/vouchers/{vid}/attachments"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(att.status(), StatusCode::OK);
    let att_list: Vec<serde_json::Value> =
        serde_json::from_slice(&axum::body::to_bytes(att.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(att_list.len(), 1);
    assert_eq!(att_list[0]["id"].as_i64().unwrap(), uid);

    // 4. Ladda ner filen och verifiera att exakt samma SHA-256-verifierade bytes kommer tillbaka
    let dl = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/receipts/{uid}/download"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dl.status(), StatusCode::OK);
    assert_eq!(
        dl.headers()[header::CONTENT_DISPOSITION],
        "inline; filename=\"kvitto_p__f_rg.pdf\"; filename*=UTF-8''kvitto_p%C3%A5_f%C3%A4rg.pdf"
    );
    let dl_bytes = axum::body::to_bytes(dl.into_body(), 1024 * 1024).await.unwrap();
    assert_eq!(dl_bytes.as_ref(), payload);
}

#[tokio::test]
async fn ai_discover_och_valj_leverantor() {
    let (app, fid, token, _dir) = test_app().await;

    // 1. Hämta AI-översikt (lokala servrar + Claude/Codex/AGY + MCP-mallar)
    let disc = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/ai/discover"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(disc.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(disc.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert!(body["lokala"].as_array().unwrap().iter().any(|s| s["id"] == "ollama"));
    assert!(body["lokala"].as_array().unwrap().iter().any(|s| s["id"] == "strata"));
    assert!(body["moln"].as_array().unwrap().iter().any(|s| s["id"] == "claude"));
    assert!(body["moln"].as_array().unwrap().iter().any(|s| s["id"] == "codex"));
    assert!(body["moln"].as_array().unwrap().iter().any(|s| s["id"] == "agy"));
    assert!(body["agent_mcp"]["claude"].is_object());
    assert!(body["agent_mcp"]["codex"].is_object());
    assert!(body["agent_mcp"]["agy"].is_object());

    // 2. Välj lokal AI (t.ex. strata) via kommandokanalen
    let cmd = serde_json::json!({
        "command": "valj_ai_leverantor",
        "payload": { "leverantor": "strata", "modell": "strata-vision-7b" }
    });
    let res = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/commands"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(cmd.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
}

#[tokio::test]
async fn samtidiga_anrop_med_samma_idempotency_key_bokfor_bara_en_gang() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::connect_sqlite(dir.path().join("idem_concurrent.sqlite3"))
        .await
        .unwrap();
    let store = FileStore::new(dir.path().join("filer")).unwrap();
    let uid = foretag::skapa_anvandare(&db, "kalle", "Kalle", "k@example.se", "hemligt123")
        .await
        .unwrap();
    let f = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "Idem Concurrent AB".into(),
            orgnr: "559888-9900".into(),
            form: Bolagsform::Ab,
            metod: Metod::Faktura,
            momsregistrerad: true,
            momsperiod: Some("ar".into()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let token = "gb_concurrent_token".to_string();
    let state = Arc::new(AppState {
        db: db.clone(),
        store,
        moduler: ModulRegistry::new(),
        events: EventBus::new(),
        service_token_hash: hash_token(&token),
        local_mode: true,
        servernamn: Vec::new(),
        sessioner: Default::default(),
        avslut: Default::default(),
        aterstallning: Default::default(),
        plugins: Default::default(),
    });
    let app = build_router(state);

    // 10 nycklar x 2 samtidiga POST /vouchers = 20 anrop -> måste ge exakt 10 verifikationer
    let mut handles = Vec::new();
    for i in 0..10 {
        for _ in 0..2 {
            let app_c = app.clone();
            let tok = token.clone();
            let fid = f.id;
            let key = format!("concurrent-key-{i}");
            handles.push(tokio::spawn(async move {
                let body = serde_json::json!({
                    "datum": "2026-03-10",
                    "text": format!("Köp {i}"),
                    "motpart": "Butik AB",
                    "rader": [
                        {"konto": 5410, "ore": 8000},
                        {"konto": 2641, "ore": 2000},
                        {"konto": 1930, "ore": -10000}
                    ]
                });
                let resp = app_c
                    .oneshot(
                        Request::builder()
                            .method("POST")
                            .uri(format!("/api/v1/companies/{fid}/vouchers"))
                            .header(header::AUTHORIZATION, format!("Bearer {tok}"))
                            .header("x-actor-id", "1")
                            .header("idempotency-key", key)
                            .header(header::CONTENT_TYPE, "application/json")
                            .body(Body::from(body.to_string()))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(resp.status(), StatusCode::CREATED);
                let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                    .await
                    .unwrap();
                let val: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                (i, val["nr"].as_str().unwrap().to_string())
            }));
        }
    }

    let mut per_nyckel = std::collections::BTreeMap::<usize, Vec<String>>::new();
    for h in handles {
        let (i, nr) = h.await.unwrap();
        per_nyckel.entry(i).or_default().push(nr);
    }

    for (i, nrs) in per_nyckel {
        assert_eq!(nrs.len(), 2);
        assert_eq!(nrs[0], nrs[1], "Nyckel {i} måste returnera samma verifikationsnummer");
    }

    let (antal,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM verifikation")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(antal, 10, "10 nycklar får ge exakt 10 verifikationer, inte 20");
}

#[tokio::test]
async fn idempotency_key_med_annat_innehall_ger_409() {
    let (app, fid, token, _dir) = test_app().await;

    let body_1kr = serde_json::json!({
        "datum": "2026-03-10",
        "text": "Köp 1 kr",
        "motpart": "Butik AB",
        "rader": [
            {"konto": 5410, "ore": 100},
            {"konto": 1930, "ore": -100}
        ]
    });
    let body_999 = serde_json::json!({
        "datum": "2026-03-10",
        "text": "Köp 9,99 kr",
        "motpart": "Butik AB",
        "rader": [
            {"konto": 5410, "ore": 999},
            {"konto": 1930, "ore": -999}
        ]
    });

    // 1. POST /vouchers med nyckel k och 1 kr -> 201
    let r1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/vouchers"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header("idempotency-key", "k")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body_1kr.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::CREATED);

    // 2. Samma nyckel k men annat innehåll (9,99 kr) -> 409 Conflict
    let r2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/vouchers"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header("idempotency-key", "k")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body_999.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::CONFLICT);

    // 3. Samma nyckel k med identiskt innehåll (1 kr) -> 201 med cachat svar
    let r3 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/vouchers"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header("idempotency-key", "k")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body_1kr.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r3.status(), StatusCode::CREATED);

    // 4. Endast en verifikation ska finnas i databasen
    let list = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/vouchers"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let vers: Vec<serde_json::Value> =
        serde_json::from_slice(&axum::body::to_bytes(list.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(vers.len(), 1);
}

#[tokio::test]
async fn bokfor_underlag_via_kommando_med_provkorning() {
    let (app, fid, token, _dir) = test_app().await;

    // 1. Ladda upp kvitto via multipart
    let boundary = "----grundboktest31";
    let body = format!(
        "--{boundary}\r\n\
         Content-Disposition: form-data; name=\"file\"; filename=\"kvitto31.pdf\"\r\n\
         Content-Type: application/pdf\r\n\r\n\
         %PDF-1.4 kvitto31\r\n\
         --{boundary}--\r\n"
    );
    let up = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/receipts"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header(header::CONTENT_TYPE, format!("multipart/form-data; boundary={boundary}"))
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(up.status(), StatusCode::CREATED);
    let up_body: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(up.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    let uid = up_body["id"].as_i64().unwrap();

    // 2. Provkör bokfor_underlag (?dry_run=true) -> räknar ut netto 10 000 + moms 2 500 mot 1930
    let cmd = serde_json::json!({
        "command": "bokfor_underlag",
        "payload": {
            "underlag_id": uid,
            "datum": "2025-05-01",
            "leverantor": "Programvaru AB",
            "text": "Licens",
            "kostnadskonto": 5420,
            "total_ore": 12500,
            "moms_ore": 2500
        }
    });
    let dry = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/commands?dry_run=true"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(cmd.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dry.status(), StatusCode::OK);
    let dry_body: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(dry.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(dry_body["dry_run"], true);
    assert_eq!(dry_body["result"]["omslutning"], 12500);

    // 3. Bokför kvittot på riktigt
    let save = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/commands"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(cmd.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(save.status(), StatusCode::CREATED);
    let save_body: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(save.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    let ver_id = save_body["result"]["verifikation"]["id"].as_i64().unwrap();

    // 4. Verifiera att kvittot är kopplat till verifikationen
    let bilagor = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/vouchers/{ver_id}/attachments"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bilagor.status(), StatusCode::OK);
    let list: Vec<serde_json::Value> =
        serde_json::from_slice(&axum::body::to_bytes(bilagor.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["id"], uid);
}

#[tokio::test]
async fn satt_ingaende_balans_via_kommando_och_provkorning() {
    let (app, fid, token, _dir) = test_app().await;

    // Skapa ett första räkenskapsår via en verifikation eller hämta befintligt?
    // Testföretaget har ännu inget räkenskapsår, så vi bokför först en verifikation eller kollar fiscal-years.
    let v_req = serde_json::json!({
        "command": "bokfor_verifikation",
        "payload": {
            "datum": "2025-05-01",
            "text": "Start",
            "motpart": "Kund AB",
            "rader": [
                {"konto": 1930, "ore": 10000},
                {"konto": 3001, "ore": -10000}
            ]
        }
    });
    let v_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/commands"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(v_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(v_res.status(), StatusCode::CREATED);
    let v_body: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(v_res.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    let ar_id = v_body["result"]["verifikation"]["ar_id"].as_i64().unwrap();

    // 1. Provkör ingående balans (?dry_run=true) -> sparar inget
    let ib_cmd = serde_json::json!({
        "command": "satt_ingaende_balans",
        "payload": {
            "ar_id": ar_id,
            "rader": [
                {"konto": 1930, "ore": 500000},
                {"konto": 2010, "ore": -500000}
            ]
        }
    });
    let dry = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/commands?dry_run=true"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(ib_cmd.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dry.status(), StatusCode::OK);
    let dry_body: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(dry.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(dry_body["dry_run"], true);
    assert_eq!(dry_body["result"]["omslutning"], 500000);

    // 2. Spara ingående balans på riktigt
    let save = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/commands"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(ib_cmd.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(save.status(), StatusCode::CREATED);

    // 3. Balansräkningen ska nu inkludera 500 000 + 10 000 = 510 000 på 1930
    let kapital = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/partners/capital?ar_id={ar_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(kapital.status(), StatusCode::OK);
    let kapital = axum::body::to_bytes(kapital.into_body(), 1024 * 1024).await.unwrap();
    let kapital: serde_json::Value = serde_json::from_slice(&kapital).unwrap();
    assert_eq!((&kapital["ar_id"], &kapital["delagare"]), (&serde_json::json!(ar_id), &serde_json::json!([])));

    let bs = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/reports/balance-sheet?ar_id={ar_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bs.status(), StatusCode::OK);
    let bs_body = String::from_utf8(
        axum::body::to_bytes(bs.into_body(), 1024 * 1024).await.unwrap().to_vec(),
    )
    .unwrap();
    assert!(bs_body.contains("510000"), "balansräkningen måste inkludera ingående balans: {bs_body}");
}

#[tokio::test]
async fn importera_granska_och_lista_bankrader_via_api() {
    let (app, fid, token, _dir) = test_app().await;

    // 1. Granska inklistrad text före sparande (?dry_run=true) -> sparar inget
    let klistrad_req = serde_json::json!({
        "format": "klistrad",
        "innehall": "2025-04-10\tBankavgift\t-50,00\t950,00\n2025-04-12\tInbetalning\t1000,00\t1950,00"
    });
    let dry = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/bank/import?dry_run=true"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(klistrad_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dry.status(), StatusCode::OK);
    let dry_body: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(dry.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(dry_body["dry_run"], true);
    assert_eq!(dry_body["antal"], 2);

    // 2. Importera CSV på riktigt
    let csv_req = serde_json::json!({
        "format": "csv",
        "filnamn": "kontoutdrag.csv",
        "konto": 1930,
        "delimiter": ";",
        "datum_col": 0,
        "text_col": 1,
        "belopp_col": 2,
        "innehall": "Datum;Text;Belopp\n2025-04-10;Bankavgift;-50,00\n2025-04-12;Kundbetalning;1250,00\n"
    });
    let imp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/bank/import"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(csv_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(imp.status(), StatusCode::OK);
    let imp_body: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(imp.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(imp_body["nya"], 2);
    assert_eq!(imp_body["dubbletter"], 0);

    // 3. Lista bankrader med status=ny
    let list = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/bank/transactions?status=ny"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list.status(), StatusCode::OK);
    let rader: Vec<serde_json::Value> =
        serde_json::from_slice(&axum::body::to_bytes(list.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(rader.len(), 2);
}

#[tokio::test]
async fn tjanstetoken_kraver_giltigt_och_aktivt_x_actor_id_vid_skrivning() {
    let db = Db::connect_memory().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();
    let uid_aktiv = foretag::skapa_anvandare(&db, "anna", "Anna", "a@example.se", "hemligt123")
        .await
        .unwrap();
    let uid_inaktiv = foretag::skapa_anvandare(&db, "inaktiv", "Inaktiv", "i@example.se", "hemligt123")
        .await
        .unwrap();
    let f = foretag::skapa_foretag(
        &db,
        uid_aktiv,
        NyttForetag {
            namn: "Actor Test AB".into(),
            orgnr: "559000-0081".into(),
            form: Bolagsform::Ab,
            metod: Metod::Faktura,
            momsregistrerad: true,
            momsperiod: Some("ar".into()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let ctx = grundbok_core::ForetagCtx::new(f.id, grundbok_core::Actor::new(uid_aktiv, "anna", "test"));
    let mut tx = db.begin_handelse(&ctx, "test").await.unwrap();
    sqlx::query("UPDATE anvandare SET aktiv = 0 WHERE id = ?").bind(uid_inaktiv).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    let token = "gb_test_service_token_81".to_string();
    let state = Arc::new(AppState {
        db,
        store,
        moduler: ModulRegistry::new(),
        events: EventBus::new(),
        service_token_hash: hash_token(&token),
        local_mode: true,
        servernamn: Vec::new(),
        sessioner: Default::default(),
        avslut: Default::default(),
        aterstallning: Default::default(),
        plugins: Default::default(),
    });
    let app = build_router(state);

    let body = serde_json::json!({
        "datum": "2025-05-01",
        "text": "Testköp",
        "motpart": "Lev AB",
        "rader": [
            {"konto": 5410, "ore": 10000},
            {"konto": 1930, "ore": -10000}
        ]
    });

    // 1. Utan X-Actor-Id -> 400 Bad Request
    let utan = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{}/vouchers", f.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(utan.status(), StatusCode::BAD_REQUEST);

    // 2. Ogiltigt (icke-numeriskt) X-Actor-Id -> 400 Bad Request
    let ogiltigt = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{}/vouchers", f.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "inte-ett-tal")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ogiltigt.status(), StatusCode::BAD_REQUEST);

    // 3. Obefintligt X-Actor-Id (999) -> 400 Bad Request (inte 500)
    let saknas = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{}/vouchers", f.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "999")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(saknas.status(), StatusCode::BAD_REQUEST);

    // 4. Inaktiv användare -> 400 Bad Request
    let inaktiv = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{}/vouchers", f.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", uid_inaktiv.to_string())
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(inaktiv.status(), StatusCode::BAD_REQUEST);

    // 5. Giltig aktiv användare -> 201 Created med rätt skapad_av_id
    let ok = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{}/vouchers", f.id))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", uid_aktiv.to_string())
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::CREATED);
    let ok_body: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(ok.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(ok_body["verifikation"]["skapad_av_id"], uid_aktiv);
}

#[tokio::test]
async fn avyttra_och_utrangera_inventarie_med_provkorning() {
    let (app, fid, token, _dir) = test_app().await;

    let post_cmd = |cmd: serde_json::Value, dry_run: bool| {
        let app = app.clone();
        let token = token.clone();
        let uri = if dry_run {
            format!("/api/v1/companies/{fid}/commands?dry_run=true")
        } else {
            format!("/api/v1/companies/{fid}/commands")
        };
        async move {
            let r = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(uri)
                        .header(header::AUTHORIZATION, format!("Bearer {token}"))
                        .header("x-actor-id", "1")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(cmd.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = r.status();
            let body: serde_json::Value =
                serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1024 * 1024).await.unwrap())
                    .unwrap();
            (status, body)
        }
    };

    // 1. Registrera två inventarier
    let (st, i1) = post_cmd(
        serde_json::json!({
            "command": "skapa_inventarie",
            "payload": { "namn": "Maskin A", "konto": 1220, "anskaffad": "2025-01-15", "anskaffning_ore": 1000000 }
        }),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let inv1_id = i1["result"]["id"].as_i64().unwrap();

    let (st, i2) = post_cmd(
        serde_json::json!({
            "command": "skapa_inventarie",
            "payload": { "namn": "Skrotad dator", "konto": 1250, "anskaffad": "2025-02-01", "anskaffning_ore": 500000 }
        }),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let inv2_id = i2["result"]["id"].as_i64().unwrap();

    // 2. Provkör försäljning med vinst (12 000 kr exkl. moms + 3 000 kr moms)
    let salj_cmd = serde_json::json!({
        "command": "avyttra_inventarie",
        "payload": {
            "inventarie_id": inv1_id,
            "slag": "sald",
            "datum": "2025-06-15",
            "ersattning_ore": 1200000,
            "moms_ore": 300000,
            "motpart": "Köpare AB"
        }
    });
    let (st, dry) = post_cmd(salj_cmd.clone(), true).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dry["dry_run"], true);

    // 3. Bokför försäljningen. I enskild firma minskar ersättningen inventariernas gemensamma värde
    let (st, res) = post_cmd(salj_cmd.clone(), false).await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(res["result"]["inventarie"]["avgang"], "sald");
    assert_eq!(res["result"]["inventarie"]["ersattning_ore"], 1200000);
    let rader = res["result"]["verifikation"]["rader"].as_array().unwrap();
    let belopp = |konto: i64| rader.iter().find(|r| r["konto_id"] == konto).map(|r| r["ore"].as_i64().unwrap());
    assert_eq!((belopp(1930), belopp(2611), belopp(1220)), (Some(1500000), Some(-300000), Some(-1200000)));
    assert_eq!(rader.len(), 3, "ingen vinst eller förlust");

    // 4. Sälja samma inventarie igen -> 409 Conflict
    let (st, _) = post_cmd(salj_cmd, false).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // 5. Utrangera inventarie 2 -> bara markerad, värdet dras av genom årets avskrivning
    let (st, utr) = post_cmd(
        serde_json::json!({
            "command": "avyttra_inventarie",
            "payload": { "inventarie_id": inv2_id, "slag": "utrangerad", "datum": "2025-07-01" }
        }),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(utr["result"]["inventarie"]["avgang"], "utrangerad");
    assert!(utr["result"]["verifikation"].is_null());

    // 6. Ångra utrangeringen
    let angra = serde_json::json!({ "command": "angra_avyttring", "payload": { "inventarie_id": inv2_id } });
    let (st, res) = post_cmd(angra, false).await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(res["result"]["avgang"], "");
}

#[tokio::test]
async fn hamta_verifikation_med_rader_rattelse_huvudbok_och_filter() {
    let (app, fid, token, _dir) = test_app().await;

    // 1. Bokför två verifikationer på olika datum
    let v1_body = serde_json::json!({
        "datum": "2025-02-10",
        "text": "Kontorsmaterial",
        "motpart": "Pappershandel AB",
        "rader": [
            { "konto": 6110, "ore": 10000 },
            { "konto": 1930, "ore": -10000 }
        ]
    });
    let r1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/vouchers"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(v1_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::CREATED);
    let r1_json: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(r1.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    let v1_id = r1_json["verifikation"]["id"].as_i64().unwrap();

    let v2_body = serde_json::json!({
        "datum": "2025-04-15",
        "text": "Konsultintäkt",
        "motpart": "Kund AB",
        "rader": [
            { "konto": 1930, "ore": 50000 },
            { "konto": 3001, "ore": -50000 }
        ]
    });
    let r2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/vouchers"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(v2_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::CREATED);

    // 2. Rätta v1 så att vi får rattar / rattas_av
    let ratta_req = serde_json::json!({ "datum": "2025-02-11" });
    let r_corr = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/vouchers/{v1_id}/correct"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(ratta_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_corr.status(), StatusCode::CREATED);
    let corr_json: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(r_corr.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    let vandning_id = corr_json["vandning"]["verifikation"]["id"].as_i64().unwrap();

    // 3. GET /vouchers/{id} för originalet visar rader och rattas_av
    let det1 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/vouchers/{v1_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(det1.status(), StatusCode::OK);
    let det1_json: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(det1.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(det1_json["rader"].as_array().unwrap().len(), 2);
    assert_eq!(det1_json["omslutning"], 10000);
    assert_eq!(det1_json["rattas_av"][0]["id"], vandning_id);
    assert!(det1_json["rattar"].is_null());

    // 4. GET /vouchers/{id} för vändningen visar rattar -> v1_id
    let det_v = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/vouchers/{vandning_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(det_v.status(), StatusCode::OK);
    let det_v_json: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(det_v.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(det_v_json["rattar"]["id"], v1_id);

    // 5. GET /reports/general-ledger?konto=1930 visar bara konto 1930 med alla 3 poster
    let hb = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/reports/general-ledger?konto=1930"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(hb.status(), StatusCode::OK);
    let hb_json: Vec<serde_json::Value> =
        serde_json::from_slice(&axum::body::to_bytes(hb.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(hb_json.len(), 1);
    assert_eq!(hb_json[0]["konto"], 1930);
    assert_eq!(hb_json[0]["poster"].as_array().unwrap().len(), 3);
    assert_eq!(hb_json[0]["utgaende"], 50000);

    // 6. Sökning, datumfilter och sidindelning i GET /vouchers
    let sok = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/vouchers?q=Konsult"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sok.status(), StatusCode::OK);
    let sok_json: Vec<serde_json::Value> =
        serde_json::from_slice(&axum::body::to_bytes(sok.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(sok_json.len(), 1);
    assert_eq!(sok_json[0]["text"], "Konsultintäkt");

    let datum = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/vouchers?fran=2025-04-01&tom=2025-04-30"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(datum.status(), StatusCode::OK);
    let datum_json: Vec<serde_json::Value> =
        serde_json::from_slice(&axum::body::to_bytes(datum.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(datum_json.len(), 1);

    let sida = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/vouchers?limit=1&offset=1"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sida.status(), StatusCode::OK);
    let sida_json: Vec<serde_json::Value> =
        serde_json::from_slice(&axum::body::to_bytes(sida.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(sida_json.len(), 1);
}

#[tokio::test]
async fn lista_och_hamta_kunder_fakturor_dokument_forslag_inventarier_logg_och_dok() {
    let (app, fid, token, _dir) = test_app().await;

    let post_cmd = |cmd: serde_json::Value| {
        let app = app.clone();
        let token = token.clone();
        async move {
            let r = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(format!("/api/v1/companies/{fid}/commands"))
                        .header(header::AUTHORIZATION, format!("Bearer {token}"))
                        .header("x-actor-id", "1")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(cmd.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = r.status();
            let body: serde_json::Value =
                serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1024 * 1024).await.unwrap())
                    .unwrap();
            (status, body)
        }
    };

    let get_json = |path: String| {
        let app = app.clone();
        let token = token.clone();
        async move {
            let r = app
                .oneshot(
                    Request::builder()
                        .uri(format!("/api/v1/companies/{fid}{path}"))
                        .header(header::AUTHORIZATION, format!("Bearer {token}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = r.status();
            let body: serde_json::Value =
                serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1024 * 1024).await.unwrap())
                    .unwrap();
            (status, body)
        }
    };

    // 1. Kund
    let (st, k_res) = post_cmd(serde_json::json!({
        "command": "skapa_kund",
        "payload": { "namn": "Testkund AB", "orgnr": "556000-0001", "adress": "Storgatan 1", "postnr": "11122", "ort": "Stockholm" }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let kund_id = k_res["result"]["id"].as_i64().unwrap();

    let (st, kunder) = get_json("/customers".into()).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(kunder.as_array().unwrap().len(), 1);
    let (st, kund) = get_json(format!("/customers/{kund_id}")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(kund["namn"], "Testkund AB");

    // 2. Fakturautkast
    let (st, f_res) = post_cmd(serde_json::json!({
        "command": "skapa_faktura_utkast",
        "payload": {
            "kund_id": kund_id,
            "rader": [{ "beskrivning": "Konsulttid", "antal_tusendelar": 2000, "enhet": "tim", "apris_ore": 100000, "momssats": 25 }]
        }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let faktura_id = f_res["result"]["id"].as_i64().unwrap();

    let (st, fakturor) = get_json("/invoices?status=utkast".into()).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(fakturor.as_array().unwrap().len(), 1);
    let (st, faktura_det) = get_json(format!("/invoices/{faktura_id}")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(faktura_det["rader"].as_array().unwrap().len(), 1);
    assert_eq!(faktura_det["summor"]["total"], 250000);

    // 3. Offert och följesedel + PDF
    let (st, o_res) = post_cmd(serde_json::json!({
        "command": "skapa_dokument",
        "payload": {
            "slag": "offert",
            "kund_id": kund_id,
            "datum": "2025-03-01",
            "giltig_dagar": 30,
            "rader": [{ "beskrivning": "Projekt A", "antal_tusendelar": 1000, "enhet": "st", "apris_ore": 50000, "momssats": 25 }]
        }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let offert_id = o_res["result"]["id"].as_i64().unwrap();

    let (st, d_list) = get_json("/documents?slag=offert".into()).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(d_list.as_array().unwrap().len(), 1);
    let (st, d_det) = get_json(format!("/documents/{offert_id}")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(d_det["rader"].as_array().unwrap().len(), 1);
    assert_eq!(d_det["rader"][0]["netto_ore"], 50000);
    assert_eq!((&d_det["summor"]["moms"], &d_det["summor"]["total"]), (&serde_json::json!(12500), &serde_json::json!(62500)));

    let pdf_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/documents/{offert_id}/pdf"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pdf_resp.status(), StatusCode::OK);
    let pdf_bytes = axum::body::to_bytes(pdf_resp.into_body(), 1024 * 1024).await.unwrap();
    assert!(pdf_bytes.starts_with(b"%PDF-1.4"));

    // 4. Förslag
    let forslag_req = serde_json::json!({
        "motivering": "Kontorsmaterial",
        "verifikation": {
            "datum": "2025-03-05",
            "text": "Papper",
            "motpart": "Handel AB",
            "rader": [
                { "konto": 6110, "ore": 10000 },
                { "konto": 1930, "ore": -10000 }
            ]
        }
    });
    let fp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/proposals"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(forslag_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fp.status(), StatusCode::CREATED);
    let fp_json: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(fp.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    let forslag_id = fp_json["id"].as_i64().unwrap();

    let (st, p_list) = get_json("/proposals?status=vantar".into()).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p_list.as_array().unwrap().len(), 1);
    let (st, p_one) = get_json(format!("/proposals/{forslag_id}")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p_one["status"], "vantar");

    // 5. Inventarie
    let (st, i_res) = post_cmd(serde_json::json!({
        "command": "skapa_inventarie",
        "payload": { "namn": "Arbetsdator", "konto": 1220, "anskaffad": "2025-02-01", "anskaffning_ore": 2500000, "anvandningstid": 5 }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let inv_id = i_res["result"]["id"].as_i64().unwrap();
    let (st, i_list) = get_json("/assets".into()).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(i_list.as_array().unwrap().len(), 1);
    let (st, i_one) = get_json(format!("/assets/{inv_id}")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(i_one["namn"], "Arbetsdator");

    // 6. Systemdokumentation (tom lista + 404 på saknat id)
    let (st, sd_list) = get_json("/system-docs".into()).await;
    assert_eq!(st, StatusCode::OK);
    assert!(sd_list.is_array());
    let (st, _) = get_json("/system-docs/9999".into()).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 7. Delägare, avstämningar och ändringslogg
    let (st, del_list) = get_json("/partners".into()).await;
    assert_eq!(st, StatusCode::OK);
    assert!(del_list.is_array());
    let (st, kapital) = get_json("/partners/capital".into()).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "inget räkenskapsår än: {kapital}");

    let (st, avst_list) = get_json("/bank/reconciliations".into()).await;
    assert_eq!(st, StatusCode::OK);
    assert!(avst_list.is_array());

    let (st, logg) = get_json("/audit-log?limit=10".into()).await;
    assert_eq!(st, StatusCode::OK);
    assert!(logg.is_array());
}

#[tokio::test]
async fn andra_foretag_metod_momsperiod_kontoval_bankkonto_och_mall() {
    let (app, fid, token, _dir) = test_app().await;

    let post_cmd = |cmd: serde_json::Value| {
        let app = app.clone();
        let token = token.clone();
        async move {
            let r = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(format!("/api/v1/companies/{fid}/commands"))
                        .header(header::AUTHORIZATION, format!("Bearer {token}"))
                        .header("x-actor-id", "1")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(cmd.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = r.status();
            let body: serde_json::Value =
                serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1024 * 1024).await.unwrap())
                    .unwrap();
            (status, body)
        }
    };

    // 1. Uppdatera företagsuppgifter
    let (st, res) = post_cmd(serde_json::json!({
        "command": "uppdatera_foretag",
        "payload": {
            "adress": "Nygatan 12",
            "postnr": "41101",
            "ort": "Göteborg",
            "bankgiro": "5555-1234",
            "betalningsvillkor": 15
        }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(res["result"]["adress"], "Nygatan 12");
    assert_eq!(res["result"]["bankgiro"], "5555-1234");
    assert_eq!(res["result"]["betalningsvillkor"], 15);

    // 2. Byt bokföringsmetod och momsperiod medan året är tomt -> OK
    let (st, res) = post_cmd(serde_json::json!({
        "command": "byt_bokforingsmetod",
        "payload": { "metod": "kontant" }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(res["result"]["metod"], "kontant");

    let (st, res) = post_cmd(serde_json::json!({
        "command": "byt_momsperiod",
        "payload": { "momsperiod": "kvartal" }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(res["result"]["momsperiod"], "kvartal");

    // 3. Lägg till eget konto och ändra kontonamn -> syns i GET /accounts
    let (st, _) = post_cmd(serde_json::json!({
        "command": "spara_kontoval",
        "payload": { "konto": 1931, "namn": "Sparkonto Företag" }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let acc_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/accounts"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let accs: Vec<serde_json::Value> =
        serde_json::from_slice(&axum::body::to_bytes(acc_resp.into_body(), 1024 * 1024).await.unwrap())
            .unwrap();
    assert!(accs.iter().any(|a| a["nummer"] == 1931 && a["namn"] == "Sparkonto Företag"));

    // 4. Lägg till bankkonto -> syns i GET /bank/accounts, ta bort -> borta
    let (st, _) = post_cmd(serde_json::json!({
        "command": "lagg_till_bankkonto",
        "payload": { "konto": 1931, "kontonr": "9999-123456" }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let bk_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/bank/accounts"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let bks: Vec<serde_json::Value> =
        serde_json::from_slice(&axum::body::to_bytes(bk_resp.into_body(), 1024 * 1024).await.unwrap())
            .unwrap();
    assert!(bks.iter().any(|b| b["konto_id"] == 1931 && b["kontonr"] == "9999-123456"));

    let (st, _) = post_cmd(serde_json::json!({
        "command": "ta_bort_bankkonto",
        "payload": { "konto": 1931 }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // 5. Uppdatera fakturamall -> syns i GET /template
    let (st, _) = post_cmd(serde_json::json!({
        "command": "uppdatera_mall",
        "payload": { "farg": "#123456", "faktura_avslut": "Tack för förtroendet!", "visa_qr": false }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let mall_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/template"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let mall: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(mall_resp.into_body(), 1024 * 1024).await.unwrap())
            .unwrap();
    assert_eq!(mall["farg"], "#123456");
    assert_eq!(mall["faktura_avslut"], "Tack för förtroendet!");
    assert_eq!(mall["visa_qr"], false);

    // Ladda upp en logotyp, visa mallen med den innan den sparas, och spara
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(40, 20, image::Rgb([200, 30, 30])).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let ladda_upp = |falt: &'static str, innehall: Vec<u8>| {
        let (app, token) = (app.clone(), token.clone());
        async move {
            let mut body = b"--gr\r\nContent-Disposition: form-data; name=\"fil\"; filename=\"l.png\"\r\n\r\n".to_vec();
            body.extend(innehall);
            body.extend(b"\r\n--gr--\r\n");
            let r = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(format!("/api/v1/companies/{fid}/template/images?falt={falt}"))
                        .header(header::AUTHORIZATION, format!("Bearer {token}"))
                        .header("x-actor-id", "1")
                        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=gr")
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = r.status();
            let svar: serde_json::Value =
                serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1024 * 1024).await.unwrap()).unwrap();
            (status, svar)
        }
    };
    let (st, _) = ladda_upp("logotyp", b"ingen bild".to_vec()).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, svar) = ladda_upp("logotyp", png.into_inner()).await;
    assert_eq!(st, StatusCode::CREATED, "{svar}");
    for (slag, vantat) in [("faktura", StatusCode::OK), ("offert", StatusCode::OK), ("kvitto", StatusCode::BAD_REQUEST)] {
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/v1/companies/{fid}/template/preview/pdf?slag={slag}"))
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(serde_json::json!({ "logotyp": svar["fil"] }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), vantat, "{slag}");
        let bytes = axum::body::to_bytes(r.into_body(), 1024 * 1024).await.unwrap();
        assert_eq!(bytes.windows(8).any(|b| b == b"/Logotyp"), vantat == StatusCode::OK, "{slag}");
    }
    let (st, sparad) = post_cmd(serde_json::json!({ "command": "uppdatera_mall", "payload": { "logotyp": svar["fil"] } })).await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(sparad["result"]["logotyp"], svar["fil"]);

    // 6. Bokför en verifikation -> byte av bokföringsmetod måste nu nekas!
    let (st, _) = post_cmd(serde_json::json!({
        "command": "bokfor_verifikation",
        "payload": {
            "datum": "2025-02-01",
            "text": "Test",
            "motpart": "Lev AB",
            "rader": [
                { "konto": 6110, "ore": 10000 },
                { "konto": 1930, "ore": -10000 }
            ]
        }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = post_cmd(serde_json::json!({
        "command": "byt_bokforingsmetod",
        "payload": { "metod": "faktura" }
    }))
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn uppratta_underteckna_arsbokslut_k1_pdf_och_systemdokumentation() {
    let (app, fid, token, _dir) = test_app().await;

    let post_cmd = |cmd: serde_json::Value| {
        let app = app.clone();
        let token = token.clone();
        async move {
            let r = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(format!("/api/v1/companies/{fid}/commands"))
                        .header(header::AUTHORIZATION, format!("Bearer {token}"))
                        .header("x-actor-id", "1")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(cmd.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = r.status();
            let body: serde_json::Value =
                serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1024 * 1024).await.unwrap())
                    .unwrap();
            (status, body)
        }
    };

    // 1. Bokför en enkel post under 2025 (skapar räkenskapsår 2025 utan moms)
    let (st, v_res) = post_cmd(serde_json::json!({
        "command": "bokfor_verifikation",
        "payload": {
            "datum": "2025-05-10",
            "text": "Kontorsmaterial",
            "motpart": "Handel AB",
            "rader": [
                { "konto": 6110, "ore": 10000 },
                { "konto": 1930, "ore": -10000 }
            ]
        }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let ar_id = v_res["result"]["verifikation"]["ar_id"].as_i64().unwrap();

    // 2. K1 PDF kan alltid genereras
    let k1_pdf = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/closing/k1/pdf?ar_id={ar_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(k1_pdf.status(), StatusCode::OK);
    let k1_bytes = axum::body::to_bytes(k1_pdf.into_body(), 1024 * 1024).await.unwrap();
    assert!(k1_bytes.starts_with(b"%PDF-1.4"));

    // Genomgången går att läsa, men det här är inget aktiebolag
    for (adress, vantat) in [("review", 200), ("allocation-funds", 400), ("meeting-minutes/pdf", 400)] {
        let svar = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/companies/{fid}/closing/{adress}?ar_id={ar_id}"))
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(svar.status(), vantat, "{adress}");
    }

    // iXBRL-filen är bara för aktiebolag
    let svar = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/closing/k2/ixbrl?ar_id={ar_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"utan_revisor":true}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(svar.status(), StatusCode::BAD_REQUEST);

    // 3. Upprätta årsbokslut innan året är stängt -> 400
    let (st, _) = post_cmd(serde_json::json!({
        "command": "uppratta_arsbokslut",
        "payload": { "ar_id": ar_id }
    }))
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 4. Stäm av bank 1930 per 2025-12-31, redovisa momsen och stäng året
    let (st, _) = post_cmd(serde_json::json!({
        "command": "skapa_avstamning",
        "payload": {
            "ar_id": ar_id,
            "konto": 1930,
            "datum": "2025-12-31",
            "bank_ore": -10000
        }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = post_cmd(serde_json::json!({
        "command": "bokfor_momsperiod",
        "payload": { "start": "2025-01-01", "slut": "2025-12-31" }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = post_cmd(serde_json::json!({
        "command": "arsavslut",
        "payload": { "ar_id": ar_id }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // 5. Upprätta årsbokslut med U1–U4 -> 201 + verifierbar PDF
    let (st, stmt_res) = post_cmd(serde_json::json!({
        "command": "uppratta_arsbokslut",
        "payload": {
            "ar_id": ar_id,
            "upplysningar": {
                "u1": "Ingen ersättning från näringsfastighet",
                "u2": "Varulager under 5 000 kr har inte tagits upp"
            }
        }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let stmt_id = stmt_res["result"]["id"].as_i64().unwrap();
    assert_eq!(stmt_res["result"]["pdf_sha256"].as_str().unwrap().len(), 64);

    let pdf_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/closing/statements/{stmt_id}/pdf"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pdf_resp.status(), StatusCode::OK);
    let pdf_bytes = axum::body::to_bytes(pdf_resp.into_body(), 1024 * 1024).await.unwrap();
    assert!(pdf_bytes.starts_with(b"%PDF-1.4"));

    // 6. Ladda upp undertecknat exemplar och lås årsbokslutet
    let boundary = "----grundbok88";
    let mp_body = format!(
        "--{boundary}\r\n\
         Content-Disposition: form-data; name=\"file\"; filename=\"undertecknat.pdf\"\r\n\
         Content-Type: application/pdf\r\n\r\n\
         %PDF-1.4 signerat\r\n\
         --{boundary}--\r\n"
    );
    let up = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/receipts"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header(header::CONTENT_TYPE, format!("multipart/form-data; boundary={boundary}"))
                .body(Body::from(mp_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(up.status(), StatusCode::CREATED);
    let up_json: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(up.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    let uid = up_json["id"].as_i64().unwrap();

    let (st, sign_res) = post_cmd(serde_json::json!({
        "command": "underteckna_arsbokslut",
        "payload": { "arsbokslut_id": stmt_id, "underlag_id": uid }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(sign_res["result"]["undertecknat_id"], uid);

    // 7. Nytt försök efter undertecknande -> 409 Conflict
    let (st, _) = post_cmd(serde_json::json!({
        "command": "uppratta_arsbokslut",
        "payload": { "ar_id": ar_id }
    }))
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // 8. Systemdokumentation: version 1 -> samma text ger version 1 -> ny text ger version 2
    let (st, d1) = post_cmd(serde_json::json!({
        "command": "spara_systemdokumentation",
        "payload": { "text": "Systemdokumentation v1" }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(d1["result"]["version"], 1);

    let (st, d2) = post_cmd(serde_json::json!({
        "command": "spara_systemdokumentation",
        "payload": { "text": "Systemdokumentation v2" }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(d2["result"]["version"], 2);
}

#[tokio::test]
async fn uppdatera_kund_och_andra_ta_bort_fakturautkast_men_lasa_utfardad() {
    let (app, fid, token, _dir) = test_app().await;

    let post_cmd = |cmd: serde_json::Value| {
        let app = app.clone();
        let token = token.clone();
        async move {
            let r = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(format!("/api/v1/companies/{fid}/commands"))
                        .header(header::AUTHORIZATION, format!("Bearer {token}"))
                        .header("x-actor-id", "1")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(cmd.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = r.status();
            let body: serde_json::Value =
                serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1024 * 1024).await.unwrap())
                    .unwrap();
            (status, body)
        }
    };

    // 1. Skapa kund med postnr, epost och land
    let (st, k_res) = post_cmd(serde_json::json!({
        "command": "skapa_kund",
        "payload": {
            "namn": "Nordisk Kund AB",
            "adress": "Kungsgatan 1",
            "postnr": "11143",
            "ort": "Stockholm",
            "land": "SE",
            "epost": "ekonomi@example.com"
        }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let kund_id = k_res["result"]["id"].as_i64().unwrap();
    assert_eq!(k_res["result"]["postnr"], "11143");
    assert_eq!(k_res["result"]["epost"], "ekonomi@example.com");

    // 2. Uppdatera kunden
    let (st, ku_res) = post_cmd(serde_json::json!({
        "command": "uppdatera_kund",
        "payload": {
            "kund_id": kund_id,
            "ort": "Malmö",
            "postnr": "21118",
            "epost": "faktura@example.com"
        }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(ku_res["result"]["ort"], "Malmö");
    assert_eq!(ku_res["result"]["postnr"], "21118");

    // 3. Skapa två fakturautkast
    let (st, f1_res) = post_cmd(serde_json::json!({
        "command": "skapa_faktura_utkast",
        "payload": {
            "kund_id": kund_id,
            "rader": [{ "beskrivning": "Rad 1", "antal_tusendelar": 1000, "enhet": "st", "apris_ore": 10000, "momssats": 25 }]
        }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let f1_id = f1_res["result"]["id"].as_i64().unwrap();

    let (st, f2_res) = post_cmd(serde_json::json!({
        "command": "skapa_faktura_utkast",
        "payload": {
            "kund_id": kund_id,
            "rader": [{ "beskrivning": "Tillfällig", "antal_tusendelar": 1000, "enhet": "st", "apris_ore": 5000, "momssats": 25 }]
        }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let f2_id = f2_res["result"]["id"].as_i64().unwrap();

    // 4. Ändra utkast 1 och ta bort utkast 2
    let (st, fu_res) = post_cmd(serde_json::json!({
        "command": "uppdatera_faktura_utkast",
        "payload": {
            "faktura_id": f1_id,
            "betalningsvillkor": 15,
            "meddelande": "Uppdaterad text",
            "rader": [{ "beskrivning": "Ny rad", "antal_tusendelar": 2000, "enhet": "tim", "apris_ore": 50000, "momssats": 25 }]
        }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(fu_res["result"]["betalningsvillkor"], 15);
    assert_eq!(fu_res["result"]["meddelande"], "Uppdaterad text");

    let (st, _) = post_cmd(serde_json::json!({
        "command": "ta_bort_faktura_utkast",
        "payload": { "faktura_id": f2_id }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);

    // 5. Utfärda faktura 1 -> därefter måste både ändring och borttagning nekas (400)
    let (st, _) = post_cmd(serde_json::json!({
        "command": "utfarda_faktura",
        "payload": { "faktura_id": f1_id, "datum": "2025-04-01" }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = post_cmd(serde_json::json!({
        "command": "uppdatera_faktura_utkast",
        "payload": { "faktura_id": f1_id, "meddelande": "Försök ändra" }
    }))
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = post_cmd(serde_json::json!({
        "command": "ta_bort_faktura_utkast",
        "payload": { "faktura_id": f1_id }
    }))
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn ignorera_aterstall_bankrad_och_angra_bankimport() {
    let (app, fid, token, _dir) = test_app().await;

    let post_cmd = |cmd: serde_json::Value| {
        let app = app.clone();
        let token = token.clone();
        async move {
            let r = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(format!("/api/v1/companies/{fid}/commands"))
                        .header(header::AUTHORIZATION, format!("Bearer {token}"))
                        .header("x-actor-id", "1")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(cmd.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = r.status();
            let body: serde_json::Value =
                serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1024 * 1024).await.unwrap())
                    .unwrap();
            (status, body)
        }
    };

    // 1. Importera 2 bankrader
    let csv_req = serde_json::json!({
        "format": "csv",
        "filnamn": "felkonto.csv",
        "konto": 1930,
        "delimiter": ";",
        "datum_col": 0,
        "text_col": 1,
        "belopp_col": 2,
        "innehall": "Datum;Text;Belopp\n2025-05-01;Avgift;-50,00\n2025-05-02;Inbetalning;500,00\n"
    });
    let imp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/bank/import"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(csv_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(imp.status(), StatusCode::OK);
    let imp_json: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(imp.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    let imp_id = imp_json["import_id"].as_i64().unwrap();

    // 2. Hämta bankrader
    let list = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/bank/transactions?status=ny"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let rader: Vec<serde_json::Value> =
        serde_json::from_slice(&axum::body::to_bytes(list.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(rader.len(), 2);
    let rad_id = rader[0]["id"].as_i64().unwrap();

    // 3. Hoppa över och ta tillbaka bankrad
    let (st, ign) = post_cmd(serde_json::json!({
        "command": "ignorera_bankrad",
        "payload": { "bankrad_id": rad_id }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(ign["result"]["status"], "ignorerad");

    let (st, back) = post_cmd(serde_json::json!({
        "command": "aterstall_bankrad",
        "payload": { "bankrad_id": rad_id }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(back["result"]["status"], "ny");

    // 4. Ångra hela importen (ingen rad bokförd) -> 2 borttagna rader
    let (st, undo) = post_cmd(serde_json::json!({
        "command": "angra_bankimport",
        "payload": { "import_id": imp_id }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(undo["result"]["borttagna_rader"], 2);

    // 5. Importera igen, bokför en rad -> ångra importen måste nekas (409 Conflict)
    let imp2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/bank/import"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(csv_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(imp2.status(), StatusCode::OK);
    let imp2_json: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(imp2.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    let imp2_id = imp2_json["import_id"].as_i64().unwrap();

    let list2 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/bank/transactions?status=ny"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let rader2: Vec<serde_json::Value> =
        serde_json::from_slice(&axum::body::to_bytes(list2.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    let rad2_id = rader2[0]["id"].as_i64().unwrap();

    let (st, _) = post_cmd(serde_json::json!({
        "command": "bokfor_bankrad",
        "payload": { "bankrad_id": rad2_id, "motkonto": 6570, "motpart": "Banken" }
    }))
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = post_cmd(serde_json::json!({
        "command": "angra_bankimport",
        "payload": { "import_id": imp2_id }
    }))
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
}

#[tokio::test]
async fn sse_bankimport_last_event_id_och_resync_vid_efterslapning() {
    use tokio_stream::StreamExt;

    let (app, fid, token, _dir) = test_app().await;

    // 1. Importera bankrader -> skickar bank_importerad på SSE-bussen
    let csv_req = serde_json::json!({
        "format": "csv",
        "filnamn": "sse.csv",
        "konto": 1930,
        "delimiter": ";",
        "datum_col": 0,
        "text_col": 1,
        "belopp_col": 2,
        "innehall": "Datum;Text;Belopp\n2025-05-01;Avgift;-50,00\n"
    });
    let imp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{fid}/bank/import"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("x-actor-id", "1")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(csv_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(imp.status(), StatusCode::OK);

    // 2. Ett nummer som inte finns i loggen, till exempel från en äldre version -> klienten ska läsa om
    let sse = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/events"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("last-event-id", "1766000000000")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sse.status(), StatusCode::OK);
    let mut strom = sse.into_body().into_data_stream();
    let mut nasta = async || {
        let bit = tokio::time::timeout(std::time::Duration::from_secs(2), strom.next()).await;
        String::from_utf8_lossy(&bit.expect("timeout").expect("tom ström").expect("fel i strömmen")).into_owned()
    };
    assert!(nasta().await.contains("event: resync"));

    // 3. En ny import kommer i strömmen med ett nummer, och återupptagning från numret före ger samma händelse
    let igen = serde_json::json!({
        "format": "csv", "filnamn": "sse2.csv", "konto": 1930, "delimiter": ";",
        "datum_col": 0, "text_col": 1, "belopp_col": 2,
        "innehall": "Datum;Text;Belopp\n2025-05-02;Avgift;-60,00\n"
    });
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/companies/{fid}/bank/import"))
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header("x-actor-id", "1")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(igen.to_string()))
        .unwrap();
    assert_eq!(app.clone().oneshot(req).await.unwrap().status(), StatusCode::OK);
    let text = nasta().await;
    assert!(text.contains("event: bank_importerad"), "{text}");
    let id: u64 = text.lines().find_map(|r| r.strip_prefix("id: ")).unwrap().trim().parse().unwrap();
    let sse = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/events"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header("last-event-id", (id - 1).to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let bit = tokio::time::timeout(std::time::Duration::from_secs(2), sse.into_body().into_data_stream().next()).await;
    let text = String::from_utf8_lossy(&bit.unwrap().unwrap().unwrap()).into_owned();
    assert!(text.contains("event: bank_importerad") && text.contains(&format!("id: {id}")), "{text}");
}

#[tokio::test]
async fn ai_discover_anvander_serverns_aktuella_host_i_mcp_mallen() {
    let (app, fid, token, _dir) = test_app().await;

    let resp = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/ai/discover"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::HOST, "127.0.0.1:8100")
                .header("x-forwarded-host", "bokforing.local:9200")
                .header("x-forwarded-proto", "https")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    let args = body["agent_mcp"]["claude"]["mcpServers"]["grundbok"]["args"]
        .as_array()
        .unwrap();
    assert_eq!(args[1], "https://bokforing.local:9200");
}

#[tokio::test]
async fn kontroll_visar_ok_bokforing_och_bankskillnad() {
    let (app, fid, token, _dir) = test_app().await;
    let skicka = |metod: &str, uri: String, body: Option<serde_json::Value>| {
        let mut b = Request::builder()
            .method(metod)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header("x-actor-id", "1");
        let kropp = match body {
            Some(v) => {
                b = b.header(header::CONTENT_TYPE, "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        b.body(kropp).unwrap()
    };

    // En balanserad verifikation och en bankimport med saldo som skiljer sig från bokfört
    let ver = serde_json::json!({
        "datum": "2025-05-02", "text": "Insättning", "motpart": "Ägaren",
        "rader": [{ "konto": 1930, "ore": 50000 }, { "konto": 2018, "ore": -50000 }]
    });
    let r = app.clone().oneshot(skicka("POST", format!("/api/v1/companies/{fid}/vouchers"), Some(ver))).await.unwrap();
    assert_eq!(r.status(), StatusCode::CREATED);
    let imp = serde_json::json!({
        "format": "csv", "filnamn": "k.csv", "konto": 1930, "delimiter": ";",
        "datum_col": 0, "text_col": 1, "belopp_col": 2, "saldo_col": 3,
        "innehall": "Datum;Text;Belopp;Saldo\n2025-05-02;Insättning;500,00;800,00\n"
    });
    let r = app.clone().oneshot(skicka("POST", format!("/api/v1/companies/{fid}/bank/import"), Some(imp))).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);

    let r = app
        .oneshot(skicka("GET", format!("/api/v1/companies/{fid}/checks?dag=2025-05-31"), None))
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let k: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(k["ok"], true, "{k}");
    assert!(k["obalanserade"].as_array().unwrap().is_empty());
    assert!(k["nummerfel"].as_array().unwrap().is_empty());
    let bank = k["bank"].as_array().unwrap().iter().find(|b| b["konto"] == 1930).unwrap();
    assert_eq!(bank["bokfort_ore"], 50000);
    assert_eq!(bank["bank_ore"], 80000);
    assert_eq!(bank["skillnad"], 30000);
}

#[tokio::test]
async fn bankfil_granskas_och_valda_rader_importeras_via_api() {
    let (app, fid, token, _dir) = test_app().await;
    let anropa = |metod: &'static str, vag: &'static str, data: serde_json::Value| {
        let (app, token) = (app.clone(), token.clone());
        async move {
            let svar = app
                .oneshot(
                    Request::builder()
                        .method(metod)
                        .uri(format!("/api/v1/companies/{fid}/bank/{vag}"))
                        .header(header::AUTHORIZATION, format!("Bearer {token}"))
                        .header("x-actor-id", "1")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(data.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = svar.status();
            let data = axum::body::to_bytes(svar.into_body(), 1024 * 1024).await.unwrap();
            (status, serde_json::from_slice::<serde_json::Value>(&data).unwrap())
        }
    };
    let innehall = "Konto;;;\nDatum;Text;Belopp;Saldo\n2025-04-10;Avgift;-50,00;950,00\n2025-04-12;Kund;1250,00;2200,00\n";
    let (status, g) = anropa("POST", "import/preview", serde_json::json!({ "format": "csv", "innehall": innehall })).await;
    assert_eq!(status, StatusCode::OK, "{g}");
    assert_eq!(g["fil"]["kolumner"], serde_json::json!({ "datum": 0, "text": 1, "belopp": 2, "saldo": 3 }));
    assert_eq!((&g["rader"][1]["rad"], &g["rader"][1]["ore"]), (&serde_json::json!(4), &serde_json::json!(125_000)));
    assert_eq!(anropa("GET", "imports", serde_json::Value::Null).await.1, serde_json::json!([]), "inget sparas");

    let import = serde_json::json!({
        "format": "csv", "innehall": innehall, "rubrikrad": 2, "saldo_col": 3, "valda": [4], "spara_kolumner": true
    });
    let (status, svar) = anropa("POST", "import", import).await;
    assert_eq!((status, &svar["nya"]), (StatusCode::OK, &serde_json::json!(1)), "{svar}");
    let (_, g) = anropa("POST", "import/preview", serde_json::json!({ "format": "csv", "innehall": innehall })).await;
    assert_eq!(g["fil"]["kalla"], "sparade");
    assert_eq!((&g["rader"][0]["finns"], &g["rader"][1]["finns"]), (&serde_json::json!(false), &serde_json::json!(true)));
    let (_, importer) = anropa("GET", "imports", serde_json::Value::Null).await;
    assert_eq!((&importer[0]["antal_nya"], &importer[0]["kan_angras"]), (&serde_json::json!(1), &serde_json::json!(true)));

    let fel = serde_json::json!({ "format": "csv", "innehall": innehall, "delimiter": "ab" });
    assert_eq!(anropa("POST", "import/preview", fel).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn en_sparad_pdf_visas_som_originalet() {
    let db = Db::connect_memory().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();
    let uid = foretag::skapa_anvandare(&db, "bengt", "Bengt", "", "hemligt123").await.unwrap();
    let nytt = NyttForetag {
        namn: "Flyttade AB".into(),
        orgnr: "559000-0001".into(),
        form: Bolagsform::Enskild,
        metod: Metod::Kontant,
        momsregistrerad: true,
        momsperiod: Some("ar".into()),
        ar_borjar: Some(1),
    };
    let f = foretag::skapa_foretag(&db, uid, nytt).await.unwrap();
    let ctx = ForetagCtx::new(f.id, Actor::new(uid, "bengt", "test"));
    let kund = faktura::skapa_kund(&db, &ctx, "Köparen AB", "Köpgatan 2", "Köpstad", "").await.unwrap();
    let rad = NyFakturaRad {
        beskrivning: "Arbete".into(),
        antal_tusendelar: 1000,
        enhet: "tim".into(),
        apris_ore: 100_000,
        momssats: 25,
        extern_artikel_ref: String::new(),
    };
    let utkast = faktura::skapa_utkast(&db, &ctx, kund.id, 30, std::slice::from_ref(&rad)).await.unwrap();
    let datum = chrono::NaiveDate::from_ymd_opt(2025, 3, 1).unwrap();
    let offert = dokument::skapa_och_numrera(&db, &ctx, "offert", kund.id, datum, 30, &[rad]).await.unwrap();

    let original = b"%PDF-1.4 originalet";
    let sparad = store.write_atomic("bokforing/faktura/1.pdf", original).unwrap();
    let mut tx = db.begin_handelse(&ctx, "prov").await.unwrap();
    sqlx::query("UPDATE faktura SET pdf = ?, pdf_sha256 = ? WHERE id = ?")
        .bind(&sparad.rel_path)
        .bind(&sparad.sha256)
        .bind(utkast.id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE dokument SET pdf = ? WHERE id = ?").bind(&sparad.rel_path).bind(offert.id).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();

    let token = "gb_test_service_token".to_string();
    let app = build_router(Arc::new(AppState {
        db,
        store: store.clone(),
        moduler: ModulRegistry::new(),
        events: EventBus::new(),
        service_token_hash: hash_token(&token),
        local_mode: true,
        servernamn: Vec::new(),
        sessioner: Default::default(),
        avslut: Default::default(),
        aterstallning: Default::default(),
        plugins: Default::default(),
    }));
    let hamta = |adress: String| {
        let req = Request::builder()
            .uri(format!("/api/v1/companies/{}/{adress}", f.id))
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let app = app.clone();
        async move {
            let r = app.oneshot(req).await.unwrap();
            (r.status(), axum::body::to_bytes(r.into_body(), 1024 * 1024).await.unwrap())
        }
    };
    let fakturan = format!("invoices/{}/pdf", utkast.id);
    for adress in [fakturan.clone(), format!("documents/{}/pdf", offert.id)] {
        let (st, bytes) = hamta(adress).await;
        assert_eq!((st, &bytes[..]), (StatusCode::OK, &original[..]));
    }
    // En ändrad fil visas inte som om den vore originalet
    store.write_atomic("bokforing/faktura/1.pdf", b"%PDF-1.4 manipulerad").unwrap();
    assert_eq!(hamta(fakturan).await.0, StatusCode::CONFLICT);
}

#[tokio::test]
async fn avskrivningen_kan_provkoras_bokforas_och_angras() {
    let (app, fid, token, _dir) = test_app().await;
    let anropa = |metod: &'static str, adress: String, kropp: serde_json::Value| {
        let (app, token) = (app.clone(), token.clone());
        async move {
            let anrop = Request::builder()
                .method(metod)
                .uri(format!("/api/v1/companies/{fid}/{adress}"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header("X-Actor-Id", "1")
                .body(if kropp.is_null() { Body::empty() } else { Body::from(kropp.to_string()) })
                .unwrap();
            let svar = app.oneshot(anrop).await.unwrap();
            let status = svar.status();
            let data = axum::body::to_bytes(svar.into_body(), 1024 * 1024).await.unwrap();
            assert!(status.is_success(), "{adress}: {}", String::from_utf8_lossy(&data));
            serde_json::from_slice::<serde_json::Value>(&data).unwrap()
        }
    };
    let kor = |adress: &'static str, kommando: &'static str, uppgifter: serde_json::Value| {
        anropa("POST", adress.into(), serde_json::json!({ "command": kommando, "payload": uppgifter }))
    };
    kor("commands", "bokfor_verifikation", serde_json::json!({
        "datum": "2025-01-02", "text": "Maskin", "motpart": "Maskinhandlaren", "kalla": "manuell",
        "rader": [{ "konto": 1220, "ore": 10_000_000 }, { "konto": 1930, "ore": -10_000_000 }]
    }))
    .await;
    kor("commands", "skapa_inventarie", serde_json::json!({
        "namn": "Maskin", "konto": 1220, "anskaffad": "2025-01-02", "anskaffning_ore": 10_000_000
    }))
    .await;
    let lage = || anropa("GET", "depreciation".into(), serde_json::Value::Null);
    let ar_id = anropa("GET", "fiscal-years".into(), serde_json::Value::Null).await[0]["id"].clone();
    let uppgifter = || serde_json::json!({ "ar_id": ar_id, "metod": "huvud" });

    assert!(lage().await["verifikation_id"].is_null());
    let prov = kor("commands?dry_run=true", "bokfor_avskrivning_ef", uppgifter()).await;
    assert_eq!((&prov["result"]["datum"], &prov["result"]["omslutning"]), (&serde_json::json!("2025-12-31"), &serde_json::json!(3_000_000)));
    assert!(lage().await["verifikation_id"].is_null(), "provkörningen sparade");

    let ver = kor("commands", "bokfor_avskrivning_ef", uppgifter()).await;
    assert_eq!(lage().await["verifikation_id"], ver["result"]["verifikation"]["id"]);
    kor("commands?dry_run=true", "angra_avskrivning", serde_json::json!({ "ar_id": ar_id })).await;
    assert!(!lage().await["verifikation_id"].is_null(), "provkörningen ångrade");
    kor("commands", "angra_avskrivning", serde_json::json!({ "ar_id": ar_id })).await;
    assert!(lage().await["verifikation_id"].is_null());
}

#[tokio::test]
async fn grundboksrapport_json_och_pdf_i_registreringsordning() {
    let (app, fid, token, _dir) = test_app().await;
    for (datum, text, belopp) in [("2025-05-10", "Första", 10_000), ("2025-05-02", "Andra", 25_000)] {
        let ver = serde_json::json!({
            "datum": datum, "text": text, "motpart": "Motpart AB",
            "rader": [{ "konto": 1930, "ore": belopp }, { "konto": 3001, "ore": -belopp }]
        });
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/v1/companies/{fid}/vouchers"))
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header("x-actor-id", "1")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(ver.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::CREATED);
    }

    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/reports/journal"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let gb: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!((&gb["antal"], &gb["summa_debet"], &gb["summa_kredit"]), (&serde_json::json!(2), &serde_json::json!(35_000), &serde_json::json!(35_000)));
    // Registreringsordning: A1 före A2 även om A2 har ett tidigare affärshändelsedatum
    assert_eq!(gb["poster"][0]["text"], "Första");
    assert_eq!(gb["poster"][1]["text"], "Andra");

    let pdf_r = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/companies/{fid}/reports/journal/pdf"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pdf_r.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(pdf_r.into_body(), 1024 * 1024).await.unwrap();
    assert!(bytes.starts_with(b"%PDF-1.4"));
}
