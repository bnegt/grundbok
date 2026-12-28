//! Företagspaketet får aldrig bli ofullständigt utan att det syns.

use std::io::{Cursor, Read};
use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::Router;
use grundbok_core::auth::hash_token;
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::modul::ModulRegistry;
use grundbok_core::{bank, underlag, Actor, Bolagsform, Db, FileStore, ForetagCtx, Metod};
use grundbok_server::events::EventBus;
use grundbok_server::{build_router, AppState};
use serde_json::{json, Value};
use tower::ServiceExt;

const TOKEN: &str = "tjanst-token-for-test";

struct Prov {
    app: Router,
    db: Db,
    store: FileStore,
    ctx: ForetagCtx,
    _dir: tempfile::TempDir,
}

impl Prov {
    async fn ny() -> Self {
        let db = Db::connect_memory().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path()).unwrap();
        let uid = foretag::skapa_anvandare(&db, "anna", "Anna", "anna@example.com", "hemligt123").await.unwrap();
        let nytt = NyttForetag {
            namn: "Påhittat AB".into(),
            orgnr: "559123-4567".into(),
            form: Bolagsform::Ab,
            metod: Metod::Faktura,
            momsregistrerad: true,
            momsperiod: Some("ar".into()),
            ar_borjar: Some(1),
        };
        let f = foretag::skapa_foretag(&db, uid, nytt).await.unwrap();
        let app = build_router(Arc::new(AppState {
            db: db.clone(),
            store: store.clone(),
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
        Self { app, db, store, ctx: ForetagCtx::new(f.id, Actor::new(uid, "anna", "test")), _dir: dir }
    }

    async fn kvitto(&self, namn: &str) -> underlag::Underlag {
        underlag::spara(&self.db, &self.store, &self.ctx, namn, "text/plain", namn.as_bytes()).await.unwrap()
    }

    async fn hamta(&self, slut: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
        let req = Request::builder()
            .uri(format!("/api/v1/companies/{}/{slut}", self.ctx.id()))
            .header(header::HOST, "127.0.0.1:8100")
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .body(Body::empty())
            .unwrap();
        let svar = self.app.clone().oneshot(req).await.unwrap();
        let (status, huvuden) = (svar.status(), svar.headers().clone());
        (status, huvuden, to_bytes(svar.into_body(), 1 << 24).await.unwrap().to_vec())
    }

    async fn kontroll(&self) -> Value {
        let (status, _, kropp) = self.hamta("files/check").await;
        assert_eq!(status, StatusCode::OK);
        serde_json::from_slice(&kropp).unwrap()
    }
}

fn packa_upp(zip: &[u8]) -> (Vec<String>, Value) {
    let mut zip = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    let namn: Vec<String> = zip.file_names().map(str::to_string).collect();
    let mut manifest = String::new();
    zip.by_name("manifest.json").unwrap().read_to_string(&mut manifest).unwrap();
    (namn, serde_json::from_str(&manifest).unwrap())
}

#[tokio::test]
async fn hela_paketet_har_alla_filer() {
    let p = Prov::ny().await;
    let (a, b) = (p.kvitto("a.txt").await, p.kvitto("b.txt").await);
    // Samma bankfil två gånger: två importer men en fil
    for _ in 0..2 {
        bank::spara_bankimport(&p.db, &p.store, &p.ctx, "bank.csv", 1930, b"Datum;Belopp", &[], false).await.unwrap();
    }
    // Migrerade filer kan heta likadant i olika mappar
    let mut tx = p.db.begin_handelse(&p.ctx, "test").await.unwrap();
    for mapp in ["2024", "2025"] {
        let sparad = p.store.write_atomic(&format!("{mapp}/kvitto.txt"), mapp.as_bytes()).unwrap();
        sqlx::query("INSERT INTO fil (foretag_id, fil, namn, mime, storlek, sha256, skapad_av_id) VALUES (?, ?, 'kvitto.txt', 'text/plain', 4, ?, ?)")
            .bind(p.ctx.id())
            .bind(&sparad.rel_path)
            .bind(&sparad.sha256)
            .bind(p.ctx.actor.user_id)
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();

    assert_eq!(p.kontroll().await, json!({ "antal": 6, "trasiga": [] }));
    let (status, huvuden, zip) = p.hamta("package").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(huvuden["X-Grundbok-Trasiga-Filer"], "0");
    let (namn, manifest) = packa_upp(&zip);
    for fil in [&a.fil, &b.fil, "2024/kvitto.txt", "2025/kvitto.txt"] {
        assert!(namn.contains(&format!("filer/{fil}")), "{fil} saknas i {namn:?}");
    }
    assert_eq!(namn.iter().filter(|n| n.ends_with("bank.csv")).count(), 1);
    assert_eq!(manifest["trasiga_filer"], json!([]));
    for post in manifest["filer"].as_array().unwrap() {
        assert!(namn.iter().any(|n| post["fil"] == **n), "{post} finns inte i paketet");
    }
}

#[tokio::test]
async fn borttagen_och_andrad_fil_stoppar_paketet() {
    let p = Prov::ny().await;
    let (hel, borta, andrad) = (p.kvitto("hel.txt").await, p.kvitto("borta.txt").await, p.kvitto("andrad.txt").await);
    std::fs::remove_file(p.store.root().join(&borta.fil)).unwrap();
    std::fs::write(p.store.root().join(&andrad.fil), "något annat").unwrap();

    let trasiga = json!([
        { "slag": "underlag", "id": borta.id, "namn": "borta.txt", "fil": borta.fil, "orsak": "saknas" },
        { "slag": "underlag", "id": andrad.id, "namn": "andrad.txt", "fil": andrad.fil, "orsak": "skadad" },
    ]);
    assert_eq!(p.kontroll().await, json!({ "antal": 3, "trasiga": trasiga }));

    let (status, _, kropp) = p.hamta("package").await;
    assert_eq!(status, StatusCode::CONFLICT);
    let svar: Value = serde_json::from_slice(&kropp).unwrap();
    let fel = svar["fel"].as_str().unwrap();
    assert!(fel.contains("borta.txt") && fel.contains("andrad.txt") && !fel.contains("hel.txt"), "{fel}");

    let (status, huvuden, zip) = p.hamta("package?tillat_trasiga=true").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(huvuden["X-Grundbok-Trasiga-Filer"], "2");
    let (namn, manifest) = packa_upp(&zip);
    assert_eq!(manifest["trasiga_filer"], trasiga);
    assert!(namn.contains(&format!("filer/{}", hel.fil)));
    assert!(!namn.iter().any(|n| n.ends_with("borta.txt") || n.ends_with("andrad.txt")), "{namn:?}");
}

#[tokio::test]
async fn utfardad_faktura_pdf_och_bankfil_sha256_i_paketet() {
    let p = Prov::ny().await;
    // 1. Utfärdad faktura i Grundbok (utan sparad disk-PDF) kommer med som PDF i paketet
    let kund = grundbok_core::faktura::skapa_kund(&p.db, &p.ctx, "Kund AB", "Gatan 1", "Staden", "").await.unwrap();
    let rad = grundbok_core::faktura::NyFakturaRad {
        beskrivning: "Konsult".into(),
        antal_tusendelar: 1000,
        enhet: "st".into(),
        apris_ore: 100_000,
        momssats: 25,
        extern_artikel_ref: String::new(),
    };
    let utkast = grundbok_core::faktura::skapa_utkast(&p.db, &p.ctx, kund.id, 30, &[rad]).await.unwrap();
    let datum = chrono::NaiveDate::from_ymd_opt(2025, 4, 1).unwrap();
    let faktura = grundbok_core::faktura::utfarda(&p.db, &p.ctx, utkast.id, datum).await.unwrap();
    let nr = faktura.nummer.unwrap();

    // 2. Bankfil sparas med SHA-256 och ingår i filkontrollen
    let (imp_id, ..) =
        bank::spara_bankimport(&p.db, &p.store, &p.ctx, "bank.csv", 1930, b"Datum;Belopp\n", &[], false)
            .await
            .unwrap();
    let (bank_fil,): (String,) = sqlx::query_as("SELECT fil FROM bankimport WHERE id = ?")
        .bind(imp_id)
        .fetch_one(p.db.pool())
        .await
        .unwrap();

    let (status, _, zip) = p.hamta("package").await;
    assert_eq!(status, StatusCode::OK);
    let (namn, manifest) = packa_upp(&zip);
    let faktura_fil = format!("fakturor/faktura_{nr}.pdf");
    assert!(namn.contains(&faktura_fil), "{faktura_fil} saknas i {namn:?}");
    assert!(manifest["filer"].as_array().unwrap().iter().any(|f| f["fil"] == faktura_fil));

    // Ändras bankfilen på disk upptäcks det nu via SHA-256
    std::fs::write(p.store.root().join(&bank_fil), "manipulerad").unwrap();
    let k = p.kontroll().await;
    assert_eq!(k["trasiga"][0]["slag"], "bankimport");
    assert_eq!(k["trasiga"][0]["orsak"], "skadad");
}

#[tokio::test]
async fn fakturamallens_bilder_foljer_med() {
    let p = Prov::ny().await;
    let mut png = Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(40, 20).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let bild = grundbok_core::mall::spara_bild(&p.store, &p.ctx, "logotyp", png.get_ref()).unwrap();
    let mut tx = p.db.begin_handelse(&p.ctx, "test").await.unwrap();
    sqlx::query("INSERT INTO mall (foretag_id, logotyp, offert_logotyp) VALUES (?1, ?2, ?2)")
        .bind(p.ctx.id())
        .bind(&bild)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let (status, _, zip) = p.hamta("package").await;
    assert_eq!(status, StatusCode::OK);
    let (namn, manifest) = packa_upp(&zip);
    assert_eq!(namn.iter().filter(|n| **n == format!("filer/{bild}")).count(), 1, "{namn:?}");
    assert_eq!(manifest["filer"].as_array().unwrap().iter().filter(|f| f["slag"] == "mallbild").count(), 2);

    std::fs::remove_file(p.store.root().join(&bild)).unwrap();
    assert_eq!(p.kontroll().await["trasiga"][0]["namn"], "Logotyp");
}
