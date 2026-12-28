use chrono::NaiveDate;
use grundbok_core::{bank, Fel};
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
async fn bokfort_saldo_raknas_av_motorn() {
    let (db, ctx) = setup().await;
    bokfor(&db, &ctx, dag(2025, 12, 1), &[(1930, 50_000), (3001, -50_000)]).await;
    let v = bokfor(&db, &ctx, dag(2026, 3, 1), &[(5410, 10_000), (1930, -10_000)]).await;
    bokfor(&db, &ctx, dag(2026, 5, 1), &[(5410, 7_000), (1930, -7_000)]).await;
    let ar = hamta_ar(&db, v.verifikation.ar_id).await;
    let stam = |bank: i64, vantat: Option<i64>, forklaring: &'static str| {
        let (db, ctx) = (&db, &ctx);
        async move { bank::skapa_avstamning(db, ctx, ar.id, 1930, dag(2026, 3, 31), Ore(bank), vantat.map(Ore), forklaring).await }
    };

    // Exemplet i issue 22: klientens påhittade saldo får inte sparas
    assert!(matches!(stam(77_700, Some(77_700), "").await, Err(Fel::Konflikt(_))));
    // Skillnad mot banken kräver en förklaring
    let fel = stam(39_000, None, "  ").await.unwrap_err().to_string();
    assert!(fel.contains("400"), "{fel}");
    let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM avstamning").fetch_one(db.pool()).await.unwrap();
    assert_eq!(n, 0);

    // Ingående 500 kr minus 100 kr i mars. Köpet i maj räknas inte.
    let a = stam(40_000, None, "").await.unwrap();
    assert_eq!((a.bank_ore, a.bokfort_ore), (40_000, 40_000));
    let a = stam(39_000, Some(40_000), "Avgift bokförs i april").await.unwrap();
    assert_eq!((a.bank_ore, a.bokfort_ore, a.forklaring.as_str()), (39_000, 40_000, "Avgift bokförs i april"));
}

#[tokio::test]
async fn annat_foretags_ar_och_datum_utanfor_aret_nekas() {
    let (db, ctx) = setup().await;
    let v = bokfor(&db, &ctx, dag(2026, 3, 1), &[(5410, 10_000), (1930, -10_000)]).await;
    let ar = v.verifikation.ar_id;
    let annat = nytt_bolag(&db, ctx.actor.user_id).await;
    let fel = bank::skapa_avstamning(&db, &annat, ar, 1930, dag(2026, 3, 31), Ore(0), None, "").await;
    assert!(matches!(fel, Err(Fel::Saknas(_))));
    let fel = bank::skapa_avstamning(&db, &ctx, ar, 1930, dag(2025, 12, 31), Ore(0), None, "").await;
    assert!(matches!(fel, Err(Fel::Regel(_))));
}

#[tokio::test]
async fn avstamning_kan_provkoras_utan_att_sparas() {
    use grundbok_core::command::{execute, Command};
    let (db, ctx) = setup().await;
    let v = bokfor(&db, &ctx, dag(2026, 3, 1), &[(1930, 50_000), (3001, -50_000)]).await;
    let cmd = || -> Command {
        serde_json::from_value(serde_json::json!({ "command": "skapa_avstamning", "payload": {
            "ar_id": v.verifikation.ar_id, "konto": 1930, "datum": "2026-03-31", "bank_ore": 50_000 } }))
        .unwrap()
    };
    let moduler = grundbok_core::modul::ModulRegistry::new();
    let antal = async || -> (i64,) { sqlx::query_as("SELECT COUNT(*) FROM avstamning").fetch_one(db.pool()).await.unwrap() };

    let prov = execute(&db, &moduler, &ctx, cmd(), true).await.unwrap();
    assert_eq!(prov.result["bokfort_ore"], 50_000);
    assert_eq!(antal().await.0, 0);
    execute(&db, &moduler, &ctx, cmd(), false).await.unwrap();
    assert_eq!(antal().await.0, 1);
}
