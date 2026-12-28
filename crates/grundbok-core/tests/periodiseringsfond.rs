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

/// Vinst 100 000 kr varje år. Avsätter 20 000 kr för 2024 och returnerar åren 2024 och 2025.
async fn fond_fran_2024(db: &Db, ctx: &ForetagCtx) -> (Rakenskapsar, Rakenskapsar) {
    let vinst = [(1930, 10_000_000), (3001, -10_000_000)];
    let v24 = bokfor(db, ctx, dag(2024, 5, 1), &vinst).await;
    let ar24 = hamta_ar(db, v24.verifikation.ar_id).await;
    ab::bokfor_periodiseringsfond(db, ctx, &ar24, Ore(2_000_000)).await.unwrap();
    let v25 = bokfor(db, ctx, dag(2025, 5, 1), &vinst).await;
    (ar24, hamta_ar(db, v25.verifikation.ar_id).await)
}

#[tokio::test]
async fn aterforing_kontrollerar_kvarvarande_saldo_och_fungerar_via_kommando() {
    let (db, ctx) = setup().await;
    let moduler = grundbok_core::modul::ModulRegistry::new();
    let (_, ar) = fond_fran_2024(&db, &ctx).await;
    let via_kommando = async |belopp: i64| {
        let cmd = grundbok_core::command::Command::AbAterforPeriodiseringsfond {
            ar_id: ar.id,
            belopp: Ore(belopp),
            konto: None,
        };
        grundbok_core::command::execute(&db, &moduler, &ctx, cmd, false).await
    };

    assert!(via_kommando(2_000_100).await.is_err(), "återföring över kvarvarande saldo ska nekas");
    via_kommando(1_500_000).await.unwrap();
    assert!(via_kommando(600_000).await.is_err(), "bara 5 000 kr är kvar");
    via_kommando(500_000).await.unwrap();
    let ub = tjanst::utgaende(&db, &ar).await.unwrap();
    assert_eq!(ub.get(&2124).copied().unwrap_or(Ore::ZERO), Ore::ZERO);
}

#[tokio::test]
async fn arets_egen_avsattning_kan_inte_aterforas() {
    let (db, ctx) = setup().await;
    let (_, ar25) = fond_fran_2024(&db, &ctx).await;
    ab::bokfor_periodiseringsfond(&db, &ctx, &ar25, Ore(1_000_000)).await.unwrap();
    // Annars höjer återföringen underlaget, så att mer än 25 % går att sätta av
    assert!(ab::aterfor_periodiseringsfond(&db, &ctx, &ar25, Ore(2_000_100), None).await.is_err());
    ab::aterfor_periodiseringsfond(&db, &ctx, &ar25, Ore(2_000_000), None).await.unwrap();
}

#[tokio::test]
async fn fond_som_aterforts_ett_senare_ar_kan_inte_aterforas_igen() {
    let (db, ctx) = setup().await;
    let ar23 = bokfor(&db, &ctx, dag(2023, 5, 1), &[(1930, 10_000_000), (3001, -10_000_000)]).await;
    let ar23 = hamta_ar(&db, ar23.verifikation.ar_id).await;
    ab::bokfor_periodiseringsfond(&db, &ctx, &ar23, Ore(1_000_000)).await.unwrap();
    let v24 = bokfor(&db, &ctx, dag(2024, 5, 1), &[(1930, 100), (3001, -100)]).await;
    let ar24 = hamta_ar(&db, v24.verifikation.ar_id).await;
    let v25 = bokfor(&db, &ctx, dag(2025, 5, 1), &[(1930, 100), (3001, -100)]).await;
    let ar25 = hamta_ar(&db, v25.verifikation.ar_id).await;
    ab::aterfor_periodiseringsfond(&db, &ctx, &ar25, Ore(1_000_000), None).await.unwrap();
    assert!(ab::aterfor_periodiseringsfond(&db, &ctx, &ar24, Ore(1_000_000), None).await.is_err());
}
