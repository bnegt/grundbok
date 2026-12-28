use chrono::NaiveDate;
use grundbok_core::ab;
use grundbok_core::foretag::{self, NyttForetag, Rakenskapsar};
use grundbok_core::ink2;
use grundbok_core::ink4;
use grundbok_core::k2_ab;
use grundbok_core::pdf;
use grundbok_core::tjanst::{self, NyRad, NyVerifikation};
use grundbok_core::{Actor, Bolagsform, Db, ForetagCtx, Metod, Ore};

async fn setup(form: Bolagsform) -> (Db, ForetagCtx) {
    let db = Db::connect_memory().await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "karin", "Karin", "k@example.se", "hemligt123")
        .await
        .unwrap();
    let f = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "Bolag Test".into(),
            orgnr: "559222-3344".into(),
            form,
            metod: Metod::Faktura,
            momsregistrerad: true,
            momsperiod: Some("ar".into()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    (db, ForetagCtx::new(f.id, Actor::new(uid, "karin", "test")))
}

#[tokio::test]
async fn ab_bolagsskatt_pfond_utdelning_agarskuld_och_ink2() {
    let (db, ctx) = setup(Bolagsform::Ab).await;

    // Intäkt 100 000 kr + ej avdragsgill kostnad 10 000 kr -> resultat före skatt = 90 000 kr, skattemässigt = 100 000 kr
    let v = tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2025, 5, 1).unwrap(),
            text: "Försäljning & representation".into(),
            motpart: "Kund AB".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 1930, ore: Ore(9_000_000) },
                NyRad { konto: 6072, ore: Ore(1_000_000) },
                NyRad { konto: 3001, ore: Ore(-10_000_000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();

    let ar: Rakenskapsar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?")
        .bind(v.verifikation.ar_id)
        .fetch_one(db.pool())
        .await
        .unwrap();

    // INK2: skattemässigt resultat = 100 000 kr -> bolagsskatt 20,6 % = 20 600 kr
    let ink = ink2::berakna(&db, &ar).await.unwrap();
    assert_eq!(ink.bokfort_resultat_fore_skatt_kr, 90_000);
    assert_eq!(ink.ej_avdragsgilla_kr, 10_000);
    assert_eq!(ink.skattemassigt_resultat_kr, 100_000);
    assert_eq!(ink.beraknad_bolagsskatt_kr, 20_600);

    // Bokför periodiseringsfond & bolagsskatt
    ab::bokfor_periodiseringsfond(&db, &ctx, &ar, Ore(2_000_000))
        .await
        .unwrap();
    ab::bokfor_bolagsskatt(&db, &ctx, &ar, Some(Ore(1_648_000)))
        .await
        .unwrap();

    // Vinstdisposition med utdelning 10 000 kr av resultatet 90 000 - 20 000 - 16 480 = 53 520 kr
    let disp = ab::bokfor_vinstdisposition(
        &db,
        &ctx,
        NaiveDate::from_ymd_opt(2026, 4, 15).unwrap(),
        None,
        Ore(1_000_000),
        "",
        "",
    )
    .await
    .unwrap();
    assert!(disp.rader.iter().any(|r| r.konto_id == 2898 && r.ore == -1_000_000));
    assert!(disp.rader.iter().any(|r| r.konto_id == 2091 && r.ore == -4_352_000));

    // Ägarskuld 2893: utlägg 1 500 kr och delåterbetalning 500 kr -> saldo 1 000 kr
    ab::bokfor_agarskuld(
        &db,
        &ctx,
        NaiveDate::from_ymd_opt(2025, 6, 1).unwrap(),
        Some(ctx.actor.user_id),
        "Karin",
        "utlagg",
        5410,
        Ore(150_000),
        "Utlägg verktyg",
    )
    .await
    .unwrap();
    ab::bokfor_agarskuld(
        &db,
        &ctx,
        NaiveDate::from_ymd_opt(2025, 6, 10).unwrap(),
        Some(ctx.actor.user_id),
        "Karin",
        "aterbetalning",
        1930,
        Ore(50_000),
        "Återbetalning utlägg",
    )
    .await
    .unwrap();
    let saldon = ab::agarskuld_saldon(&db, ctx.id()).await.unwrap();
    assert_eq!(saldon, vec![("Karin".to_string(), Ore(100_000))]);

    // Betald F-skatt (2518) 20 000 kr mot beräknad skatt (2512) 16 480 kr -> skattefordran (1640) 3 520 kr
    tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2025, 7, 1).unwrap(),
            text: "Preliminär F-skatt".into(),
            motpart: "Skatteverket".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 2518, ore: Ore(2_000_000) },
                NyRad { konto: 1630, ore: Ore(-2_000_000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
    let avrak = ab::avrakna_fskatt(&db, &ctx, &ar).await.unwrap();
    assert!(avrak.rader.iter().any(|r| r.konto_id == 1640 && r.ore == 352_000));

    // K2-årsredovisning (JSON + 4-sidig PDF)
    let k2 = k2_ab::berakna(&db, &ar).await.unwrap();
    assert_eq!(k2.flerarsoversikt.len(), 1);
    assert_eq!(k2.flerarsoversikt[0].nettoomsattning_kr, 100_000);
    let pdf_bytes = pdf::k2_arsredovisning_pdf(&k2).unwrap();
    assert!(pdf_bytes.starts_with(b"%PDF-1.4"));
    assert!(String::from_utf8_lossy(&pdf_bytes).contains("/Count 4"));
}

#[tokio::test]
async fn kommanditbolag_delagare_och_ink4() {
    let (db, ctx) = setup(Bolagsform::Kb).await;

    let d1 = foretag::lagg_till_kb_delagare(
        &db,
        &ctx,
        1,
        "Komplementär AB",
        "foretag",
        "komplementar",
        Ore::ZERO,
        "556000-0001",
        1,
        2,
    )
    .await
    .unwrap();
    assert_eq!(d1.roll, "komplementar");

    let d2 = foretag::lagg_till_kb_delagare(
        &db,
        &ctx,
        2,
        "Investerare",
        "person",
        "kommanditdelagare",
        Ore(5_000_000),
        "",
        1,
        2,
    )
    .await
    .unwrap();
    assert_eq!(d2.roll, "kommanditdelagare");
    assert_eq!(d2.insats_ore, 5_000_000);

    let v = tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2025, 5, 1).unwrap(),
            text: "Intäkt".into(),
            motpart: "Kund".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 1930, ore: Ore(10_000_000) },
                NyRad { konto: 3001, ore: Ore(-10_000_000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
    let ar: Rakenskapsar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?")
        .bind(v.verifikation.ar_id)
        .fetch_one(db.pool())
        .await
        .unwrap();

    let ink = ink4::berakna(&db, &ar).await.unwrap();
    assert_eq!(ink.delagare.len(), 2);
    assert_eq!(ink.delagare[1].roll, "kommanditdelagare");
    assert_eq!(ink.delagare[1].insats_ore, Ore(5_000_000));
}

#[tokio::test]
async fn misslyckad_agarskuld_rullar_tillbaka_verifikation() {
    let (db, ctx) = setup(Bolagsform::Ab).await;

    // Ogiltigt person_id (FK-brott i INSERT INTO agarskuld) ska rulla tillbaka verifikationen
    let res = ab::bokfor_agarskuld(
        &db,
        &ctx,
        NaiveDate::from_ymd_opt(2025, 6, 1).unwrap(),
        Some(999_999),
        "Karin",
        "utlagg",
        5410,
        Ore(150_000),
        "Utlägg verktyg",
    )
    .await;
    assert!(res.is_err(), "ogiltigt person_id ska misslyckas");

    let (antal_ver,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM verifikation")
        .fetch_one(db.pool())
        .await
        .unwrap();
    let (antal_agarskuld,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM agarskuld")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(antal_ver, 0, "ingen verifikation får lämnas kvar vid misslyckad agarskuld");
    assert_eq!(antal_agarskuld, 0);
}

#[tokio::test]
async fn ratta_agarskuld_vander_och_uppdaterar_saldo_per_person() {
    let (db, ctx) = setup(Bolagsform::Ab).await;
    let datum = NaiveDate::from_ymd_opt(2025, 6, 1).unwrap();

    // 1. Utlägg 100 kr för Anna -> rättas utan ersättning -> saldo ska bli 0
    let (ver1, _) = ab::bokfor_agarskuld(
        &db,
        &ctx,
        datum,
        Some(ctx.actor.user_id),
        "Anna",
        "utlagg",
        5410,
        Ore(10_000),
        "Utlägg 100 kr",
    )
    .await
    .unwrap();
    assert_eq!(
        ab::agarskuld_saldon(&db, ctx.id()).await.unwrap(),
        vec![("Anna".to_string(), Ore(10_000))]
    );

    tjanst::ratta(&db, &ctx, ver1.verifikation.id, Some(datum), None, None)
        .await
        .unwrap();
    assert!(
        ab::agarskuld_saldon(&db, ctx.id()).await.unwrap().is_empty(),
        "rättad ägarskuld utan ersättning måste nollställa saldot per person"
    );

    // 2. Utlägg 100 kr för Anna -> rättas med ersättande verifikation på 150 kr -> saldo ska bli 150 kr
    let (ver2, _) = ab::bokfor_agarskuld(
        &db,
        &ctx,
        datum,
        Some(ctx.actor.user_id),
        "Anna",
        "utlagg",
        5410,
        Ore(10_000),
        "Utlägg fel belopp",
    )
    .await
    .unwrap();
    tjanst::ratta(
        &db,
        &ctx,
        ver2.verifikation.id,
        Some(datum),
        Some(vec![
            NyRad { konto: 2893, ore: Ore(-15_000) },
            NyRad { konto: 5410, ore: Ore(15_000) },
        ]),
        Some("Utlägg rätt belopp".to_string()),
    )
    .await
    .unwrap();
    assert_eq!(
        ab::agarskuld_saldon(&db, ctx.id()).await.unwrap(),
        vec![("Anna".to_string(), Ore(15_000))]
    );
}
