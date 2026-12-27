//! `arsavslut_hinder` och `arsavslut` ska ge samma besked. Testet om bokslutsdagen ställer om klockan
//! för hela processen, så allt ligger i ett enda test.

use chrono::NaiveDate;
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::tjanst::{self, NyRad, NyVerifikation};
use grundbok_core::types::satt_test_tid;
use grundbok_core::underlag::{self, UnderlagUppgifter};
use grundbok_core::{bokslut, moms, Actor, Bolagsform, Db, FileStore, ForetagCtx, Metod, Ore};

fn dag(ar: i32, manad: u32, dag: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(ar, manad, dag).unwrap()
}

fn klocka(d: NaiveDate) {
    satt_test_tid(Some(d.and_hms_opt(12, 0, 0).unwrap().and_utc()));
}

async fn hinder(db: &Db, ctx: &ForetagCtx, ar_id: i64) -> Vec<String> {
    bokslut::arsavslut_hinder(db, ctx.id(), ar_id).await.unwrap()
}

/// Kontrollen visar ett enda hinder med texten, och `arsavslut` nekas av samma orsak.
async fn stoppas(db: &Db, ctx: &ForetagCtx, ar_id: i64, text: &str) {
    let h = hinder(db, ctx, ar_id).await;
    assert!(h.len() == 1 && h[0].contains(text), "väntade '{text}': {h:?}");
    let fel = bokslut::arsavslut(db, ctx, ar_id).await.unwrap_err().to_string();
    assert!(fel.contains(&h[0]), "{fel}");
}

#[tokio::test]
async fn kontrollen_visar_samma_hinder_som_arsavslutet() {
    klocka(dag(2026, 2, 1));
    let db = Db::connect_memory().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();
    let uid = foretag::skapa_anvandare(&db, "eva", "Eva Test", "eva@example.se", "hemligt123").await.unwrap();
    let f = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "Kontroll".into(),
            orgnr: "559111-2233".into(),
            form: Bolagsform::Enskild,
            metod: Metod::Kontant,
            momsregistrerad: true,
            momsperiod: Some("ar".into()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    let ctx = ForetagCtx::new(f.id, Actor::new(uid, "eva", "test"));
    let ver = NyVerifikation {
        datum: dag(2025, 3, 1),
        text: "Insättning".into(),
        motpart: "Ägaren".into(),
        hanvisning: String::new(),
        kalla: "manuell".into(),
        rader: vec![NyRad { konto: 1910, ore: Ore(10_000) }, NyRad { konto: 2018, ore: Ore(-10_000) }],
        rattar_id: None,
        i_last_period: false,
    };
    let ar_id = tjanst::bokfor(&db, &ctx, &ver).await.unwrap().verifikation.ar_id;

    // Ingen moms finns, men året ska ändå redovisas
    stoppas(&db, &ctx, ar_id, "Momsen till och med 2025-12-31 är inte redovisad").await;

    // Obetald leverantörsfaktura vid kontantmetoden
    let u = underlag::spara(&db, &store, &ctx, "f.pdf", "application/pdf", b"%PDF-1.4 f").await.unwrap();
    let uppgifter = UnderlagUppgifter {
        leverantor: Some("Lev AB".into()),
        datum: Some(dag(2025, 12, 1)),
        total_ore: Some(Ore(100_000)),
        moms_ore: Some(Ore(0)),
        konto: Some(5410),
        obetald: Some(true),
        ..Default::default()
    };
    underlag::spara_uppgifter(&db, &ctx, u.id, &uppgifter).await.unwrap();
    assert!(hinder(&db, &ctx, ar_id).await.iter().any(|h| h.contains("5 kap. 2 § BFL")));
    bokslut::bokfor_bokslutsfordringar(&db, &ctx, ar_id).await.unwrap();
    assert!(!hinder(&db, &ctx, ar_id).await.iter().any(|h| h.contains("5 kap. 2 § BFL")));

    moms::bokfor_period(&db, &ctx, dag(2025, 1, 1), dag(2025, 12, 31)).await.unwrap();
    assert!(hinder(&db, &ctx, ar_id).await.is_empty());

    // Bokslutsdagen måste ha passerat
    klocka(dag(2025, 12, 31));
    stoppas(&db, &ctx, ar_id, "inte slut ännu").await;
    klocka(dag(2026, 1, 1));
    bokslut::arsavslut(&db, &ctx, ar_id).await.unwrap();
    satt_test_tid(None);
}
