use chrono::NaiveDate;
use grundbok_core::{ab, Fel};
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::tjanst::{self, NyRad, NyVerifikation, VerifikationMedRader};
use grundbok_core::{Actor, Bolagsform, Db, ForetagCtx, Metod, Ore};

async fn setup() -> (Db, ForetagCtx) {
    let db = Db::connect_memory().await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "karin", "Karin", "k@example.se", "hemligt123").await.unwrap();
    let ctx = nytt_bolag(&db, uid).await;
    (db, ctx)
}

async fn nytt_bolag(db: &Db, uid: i64) -> ForetagCtx {
    let f = foretag::skapa_foretag(
        db,
        uid,
        NyttForetag {
            namn: "Bolag Test".into(),
            orgnr: "559222-3344".into(),
            form: Bolagsform::Ab,
            metod: Metod::Faktura,
            momsregistrerad: true,
            momsperiod: Some("ar".into()),
            ar_borjar: Some(1),
        },
    )
    .await
    .unwrap();
    ForetagCtx::new(f.id, Actor::new(uid, "karin", "test"))
}

fn dag(ar: i32, man: u32, dag: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(ar, man, dag).unwrap()
}

async fn bokfor(db: &Db, ctx: &ForetagCtx, datum: NaiveDate, rader: &[(u16, i64)]) -> VerifikationMedRader {
    tjanst::bokfor(
        db,
        ctx,
        &NyVerifikation {
            datum,
            text: "Test".into(),
            motpart: "Kund AB".into(),
            hanvisning: "".into(),
            kalla: "manuell".into(),
            rader: rader.iter().map(|&(konto, ore)| NyRad { konto, ore: Ore(ore) }).collect(),
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap()
}

async fn besluta(db: &Db, ctx: &ForetagCtx, resultat: Option<i64>, utdelning: i64) -> grundbok_core::Result<VerifikationMedRader> {
    ab::bokfor_vinstdisposition(db, ctx, dag(2026, 4, 15), resultat.map(Ore), Ore(utdelning), "", "").await
}

fn rad(v: &VerifikationMedRader, konto: i64) -> i64 {
    v.rader.iter().filter(|r| r.konto_id == konto).map(|r| r.ore).sum()
}

#[tokio::test]
async fn utdelning_utan_fritt_eget_kapital_nekas_och_lamnar_inget_spar() {
    let (db, ctx) = setup().await;
    // Aktiekapitalet är bundet och får inte delas ut
    bokfor(&db, &ctx, dag(2025, 1, 2), &[(1930, 2_500_000), (2081, -2_500_000)]).await;
    let fel = besluta(&db, &ctx, None, 100_000_000).await;
    assert!(matches!(fel, Err(Fel::Regel(_))), "{fel:?}");
    let (ar, ver): (i64, i64) = sqlx::query_as("SELECT (SELECT COUNT(*) FROM rakenskapsar), (SELECT COUNT(*) FROM verifikation)")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!((ar, ver), (1, 1));
}

#[tokio::test]
async fn resultatet_lases_ur_bokforingen_och_extra_utdelning_minskar_utrymmet() {
    let (db, ctx) = setup().await;
    bokfor(&db, &ctx, dag(2025, 5, 1), &[(1930, 1_000_000), (3001, -1_000_000)]).await;

    assert!(matches!(besluta(&db, &ctx, Some(0), 0).await, Err(Fel::Konflikt(_))));
    assert!(besluta(&db, &ctx, None, 1_000_001).await.is_err());
    let v = besluta(&db, &ctx, Some(1_000_000), 400_000).await.unwrap();
    assert_eq!((rad(&v, 2098), rad(&v, 2898), rad(&v, 2091)), (1_000_000, -400_000, -600_000));

    // Resten går att dela ut senare samma år, men inte mer
    assert!(besluta(&db, &ctx, None, 600_001).await.is_err());
    let v = besluta(&db, &ctx, Some(0), 600_000).await.unwrap();
    assert_eq!((rad(&v, 2098), rad(&v, 2898), rad(&v, 2091)), (0, -600_000, 600_000));
    assert!(besluta(&db, &ctx, None, 1).await.is_err());
}

#[tokio::test]
async fn tidigare_forlust_minskar_utrymmet_och_nytt_tillskott_okar_det_inte() {
    let (db, ctx) = setup().await;
    bokfor(&db, &ctx, dag(2024, 5, 1), &[(5410, 300_000), (1930, -300_000)]).await;
    bokfor(&db, &ctx, dag(2025, 5, 1), &[(1930, 1_000_000), (3001, -1_000_000)]).await;
    bokfor(&db, &ctx, dag(2026, 2, 1), &[(1930, 500_000), (2093, -500_000)]).await;
    assert!(besluta(&db, &ctx, None, 700_001).await.is_err());
    besluta(&db, &ctx, None, 700_000).await.unwrap();
}

#[tokio::test]
async fn forlust_fors_over_utan_utdelning() {
    let (db, ctx) = setup().await;
    bokfor(&db, &ctx, dag(2025, 5, 1), &[(5410, 300_000), (1930, -300_000)]).await;
    let v = besluta(&db, &ctx, Some(-300_000), 0).await.unwrap();
    assert_eq!((rad(&v, 2098), rad(&v, 2091)), (-300_000, 300_000));
}
