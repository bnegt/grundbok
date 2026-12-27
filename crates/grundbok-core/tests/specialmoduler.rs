use chrono::NaiveDate;
use grundbok_core::arsbokslut;
use grundbok_core::avlasning::{self, TolkningSvar};
use grundbok_core::dokument;
use grundbok_core::faktura::{self, FakturaRad, NyFakturaRad};
use grundbok_core::foretag::{self, NyttForetag, Rakenskapsar};
use grundbok_core::ink4;
use grundbok_core::inventarier;
use grundbok_core::oversikt;
use grundbok_core::pdf;
use grundbok_core::planenlig;
use grundbok_core::reskontra;
use grundbok_core::tjanst::{self, NyRad, NyVerifikation};
use grundbok_core::underlag;
use grundbok_core::webhooks;
use grundbok_core::{Actor, Bolagsform, Db, FileStore, ForetagCtx, Metod, Ore};

async fn setup(form: Bolagsform, metod: Metod) -> (Db, FileStore, tempfile::TempDir, ForetagCtx) {
    let db = Db::connect_memory().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();
    let uid = foretag::skapa_anvandare(&db, "eva", "Eva", "eva@example.se", "hemligt123")
        .await
        .unwrap();
    let f = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "Special Test".into(),
            orgnr: "559111-2233".into(),
            form,
            metod,
            momsregistrerad: true,
            momsperiod: Some("ar".into()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let ctx = ForetagCtx::new(f.id, Actor::new(uid, "eva", "test"));
    (db, store, dir, ctx)
}

#[tokio::test]
async fn inventarier_ef_och_forenklat_arsbokslut_k1() {
    let (db, _store, _dir, ctx) = setup(Bolagsform::Enskild, Metod::Kontant).await;

    // Köptips: 50 000 kr på 5410 ska ge varning (> 0,5 PBB)
    let tips = inventarier::koptips(
        Ore(6_250_000),
        Ore(1_250_000),
        5410,
        NaiveDate::from_ymd_opt(2025, 5, 1).unwrap(),
        true,
    );
    assert!(tips.is_some());

    // Bokför inköp av maskin 100 000 kr + försäljning 200 000 kr
    let v = tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2025, 3, 1).unwrap(),
            text: "Maskininköp".into(),
            motpart: "Maskin AB".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 1220, ore: Ore(10_000_000) },
                NyRad { konto: 2641, ore: Ore(2_500_000) },
                NyRad { konto: 1930, ore: Ore(-12_500_000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
    tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2025, 6, 1).unwrap(),
            text: "Försäljning".into(),
            motpart: "Kund AB".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 1930, ore: Ore(25_000_000) },
                NyRad { konto: 3001, ore: Ore(-20_000_000) },
                NyRad { konto: 2611, ore: Ore(-5_000_000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();

    inventarier::skapa_inventarie(
        &db,
        &ctx,
        "Fräsmaskin",
        1220,
        NaiveDate::from_ymd_opt(2025, 3, 1).unwrap(),
        Ore(10_000_000),
        Some(5),
        "",
    )
    .await
    .unwrap();

    let ar: Rakenskapsar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?")
        .bind(v.verifikation.ar_id)
        .fetch_one(db.pool())
        .await
        .unwrap();

    // EF-avskrivning: 30 % av 100 000 = 30 000 kr (beräknas av motorn)
    let avskr = inventarier::berakna(&db, &ar, 12).await.unwrap();
    let huvud = avskr.metoder.iter().find(|m| m.kod == "huvud").unwrap();
    assert_eq!(huvud.belopp, Ore(3_000_000));
    inventarier::bokfor_avskrivning(&db, &ctx, &ar, "huvud", 12)
        .await
        .unwrap();
    // Andra anropet samma år måste nekas med Konflikt
    let dubb = inventarier::bokfor_avskrivning(&db, &ctx, &ar, "huvud", 12).await;
    assert!(matches!(dubb, Err(grundbok_core::Fel::Konflikt(_))));

    // Företag utan inventarier nekas avskrivning
    let (db_tom, _s2, _d2, ctx_tom) = setup(Bolagsform::Enskild, Metod::Kontant).await;
    let v_tom = tjanst::bokfor(
        &db_tom,
        &ctx_tom,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2025, 2, 1).unwrap(),
            text: "Start".into(),
            motpart: "Kund".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 1930, ore: Ore(100_000) },
                NyRad { konto: 3001, ore: Ore(-100_000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
    let ar_tom: Rakenskapsar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?")
        .bind(v_tom.verifikation.ar_id)
        .fetch_one(db_tom.pool())
        .await
        .unwrap();
    assert!(inventarier::bokfor_avskrivning(&db_tom, &ctx_tom, &ar_tom, "huvud", 12).await.is_err());

    // Inventarie i förteckningen som inte stämmer med 12xx nekas
    inventarier::skapa_inventarie(
        &db_tom,
        &ctx_tom,
        "Omatchad maskin",
        1220,
        NaiveDate::from_ymd_opt(2025, 3, 1).unwrap(),
        Ore(10_000_000),
        Some(5),
        "",
    )
    .await
    .unwrap();
    assert!(inventarier::bokfor_avskrivning(&db_tom, &ctx_tom, &ar_tom, "huvud", 12).await.is_err());

    // Förenklat årsbokslut (K1/NE)
    let k1 = arsbokslut::berakna(&db, &ar).await.unwrap();
    assert!(k1.fel.is_empty());
    assert_eq!(k1.rutor["B4"], 70_000); // 100 000 - 30 000
    assert_eq!(k1.rutor["R1"], 200_000);
    assert_eq!(k1.rutor["R10"], 30_000);
    assert_eq!(k1.rutor["R11"], 170_000);

    // K1 PDF-generering
    let foretag = foretag::hamta_foretag(&db, ctx.id()).await.unwrap();
    let pdf_bytes = pdf::arsbokslut_pdf(&foretag, &k1).unwrap();
    assert!(pdf_bytes.starts_with(b"%PDF-1.4"));
}

#[tokio::test]
async fn hb_planenlig_overavskrivning_och_ink4() {
    let (db, _store, _dir, ctx) = setup(Bolagsform::Hb, Metod::Kontant).await;
    foretag::lagg_till_delagare(&db, &ctx, 1, "Alice", "person", "", 1, 2)
        .await
        .unwrap();
    foretag::lagg_till_delagare(&db, &ctx, 2, "Bob", "person", "", 1, 2)
        .await
        .unwrap();

    let v = tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2025, 2, 1).unwrap(),
            text: "Inköp maskin + ej avdragsgillt".into(),
            motpart: "Lev AB".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 1220, ore: Ore(10_000_000) },
                NyRad { konto: 6072, ore: Ore(100_000) },
                NyRad { konto: 1930, ore: Ore(-10_100_000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
    tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2025, 4, 1).unwrap(),
            text: "Intäkt".into(),
            motpart: "Kund AB".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 1930, ore: Ore(20_000_000) },
                NyRad { konto: 3001, ore: Ore(-20_000_000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();

    inventarier::skapa_inventarie(
        &db,
        &ctx,
        "Svarv",
        1220,
        NaiveDate::from_ymd_opt(2025, 2, 1).unwrap(),
        Ore(10_000_000),
        Some(5), // 20 % plan = 20 000 kr; skatt 30 % = 30 000 kr -> 10 000 kr överavskrivning!
        "",
    )
    .await
    .unwrap();

    let ar: Rakenskapsar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?")
        .bind(v.verifikation.ar_id)
        .fetch_one(db.pool())
        .await
        .unwrap();

    let plan = planenlig::berakna(&db, &ar).await.unwrap();
    assert_eq!(plan.plan_summa, Ore(2_000_000));
    assert_eq!(plan.overavskrivning_huvud, Ore(1_000_000));
    let ver = planenlig::bokfor_ar(&db, &ctx, &ar, true).await.unwrap();
    assert!(ver.rader.iter().any(|r| r.konto_id == 8850 && r.ore == 1_000_000));
    assert!(ver.rader.iter().any(|r| r.konto_id == 2150 && r.ore == -1_000_000));

    let ink = ink4::berakna(&db, &ar).await.unwrap();
    assert_eq!(ink.ej_avdragsgilla_kr, 1_000);
    assert_eq!(ink.delagare.len(), 2);
    assert_eq!(
        ink.delagare[0].skattemassigt_resultat_kr + ink.delagare[1].skattemassigt_resultat_kr,
        ink.skattemassigt_resultat_kr
    );
}

#[tokio::test]
async fn reskontra_oversikt_dokument_pdf_ai_och_webhooks() {
    let (db, store, _dir, ctx) = setup(Bolagsform::Enskild, Metod::Faktura).await;
    let kund = faktura::skapa_kund(&db, &ctx, "Kund AB", "Storgatan 1", "Göteborg", "556123-4567")
        .await
        .unwrap();

    // Offert -> Fakturautkast -> Utfärdad faktura (bokförs på 1510) -> PDF
    let offert = dokument::skapa_och_numrera(
        &db,
        &ctx,
        "offert",
        kund.id,
        NaiveDate::from_ymd_opt(2025, 5, 1).unwrap(),
        30,
        &[NyFakturaRad {
            beskrivning: "Konsultarbete".into(),
            antal_tusendelar: 1000,
            enhet: "tim".into(),
            apris_ore: 100_000,
            momssats: 25,
            extern_artikel_ref: "".into(),
        }],
    )
    .await
    .unwrap();
    assert_eq!(offert.nummer, Some(1));

    let utkast = dokument::till_faktura(&db, &ctx, offert.id, 30).await.unwrap();
    let utf = faktura::utfarda(&db, &ctx, utkast.id, NaiveDate::from_ymd_opt(2025, 5, 2).unwrap())
        .await
        .unwrap();

    let rader: Vec<FakturaRad> =
        sqlx::query_as("SELECT * FROM fakturarad WHERE faktura_id = ?")
            .bind(utf.id)
            .fetch_all(db.pool())
            .await
            .unwrap();
    let foretag = foretag::hamta_foretag(&db, ctx.id()).await.unwrap();
    let pdf_bytes = pdf::faktura_pdf(&foretag, &kund, &utf, &rader).unwrap();
    assert!(pdf_bytes.starts_with(b"%PDF-1.4"));

    // Reskontra per 2025-06-15 (förfallen 14 dagar -> hink 1) och avstämning mot 1510 = 0 öre skillnad!
    let dag = NaiveDate::from_ymd_opt(2025, 6, 15).unwrap();
    let resk = reskontra::reskontra(&db, ctx.id(), "kund", dag).await.unwrap();
    assert_eq!(resk.summa, Ore(125_000));
    assert_eq!(resk.hinkar[1], Ore(125_000));
    let avst = reskontra::avstamning(&db, ctx.id(), dag).await.unwrap();
    assert_eq!(avst[0].skillnad, Ore::ZERO);

    // Översikt
    let ar: Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE foretag_id = ? LIMIT 1")
            .bind(ctx.id())
            .fetch_one(db.pool())
            .await
            .unwrap();
    let kort = oversikt::kort(&db, &ar).await.unwrap();
    assert_eq!(kort.resultat, Ore(100_000));
    let man = oversikt::manadsoversikt(&db, &ar).await.unwrap();
    assert_eq!(man.manader[4].in_ore, Ore(125_000)); // maj = index 4

    // AI-tolkning: spara resultat uppdaterar orört underlag
    let u = underlag::spara(&db, &store, &ctx, "f.pdf", "application/pdf", b"%PDF-1.4 kvitto")
        .await
        .unwrap();
    let uppd = avlasning::spara_resultat(
        &db,
        &ctx,
        u.id,
        "lokal",
        "qwen3-vl",
        &TolkningSvar {
            leverantor: "Jula AB".into(),
            typ: "kvitto".into(),
            datum: "2025-05-10".into(),
            forfallodatum: "".into(),
            valuta: "SEK".into(),
            total: Some(125.0),
            moms_total: Some(25.0),
            beskrivning: "Skruv".into(),
            kategori: "Förbrukningsmaterial".into(),
        },
        &serde_json::json!({"ok": true}),
    )
    .await
    .unwrap();
    assert_eq!(uppd.status, "klar");
    assert_eq!(uppd.leverantor, "Jula AB");
    assert_eq!(uppd.total_ore, Some(12_500));

    // HMAC-SHA256 webhook-signering
    let sig = webhooks::hmac_sha256_hex(b"hemlig", b"{\"test\":1}");
    assert_eq!(sig.len(), 64);
    let wh = webhooks::skapa(&db, &ctx, "http://127.0.0.1:9999/hook", &["faktura.utfardad".into()], "hemlig")
        .await
        .unwrap();
    assert!(wh.aktiv);
}
