//! Hela vägen genom API:t: välj leverantör, läs av och tappa anslutningen mitt i. Allt mot en låtsasserver.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::routing::post;
use grundbok_core::auth::hash_token;
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::modul::ModulRegistry;
use grundbok_core::{underlag, Actor, Bolagsform, Db, FileStore, ForetagCtx, Metod};
use grundbok_server::events::EventBus;
use grundbok_server::{build_router, AppState};
use serde_json::{json, Value};
use tower::ServiceExt;

fn png(sida: u32) -> Vec<u8> {
    // Minsta möjliga giltiga bild räcker; storleken gör filerna olika.
    let mut ut = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(sida, sida).write_to(&mut ut, image::ImageFormat::Png).unwrap();
    ut.into_inner()
}

#[tokio::test]
async fn las_av_underlag_via_api() {
    let antal = Arc::new(AtomicUsize::new(0));
    let raknare = antal.clone();
    let ollama = axum::Router::new().route(
        "/api/chat",
        post(move || {
            raknare.fetch_add(1, Ordering::SeqCst);
            async {
                tokio::time::sleep(Duration::from_millis(300)).await;
                let kvitto = json!({ "leverantor": "Järnia", "typ": "kvitto", "datum": "2026-03-10", "total": 125.0, "moms_total": 25.0 });
                axum::Json(json!({ "message": { "content": kvitto.to_string() }, "done_reason": "stop" }))
            }
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    // Utan http://, som i Ollamas egen dokumentation
    std::env::set_var("OLLAMA_HOST", l.local_addr().unwrap().to_string());
    tokio::spawn(async move { axum::serve(l, ollama).await.unwrap() });

    let db = Db::connect_memory().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();
    let uid = foretag::skapa_anvandare(&db, "karin", "Karin", "k@example.se", "hemligt123").await.unwrap();
    let f = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "API Test".into(),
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
    let ctx = ForetagCtx::new(f.id, Actor::new(uid, "karin", "test"));
    let a = underlag::spara(&db, &store, &ctx, "a.png", "image/png", &png(20)).await.unwrap().id;
    let b = underlag::spara(&db, &store, &ctx, "b.png", "image/png", &png(30)).await.unwrap().id;
    let app = build_router(Arc::new(AppState {
        db: db.clone(),
        store,
        moduler: ModulRegistry::new(),
        events: EventBus::new(),
        service_token_hash: hash_token("token"),
        local_mode: true,
        servernamn: Vec::new(),
        sessioner: Default::default(),
        avslut: Default::default(),
        aterstallning: Default::default(),
        plugins: Default::default(),
    }));
    let kor = |kommando: Value, dry_run: bool| {
        app.clone().oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/companies/{}/commands?dry_run={dry_run}", f.id))
                .header(header::AUTHORIZATION, "Bearer token")
                .header("x-actor-id", uid.to_string())
                .header(header::CONTENT_TYPE, "application/json")
                .header("idempotency-key", kommando.to_string().replace(|c: char| !c.is_ascii(), ""))
                .body(Body::from(kommando.to_string()))
                .unwrap(),
        )
    };
    let las_av = |id: i64| json!({ "command": "las_av_underlag", "payload": { "underlag_id": id } });

    // Utan vald modell gissas ingen
    assert_eq!(kor(las_av(a), false).await.unwrap().status(), StatusCode::BAD_REQUEST);
    let val = json!({ "command": "valj_ai_leverantor", "payload": { "leverantor": "ollama", "modell": "test" } });
    assert_eq!(kor(val, false).await.unwrap().status(), StatusCode::CREATED);
    // Provkörning får aldrig kosta ett anrop
    assert_eq!(kor(las_av(a), true).await.unwrap().status(), StatusCode::BAD_REQUEST);
    assert_eq!(antal.load(Ordering::SeqCst), 0);

    let svar = kor(las_av(a), false).await.unwrap();
    assert_eq!(svar.status(), StatusCode::CREATED);
    let svar: Value =
        serde_json::from_slice(&axum::body::to_bytes(svar.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(svar["result"]["underlag"]["leverantor"], "Järnia");
    assert_eq!(svar["result"]["underlag"]["status"], "klar");

    // Klienten kopplar ner mitt i. Svaret sparas ändå, och samma nyckel ger det utan ett nytt anrop.
    let avbruten = tokio::time::timeout(Duration::from_millis(100), kor(las_av(b), false)).await;
    assert!(avbruten.is_err());
    tokio::time::sleep(Duration::from_millis(600)).await;
    let igen = kor(las_av(b), false).await.unwrap();
    assert_eq!(igen.status(), StatusCode::CREATED);
    let lista = underlag::lista(&db, f.id).await.unwrap();
    assert!(lista.iter().all(|u| u.leverantor == "Järnia"));
    assert_eq!(antal.load(Ordering::SeqCst), 2);
}
