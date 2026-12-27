//! Ställer om klockan för hela processen. Därför ligger testet i en egen fil, skilt från de andra.

use chrono::NaiveDate;
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::tjanst::{self, NyRad, NyVerifikation};
use grundbok_core::{Actor, Bolagsform, Db, FileStore, ForetagCtx, Metod, Ore};

async fn setup(form: Bolagsform, metod: Metod) -> (Db, FileStore, tempfile::TempDir, ForetagCtx) {
    let db = Db::connect_memory().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();
    let uid = foretag::skapa_anvandare(&db, "anna", "Anna Test", "anna@example.se", "hemligt123")
        .await
        .unwrap();
    let f = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "Testfirma AB".to_string(),
            orgnr: "559123-4567".to_string(),
            form,
            metod,
            momsregistrerad: true,
            momsperiod: Some("ar".to_string()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let ctx = ForetagCtx::new(f.id, Actor::new(uid, "anna", "test"));
    (db, store, dir, ctx)
}

#[tokio::test]
async fn dagens_datum_foljer_svensk_tid_efter_midnatt() {
    let (db, _store, _dir, ctx) = setup(Bolagsform::Ab, Metod::Faktura).await;

    // 2026-12-27 23:30 UTC == 2026-12-28 00:30 CET i Stockholm
    let utc = NaiveDate::from_ymd_opt(2026, 12, 27)
        .unwrap()
        .and_hms_opt(23, 30, 0)
        .unwrap()
        .and_utc();
    grundbok_core::types::satt_test_tid(Some(utc));

    let res_idag = tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2026, 12, 28).unwrap(),
            text: "Kvitto efter midnatt svensk tid".into(),
            motpart: "Lev AB".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 5410, ore: Ore(10_000) },
                NyRad { konto: 1930, ore: Ore(-10_000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await;

    let res_imorgon = tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2026, 12, 29).unwrap(),
            text: "Framtida datum".into(),
            motpart: "Lev AB".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: vec![
                NyRad { konto: 5410, ore: Ore(10_000) },
                NyRad { konto: 1930, ore: Ore(-10_000) },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await;

    grundbok_core::types::satt_test_tid(None);

    assert!(res_idag.is_ok(), "2026-12-28 ska tillåtas kl 00:30 svensk tid: {res_idag:?}");
    assert!(res_imorgon.is_err(), "2026-12-29 ska nekas som framtida datum");
}
