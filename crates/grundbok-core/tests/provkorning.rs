mod common;

use common::andra;
use chrono::NaiveDate;
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::forslag;
use grundbok_core::tjanst::{self, NyRad, NyVerifikation};
use grundbok_core::{Actor, Bolagsform, Db, ForetagCtx, Metod, Ore};

async fn setup() -> (Db, ForetagCtx) {
    let db = Db::connect_memory().await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "anna", "Anna Test", "anna@example.se", "hemligt123").await.unwrap();
    let f = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "Testfirma".into(),
            orgnr: "559123-4567".into(),
            form: Bolagsform::Enskild,
            metod: Metod::Kontant,
            momsregistrerad: true,
            momsperiod: Some("ar".into()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    (db, ForetagCtx::new(f.id, Actor::new(uid, "anna", "test")))
}

fn kop(ar: i32, man: u32) -> NyVerifikation {
    NyVerifikation {
        datum: NaiveDate::from_ymd_opt(ar, man, 12).unwrap(),
        text: "Skruv".into(),
        motpart: "Byggbutiken".into(),
        hanvisning: "".into(),
        kalla: "manuell".into(),
        rader: vec![NyRad { konto: 5410, ore: Ore(10_000) }, NyRad { konto: 1930, ore: Ore(-10_000) }],
        rattar_id: None,
        i_last_period: false,
    }
}

/// Allt som en bokföring kan ändra: år, verifikationer, rader, ändringslogg och nästa nummer.
async fn spar(db: &Db) -> (i64, i64, i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM rakenskapsar), (SELECT COUNT(*) FROM verifikation), (SELECT COUNT(*) FROM verifikationrad), \
                (SELECT COUNT(*) FROM andring), (SELECT COALESCE(SUM(nasta_vernr), 0) FROM rakenskapsar)",
    )
    .fetch_one(db.pool())
    .await
    .unwrap()
}

/// Provkörningen och bokföringen ska neka av samma skäl, och ett förslag ska inte kunna lämnas.
async fn nekas_lika(db: &Db, ctx: &ForetagCtx, v: &NyVerifikation, orsak: &str) {
    let prov = tjanst::provkor(db, ctx, v).await.unwrap_err().to_string();
    let forslag = forslag::foresla_ny_verifikation(db, ctx, v, "Test").await.unwrap_err().to_string();
    let skarpt = tjanst::bokfor(db, ctx, v).await.unwrap_err().to_string();
    assert!(prov.contains(orsak), "{prov}");
    assert_eq!((&prov, &forslag), (&skarpt, &skarpt));
}

#[tokio::test]
async fn provkorning_nekar_det_som_bokforingen_nekar() {
    let (db, ctx) = setup().await;
    tjanst::bokfor(&db, &ctx, &kop(2025, 3)).await.unwrap();

    andra(&db, sqlx::query("UPDATE rakenskapsar SET last_till = '2025-06-30'")).await.unwrap();
    nekas_lika(&db, &ctx, &kop(2025, 3), "är låst").await;
    tjanst::provkor(&db, &ctx, &kop(2025, 7)).await.unwrap();

    // 2023 följer inte direkt på något år som finns
    nekas_lika(&db, &ctx, &kop(2023, 3), "finns inte").await;

    andra(&db, sqlx::query("UPDATE rakenskapsar SET stangt = 1")).await.unwrap();
    nekas_lika(&db, &ctx, &kop(2025, 7), "är avslutat").await;
}

#[tokio::test]
async fn provkorning_lamnar_inget_spar_och_visar_det_som_bokfors() {
    let (db, ctx) = setup().await;
    let fore = spar(&db).await;
    let prov = tjanst::provkor(&db, &ctx, &kop(2026, 3)).await.unwrap();
    assert_eq!(spar(&db).await, fore);

    assert_eq!((prov.text.as_str(), prov.motpart.as_str(), prov.omslutning), ("Skruv", "Byggbutiken", Ore(10_000)));
    assert_eq!(prov.rader.iter().map(|r| (r.konto, r.ore)).collect::<Vec<_>>(), [(5410, Ore(10_000)), (1930, Ore(-10_000))]);
    assert!(!prov.rader[0].kontonamn.is_empty());

    // Numret som provkörningen använde är fortfarande ledigt
    assert_eq!(tjanst::bokfor(&db, &ctx, &kop(2026, 3)).await.unwrap().nr, "2026-A1");
}
