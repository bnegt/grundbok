use chrono::NaiveDate;
use grundbok_core::ab;
use grundbok_core::foretag::{self, NyttForetag, Rakenskapsar};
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

async fn hamta_ar(db: &Db, id: i64) -> Rakenskapsar {
    sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?").bind(id).fetch_one(db.pool()).await.unwrap()
}

#[tokio::test]
async fn hogst_25_procent_av_resultatet_far_sattas_av() {
    let (db, ctx) = setup().await;
    // 100 000 kr i intäkt och 10 000 kr i ej avdragsgill kostnad: skattemässigt 100 000 kr
    let v = bokfor(&db, &ctx, dag(2025, 5, 1), &[(1930, 9_000_000), (6072, 1_000_000), (3001, -10_000_000)]).await;
    let ar = hamta_ar(&db, v.verifikation.ar_id).await;
    let avsatt = |kr: i64| {
        let (db, ctx, ar) = (&db, &ctx, &ar);
        async move { ab::bokfor_periodiseringsfond(db, ctx, ar, Ore(kr * 100)).await }
    };

    let fel = avsatt(90_000).await.unwrap_err().to_string();
    assert!(fel.contains(&Ore(2_500_000).kr()), "{fel}");
    assert!(avsatt(25_001).await.is_err());
    avsatt(20_000).await.unwrap();
    // Gränsen gäller årets samlade avsättning, räknad före avsättningen
    let fel = avsatt(5_001).await.unwrap_err().to_string();
    assert!(fel.contains(&Ore(2_500_000).kr()) && fel.contains(&Ore(2_000_000).kr()), "{fel}");
    avsatt(5_000).await.unwrap();
    assert!(avsatt(1).await.is_err());
}

#[tokio::test]
async fn forlust_ger_inget_utrymme() {
    let (db, ctx) = setup().await;
    let v = bokfor(&db, &ctx, dag(2025, 5, 1), &[(5410, 100_000), (1930, -100_000)]).await;
    let ar = hamta_ar(&db, v.verifikation.ar_id).await;
    assert!(ab::bokfor_periodiseringsfond(&db, &ctx, &ar, Ore(100)).await.is_err());
}

#[tokio::test]
async fn aterforing_kontrollerar_kvarvarande_saldo_och_fungerar_via_kommando() {
    let (db, ctx) = setup().await;
    let moduler = grundbok_core::modul::ModulRegistry::new();

    // Skapa vinst 100 000 kr och sätt av 20 000 kr till periodiseringsfond (2110)
    let v = bokfor(&db, &ctx, dag(2025, 5, 1), &[(1930, 10_000_000), (3001, -10_000_000)]).await;
    let ar = hamta_ar(&db, v.verifikation.ar_id).await;
    ab::bokfor_periodiseringsfond(&db, &ctx, &ar, Ore(2_000_000))
        .await
        .unwrap();

    // Försök att återföra mer än 20 000 kr måste nekas
    let for_stor = grundbok_core::command::execute(
        &db,
        &moduler,
        &ctx,
        grundbok_core::command::Command::AbAterforPeriodiseringsfond {
            ar_id: ar.id,
            belopp: Ore(2_000_100),
        },
        false,
    )
    .await;
    assert!(for_stor.is_err(), "återföring över kvarvarande saldo ska nekas");

    // Återför 15 000 kr via kommando -> kvar 5 000 kr
    grundbok_core::command::execute(
        &db,
        &moduler,
        &ctx,
        grundbok_core::command::Command::AbAterforPeriodiseringsfond {
            ar_id: ar.id,
            belopp: Ore(1_500_000),
        },
        false,
    )
    .await
    .unwrap();

    // Återför 6 000 kr -> nekas (bara 5 000 kr kvar)
    assert!(
        ab::aterfor_periodiseringsfond(&db, &ctx, &ar, Ore(600_000))
            .await
            .is_err()
    );

    // Återför resterande 5 000 kr -> lyckas, 2110 blir 0
    ab::aterfor_periodiseringsfond(&db, &ctx, &ar, Ore(500_000))
        .await
        .unwrap();
    let ub = tjanst::utgaende(&db, &ar).await.unwrap();
    assert_eq!(ub.get(&2110).copied().unwrap_or(Ore::ZERO), Ore::ZERO);
}
