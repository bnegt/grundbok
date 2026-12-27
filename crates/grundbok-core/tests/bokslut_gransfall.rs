//! Gränsfall mellan årsavslut, kontantmetodens bokslutsposter, avskrivning och momsperioder.

use chrono::NaiveDate;
use grundbok_core::betalning::{betala_kundfaktura, bokfor_kundforlust};
use grundbok_core::faktura::{self, Faktura, NyFakturaRad};
use grundbok_core::foretag::{self, NyttForetag, Rakenskapsar};
use grundbok_core::tjanst::{self, NyRad, NyVerifikation};
use grundbok_core::arsbokslut::{self, UpplysningarK1};
use grundbok_core::{bokslut, inventarier, moms, planenlig, reskontra, underlag, FileStore};
use grundbok_core::{Actor, Bolagsform, Db, ForetagCtx, Metod, Ore};

fn dag(ar: i32, manad: u32, dag: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(ar, manad, dag).unwrap()
}

async fn miljo(form: Bolagsform, metod: Metod) -> (Db, ForetagCtx) {
    let db = Db::connect_memory().await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "eva", "Eva Test", "eva@example.se", "hemligt123")
        .await
        .unwrap();
    let f = foretag::skapa_foretag(
        &db,
        uid,
        NyttForetag {
            namn: "Gränsfall".into(),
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
    (db, ForetagCtx::new(f.id, Actor::new(uid, "eva", "test")))
}

async fn boka(db: &Db, ctx: &ForetagCtx, datum: NaiveDate, rader: &[(u16, i64)]) -> Rakenskapsar {
    let v = tjanst::bokfor(
        db,
        ctx,
        &NyVerifikation {
            datum,
            text: "Test".into(),
            motpart: "Motpart AB".into(),
            hanvisning: String::new(),
            kalla: "manuell".into(),
            rader: rader.iter().map(|&(konto, ore)| NyRad { konto, ore: Ore(ore) }).collect(),
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
    sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?")
        .bind(v.verifikation.ar_id)
        .fetch_one(db.pool())
        .await
        .unwrap()
}

async fn saldo(db: &Db, konto: i64) -> i64 {
    let (s,): (i64,) = sqlx::query_as("SELECT COALESCE(SUM(ore), 0) FROM verifikationrad WHERE konto_id = ?")
        .bind(konto)
        .fetch_one(db.pool())
        .await
        .unwrap();
    s
}

async fn avskrivning_hindrar(db: &Db, ctx: &ForetagCtx, ar: &Rakenskapsar) -> bool {
    let hinder = bokslut::arsavslut_hinder(db, ctx.id(), ar.id).await.unwrap();
    hinder.iter().any(|h| h.contains("avskrivning"))
}

/// Faktura på 1 250 kr från 2025 som tagits upp på 1510 per 2025-12-31 (kontantmetoden).
async fn fordran_vid_bokslut() -> (Db, ForetagCtx, Faktura) {
    let (db, ctx) = miljo(Bolagsform::Enskild, Metod::Kontant).await;
    let ar = boka(&db, &ctx, dag(2025, 1, 15), &[(1930, 100_000), (2018, -100_000)]).await;
    let kund = faktura::skapa_kund(&db, &ctx, "Kund AB", "", "", "").await.unwrap();
    let rad = NyFakturaRad {
        beskrivning: "Konsult".into(),
        antal_tusendelar: 1000,
        enhet: "st".into(),
        apris_ore: 100_000,
        momssats: 25,
        extern_artikel_ref: String::new(),
    };
    let u = faktura::skapa_utkast(&db, &ctx, kund.id, 30, &[rad]).await.unwrap();
    let f = faktura::utfarda(&db, &ctx, u.id, dag(2025, 3, 10)).await.unwrap();
    assert_eq!(bokslut::bokfor_bokslutsfordringar(&db, &ctx, ar.id).await.unwrap().len(), 1);
    assert_eq!(saldo(&db, 1510).await, 125_000);
    (db, ctx, f)
}

#[tokio::test]
async fn fardigavskrivet_inventarie_hindrar_inte_arsavslut() {
    let (db, ctx) = miljo(Bolagsform::Ab, Metod::Faktura).await;
    let ar1 = boka(&db, &ctx, dag(2024, 1, 10), &[(1220, 1_000_000), (1930, -1_000_000)]).await;
    inventarier::skapa_inventarie(&db, &ctx, "Dator", 1220, dag(2024, 1, 10), Ore(1_000_000), Some(1), "")
        .await
        .unwrap();
    assert!(avskrivning_hindrar(&db, &ctx, &ar1).await, "avskrivningen saknas för 2024");
    planenlig::bokfor_ar(&db, &ctx, &ar1, false).await.unwrap();
    assert!(!avskrivning_hindrar(&db, &ctx, &ar1).await);

    let ar2 = boka(&db, &ctx, dag(2025, 2, 1), &[(6110, 10_000), (1930, -10_000)]).await;
    assert!(planenlig::bokfor_ar(&db, &ctx, &ar2, false).await.is_err(), "inget kvar att skriva av");
    assert!(!avskrivning_hindrar(&db, &ctx, &ar2).await, "inget kvar att skriva av ska inte hindra");
}

#[tokio::test]
async fn rattad_avskrivning_raknas_inte_och_kan_bokforas_om() {
    let (db, ctx) = miljo(Bolagsform::Enskild, Metod::Faktura).await;
    let ar = boka(&db, &ctx, dag(2025, 3, 1), &[(1220, 10_000_000), (1930, -10_000_000)]).await;
    inventarier::skapa_inventarie(&db, &ctx, "Maskin", 1220, dag(2025, 3, 1), Ore(10_000_000), None, "")
        .await
        .unwrap();
    let v = inventarier::bokfor_avskrivning(&db, &ctx, &ar, "huvud", 12).await.unwrap();
    assert!(inventarier::bokfor_avskrivning(&db, &ctx, &ar, "huvud", 12).await.is_err());
    tjanst::ratta(&db, &ctx, v.verifikation.id, Some(dag(2025, 12, 31)), None, None).await.unwrap();

    assert!(avskrivning_hindrar(&db, &ctx, &ar).await, "den rättade avskrivningen gäller inte längre");
    let ny = inventarier::bokfor_avskrivning(&db, &ctx, &ar, "alternativ", 12).await.unwrap();
    assert!(ny.rader.iter().any(|r| r.ore == 2_000_000), "20 % av 100 000 kr: {:?}", ny.rader);
    assert!(!avskrivning_hindrar(&db, &ctx, &ar).await);
}

#[tokio::test]
async fn planenlig_avskrivning_bokfors_bara_en_gang_per_ar() {
    let (db, ctx) = miljo(Bolagsform::Ab, Metod::Faktura).await;
    let ar = boka(&db, &ctx, dag(2025, 1, 10), &[(1220, 5_000_000), (1930, -5_000_000)]).await;
    inventarier::skapa_inventarie(&db, &ctx, "Maskin", 1220, dag(2025, 1, 10), Ore(5_000_000), Some(5), "")
        .await
        .unwrap();
    planenlig::bokfor_ar(&db, &ctx, &ar, false).await.unwrap();
    assert!(planenlig::bokfor_ar(&db, &ctx, &ar, false).await.is_err(), "andra gången ska nekas");
}

#[tokio::test]
async fn kreditfaktura_aret_efter_minskar_fordran_fran_bokslutet() {
    let (db, ctx, f) = fordran_vid_bokslut().await;
    faktura::kreditera(&db, &ctx, f.id, dag(2026, 2, 1), None, "").await.unwrap();
    assert_eq!(saldo(&db, 1510).await, 0, "fordran ska försvinna när fakturan krediteras");
    assert_eq!(saldo(&db, 3001).await, 0);
    assert_eq!(saldo(&db, 2611).await, 0);
    for a in reskontra::avstamning(&db, ctx.id(), dag(2026, 12, 1)).await.unwrap() {
        assert!(a.skillnad.is_zero(), "{} skiljer {}", a.namn, a.skillnad.raw());
    }
}

#[tokio::test]
async fn kundforlust_aret_efter_gar_att_bokfora_mot_fordran_fran_bokslutet() {
    let (db, ctx, f) = fordran_vid_bokslut().await;
    bokfor_kundforlust(&db, &ctx, f.id, dag(2026, 6, 1), None, "Konkurs").await.unwrap();
    assert_eq!(saldo(&db, 1510).await, 0);
    assert!(betala_kundfaktura(&db, &ctx, f.id, dag(2026, 6, 2), Ore(125_000), None, None, false).await.is_err());
}

#[tokio::test]
async fn kvartalsmoms_over_brutet_arsskifte_hindrar_inte_arsavslut() {
    let (db, ctx) = miljo(Bolagsform::Ab, Metod::Faktura).await;
    sqlx::query("UPDATE foretag SET momsperiod = 'kvartal', ar_borjar = 2 WHERE id = ?")
        .bind(ctx.id())
        .execute(db.pool())
        .await
        .unwrap();
    let momshinder = |ar_id: i64| {
        let (db, id) = (&db, ctx.id());
        async move {
            let h = bokslut::arsavslut_hinder(db, id, ar_id).await.unwrap();
            h.iter().any(|h| h.contains("oredovisad moms"))
        }
    };
    let forsaljning = [(1930, 125_000), (3001, -100_000), (2611, -25_000)];
    // Räkenskapsåret är februari 2024 till januari 2025. Januari hör till kvartal 1 2025.
    let ar1 = boka(&db, &ctx, dag(2024, 11, 5), &forsaljning).await;
    assert_eq!((ar1.start.as_str(), ar1.slut.as_str()), ("2024-02-01", "2025-01-31"));
    boka(&db, &ctx, dag(2025, 1, 15), &forsaljning).await;
    assert!(momshinder(ar1.id).await, "kvartal 4 är inte redovisat");
    for (m1, m2, d2) in [(1, 3, 31), (4, 6, 30), (7, 9, 30), (10, 12, 31)] {
        moms::bokfor_period(&db, &ctx, dag(2024, m1, 1), dag(2024, m2, d2)).await.unwrap();
    }
    assert!(!momshinder(ar1.id).await, "januari redovisas med kvartal 1 nästa räkenskapsår");

    let ar2 = boka(&db, &ctx, dag(2025, 3, 5), &forsaljning).await;
    assert!(momshinder(ar2.id).await);
    moms::bokfor_period(&db, &ctx, dag(2025, 1, 1), dag(2025, 3, 31)).await.unwrap();
    assert!(!momshinder(ar2.id).await, "momsen från januari nollades i det nya året");
}

#[tokio::test]
async fn sokning_hittar_stora_och_sma_svenska_bokstaver() {
    let (db, ctx) = miljo(Bolagsform::Ab, Metod::Faktura).await;
    let ar = boka(&db, &ctx, dag(2025, 2, 1), &[(6110, 10_000), (1930, -10_000)]).await;
    tjanst::bokfor(
        &db,
        &ctx,
        &NyVerifikation {
            datum: dag(2025, 2, 2),
            text: "ÅTERKÖP".into(),
            motpart: "Örebro Bygg".into(),
            hanvisning: String::new(),
            kalla: "manuell".into(),
            rader: vec![NyRad { konto: 6110, ore: Ore(-5_000) }, NyRad { konto: 1930, ore: Ore(5_000) }],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await
    .unwrap();
    for (sok, antal) in [("örebro", 1), ("ÖREBRO", 1), ("återköp", 1), ("a2", 1), ("saknas", 0)] {
        let filter = tjanst::VerifikationFilter { sok: Some(sok.into()), ..Default::default() };
        let traffar = tjanst::lista_verifikationer(&db, ar.id, &filter).await.unwrap();
        assert_eq!(traffar.len(), antal, "sökning på {sok}");
    }
}

#[tokio::test]
async fn undertecknat_arsbokslut_ar_en_bilaga_och_galler_ensamt_for_aret() {
    let (db, ctx) = miljo(Bolagsform::Enskild, Metod::Kontant).await;
    let ar = boka(&db, &ctx, dag(2024, 3, 1), &[(1910, 10_000), (3004, -10_000)]).await;
    bokslut::arsavslut(&db, &ctx, ar.id).await.unwrap();
    let ar: Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?").bind(ar.id).fetch_one(db.pool()).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();

    let ord: Vec<String> = (0..900).map(|i| format!("upplysning{i}")).collect();
    let u = UpplysningarK1 { u1: ord.join(" "), u4: "Sista raden".into(), ..Default::default() };
    let forsta = arsbokslut::uppratta(&db, &store, &ctx, &ar, Some(&u)).await.unwrap();
    let pdf = String::from_utf8_lossy(&store.read_verified(&forsta.pdf, Some(&forsta.pdf_sha256)).unwrap()).into_owned();
    for text in ["upplysning0 ", "upplysning899", "U4: Sista raden"] {
        assert!(pdf.contains(text), "{text} saknas i PDF:en");
    }
    assert!(pdf.lines().filter(|r| r.contains(" Tj ET")).all(|r| r.chars().count() < 140), "raderna ska brytas");

    let andra = arsbokslut::uppratta(&db, &store, &ctx, &ar, None).await.unwrap();
    let fil = underlag::spara(&db, &store, &ctx, "u.pdf", "application/pdf", b"%PDF-1.4 u").await.unwrap();
    let fil2 = underlag::spara(&db, &store, &ctx, "v.pdf", "application/pdf", b"%PDF-1.4 v").await.unwrap();
    arsbokslut::koppla_undertecknat(&db, &ctx, forsta.id, fil.id).await.unwrap();
    assert!(arsbokslut::koppla_undertecknat(&db, &ctx, andra.id, fil2.id).await.is_err(), "bara ett per år");
    assert!(arsbokslut::uppratta(&db, &store, &ctx, &ar, None).await.is_err());

    underlag::markera_bilaga(&db, &ctx, fil2.id, None).await.unwrap();
    let ar2 = boka(&db, &ctx, dag(2025, 3, 1), &[(1910, 10_000), (3004, -10_000)]).await;
    let hinder = bokslut::arsavslut_hinder(&db, ctx.id(), ar2.id).await.unwrap();
    assert!(hinder.is_empty(), "det undertecknade exemplaret ska inte hindra nästa år: {hinder:?}");
}

/// Faktura på 1 250 kr från 2025 som ännu inte tagits upp i bokslutet (kontantmetoden).
async fn faktura_fore_bokslut() -> (Db, ForetagCtx, Rakenskapsar, Faktura) {
    let (db, ctx) = miljo(Bolagsform::Enskild, Metod::Kontant).await;
    let ar = boka(&db, &ctx, dag(2025, 1, 15), &[(1930, 100_000), (2018, -100_000)]).await;
    let kund = faktura::skapa_kund(&db, &ctx, "Kund AB", "", "", "").await.unwrap();
    let rad = NyFakturaRad {
        beskrivning: "Konsult".into(),
        antal_tusendelar: 1000,
        enhet: "st".into(),
        apris_ore: 100_000,
        momssats: 25,
        extern_artikel_ref: String::new(),
    };
    let u = faktura::skapa_utkast(&db, &ctx, kund.id, 30, &[rad]).await.unwrap();
    let f = faktura::utfarda(&db, &ctx, u.id, dag(2025, 3, 10)).await.unwrap();
    (db, ctx, ar, f)
}

async fn saldo_ar(db: &Db, konto: i64, ar: &str) -> i64 {
    let (s,): (i64,) = sqlx::query_as(
        "SELECT COALESCE(SUM(r.ore), 0) FROM verifikationrad r JOIN verifikation v ON v.id = r.verifikation_id \
         WHERE r.konto_id = ? AND substr(v.datum, 1, 4) = ?",
    )
    .bind(konto)
    .bind(ar)
    .fetch_one(db.pool())
    .await
    .unwrap();
    s
}

async fn antal_ver(db: &Db) -> i64 {
    let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM verifikation").fetch_one(db.pool()).await.unwrap();
    n
}

#[tokio::test]
async fn betalning_fore_bokslutet_flyttas_till_fordran() {
    let (db, ctx, ar, f) = faktura_fore_bokslut().await;
    betala_kundfaktura(&db, &ctx, f.id, dag(2026, 1, 15), Ore(125_000), Some(1930), None, false).await.unwrap();

    let fore = antal_ver(&db).await;
    let prov = bokslut::provkor_bokslutsfordringar(&db, &ctx, ar.id).await.unwrap();
    assert_eq!(antal_ver(&db).await, fore, "provkörningen ska inte spara något");
    let sparade = bokslut::bokfor_bokslutsfordringar(&db, &ctx, ar.id).await.unwrap();
    assert_eq!(sparade.len(), 3, "fordran, vändning och ny betalning");
    for (p, v) in prov.iter().zip(&sparade) {
        assert_eq!(p.text, v.verifikation.text);
        assert_eq!(p.datum.to_string(), v.verifikation.datum);
        assert_eq!(
            p.rader.iter().map(|r| (i64::from(r.konto), r.ore.raw())).collect::<Vec<_>>(),
            v.rader.iter().map(|r| (r.konto_id, r.ore)).collect::<Vec<_>>()
        );
    }

    assert_eq!(saldo(&db, 1510).await, 0);
    for (konto, summa) in [(3001, -100_000), (2611, -25_000)] {
        assert_eq!(saldo_ar(&db, konto, "2025").await, summa, "{konto} 2025");
        assert_eq!(saldo_ar(&db, konto, "2026").await, 0, "{konto} 2026");
    }
    assert_eq!(saldo_ar(&db, 1930, "2026").await, 125_000);
    assert!(bokslut::bokfor_bokslutsfordringar(&db, &ctx, ar.id).await.unwrap().is_empty(), "går att köra om");
    assert!(betala_kundfaktura(&db, &ctx, f.id, dag(2026, 2, 1), Ore(100), Some(1930), None, false).await.is_err());
}

#[tokio::test]
async fn delbetalningar_runt_arsskiftet_flyttas_var_for_sig() {
    let (db, ctx, ar, f) = faktura_fore_bokslut().await;
    for (d, ore) in [(dag(2025, 12, 1), 25_000), (dag(2026, 1, 10), 40_000), (dag(2026, 2, 10), 30_000)] {
        betala_kundfaktura(&db, &ctx, f.id, d, Ore(ore), Some(1930), None, false).await.unwrap();
    }
    bokslut::bokfor_bokslutsfordringar(&db, &ctx, ar.id).await.unwrap();
    assert_eq!(saldo_ar(&db, 1510, "2025").await, 100_000);
    assert_eq!(saldo(&db, 1510).await, 30_000, "det som ännu är obetalt");
    assert_eq!(saldo_ar(&db, 3001, "2025").await, -100_000);
    assert_eq!(saldo_ar(&db, 3001, "2026").await, 0);
    assert_eq!(saldo_ar(&db, 2611, "2026").await, 0);
    betala_kundfaktura(&db, &ctx, f.id, dag(2026, 3, 1), Ore(30_000), Some(1930), None, false).await.unwrap();
    assert_eq!(saldo(&db, 1510).await, 0);
}

#[tokio::test]
async fn betalning_i_last_period_rattas_forsta_oppna_dag() {
    let (db, ctx, ar, f) = faktura_fore_bokslut().await;
    betala_kundfaktura(&db, &ctx, f.id, dag(2026, 1, 15), Ore(125_000), Some(1930), None, false).await.unwrap();
    sqlx::query("UPDATE rakenskapsar SET last_till = '2026-01-31' WHERE start = '2026-01-01'")
        .execute(db.pool())
        .await
        .unwrap();
    let sparade = bokslut::bokfor_bokslutsfordringar(&db, &ctx, ar.id).await.unwrap();
    let datum: Vec<_> = sparade.iter().map(|v| v.verifikation.datum.as_str()).collect();
    assert_eq!(datum, ["2025-12-31", "2026-02-01", "2026-02-01"]);
    assert_eq!(saldo(&db, 1510).await, 0);
    assert_eq!(saldo(&db, 3001).await, -100_000);
}

#[tokio::test]
async fn kontantmetoden_levfaktura_betald_i_januari_tas_upp_i_bokslutet_och_omfors_mot_2440() {
    let (db, ctx) = miljo(Bolagsform::Enskild, Metod::Kontant).await;
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();

    // Skapa räkenskapsår 2025 med en enkel insättning
    let ar2025 = boka(&db, &ctx, dag(2025, 1, 10), &[(1930, 500_000), (2018, -500_000)]).await;

    // Leverantörsfaktura 1 250 kr (250 kr moms, 1 000 kr på 6110) daterad 2025-12-01
    let fil = underlag::spara(&db, &store, &ctx, "lev_dec.pdf", "application/pdf", b"%PDF-1.4 lev").await.unwrap();
    underlag::spara_uppgifter(
        &db,
        &ctx,
        fil.id,
        &underlag::UnderlagUppgifter {
            datum: Some(dag(2025, 12, 1)),
            leverantor: Some("Kontorsleverantören AB".into()),
            total_ore: Some(Ore(125_000)),
            moms_ore: Some(Ore(25_000)),
            konto: Some(6110),
            obetald: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    // Betalas 2026-01-15 INNAN bokslutet för 2025 görs
    grundbok_core::betalning::betala_leverantorsfaktura(
        &db,
        &ctx,
        fil.id,
        dag(2026, 1, 15),
        Ore(125_000),
        Some(1930),
        None,
        false,
        Some(6110),
    )
    .await
    .unwrap();

    // provkor_bokslutsfordringar för 2025 måste hitta fakturan (upptagning 2025-12-31 + omföring 2026-01-15)
    let prov = bokslut::provkor_bokslutsfordringar(&db, &ctx, ar2025.id).await.unwrap();
    assert_eq!(prov.len(), 2, "ska ge både bokslutsupptagning i 2025 och omföring i 2026");

    // Årsavslut 2025 måste nekas innan bokslutsfordringar bokförts
    assert!(bokslut::arsavslut(&db, &ctx, ar2025.id).await.is_err());

    // Bokför bokslutsfordringar -> kostnad + moms i 2025, 2440 nollas i 2026
    let vers = bokslut::bokfor_bokslutsfordringar(&db, &ctx, ar2025.id).await.unwrap();
    assert_eq!(vers.len(), 2);

    let ror_2025 = tjanst::rorelser(&db, ar2025.id, None, None, false).await.unwrap();
    assert_eq!(ror_2025.get(&6110).copied().unwrap_or(Ore::ZERO), Ore(100_000));
    assert_eq!(ror_2025.get(&2641).copied().unwrap_or(Ore::ZERO), Ore(25_000));
    assert_eq!(ror_2025.get(&2440).copied().unwrap_or(Ore::ZERO), Ore(-125_000));

    let ar2026: Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE foretag_id = ? AND start = '2026-01-01'")
            .bind(ctx.id())
            .fetch_one(db.pool())
            .await
            .unwrap();
    let ror_2026 = tjanst::rorelser(&db, ar2026.id, None, None, false).await.unwrap();
    assert_eq!(ror_2026.get(&6110).copied().unwrap_or(Ore::ZERO), Ore::ZERO, "ingen kostnad i 2026");
    assert_eq!(ror_2026.get(&2641).copied().unwrap_or(Ore::ZERO), Ore::ZERO, "ingen moms i 2026");
    assert_eq!(ror_2026.get(&2440).copied().unwrap_or(Ore::ZERO), Ore(125_000), "2440 regleras i 2026");
    assert_eq!(saldo(&db, 2440).await, 0);
}
