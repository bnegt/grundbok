//! Gränsfall mellan årsavslut, kontantmetodens bokslutsposter, avskrivning och momsperioder.

mod common;

use common::andra;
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
    miljo_fran(form, metod, 1).await
}

/// Som `miljo`, men räkenskapsåret börjar i `manad`.
async fn miljo_fran(form: Bolagsform, metod: Metod, manad: u8) -> (Db, ForetagCtx) {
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
            ar_borjar: Some(manad),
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
    andra(&db, sqlx::query("UPDATE foretag SET momsperiod = 'kvartal', ar_borjar = 2 WHERE id = ?")
        .bind(ctx.id()))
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
    for (sok, antal) in [("örebro", 1), ("ÖREBRO", 1), ("återköp", 1), ("a2", 1), ("saknas", 0), ("100", 1), ("-50,00 kr", 1), ("50.0", 1), ("50,001", 0), (",", 0)] {
        let filter = tjanst::VerifikationFilter { sok: Some(sok.into()), ..Default::default() };
        let traffar = tjanst::lista_verifikationer(&db, ar.id, &filter).await.unwrap();
        assert_eq!(traffar.len(), antal, "sökning på {sok}");
    }
    let alla = tjanst::lista_verifikationer(&db, ar.id, &Default::default()).await.unwrap();
    let rader: Vec<_> = alla.iter().map(|v| (v.nr.as_str(), v.omslutning, v.antal_underlag)).collect();
    assert_eq!(rader, [("2025-A2", 5_000, 0), ("2025-A1", 10_000, 0)]);
}

#[tokio::test]
async fn numret_ar_detsamma_overallt_for_ett_brutet_ar() {
    let (db, ctx) = miljo_fran(Bolagsform::Ab, Metod::Faktura, 7).await;
    let ar = boka(&db, &ctx, dag(2025, 8, 1), &[(6110, 100), (1930, -100)]).await;
    let v = tjanst::lista_verifikationer(&db, ar.id, &Default::default()).await.unwrap()[0].verifikation.id;
    let (vandning, _) = tjanst::ratta(&db, &ctx, v, Some(dag(2025, 8, 2)), None, None).await.unwrap();
    let detalj = tjanst::hamta_verifikation(&db, ctx.id(), v).await.unwrap();
    assert_eq!((detalj.nr.as_str(), detalj.rattas_av[0].nr.as_str()), ("2025/26-A1", "2025/26-A2"));
    let detalj = tjanst::hamta_verifikation(&db, ctx.id(), vandning.verifikation.id).await.unwrap();
    assert_eq!((detalj.nr.as_str(), detalj.rattar.unwrap().nr.as_str()), ("2025/26-A2", "2025/26-A1"));
}

#[tokio::test]
async fn undertecknat_arsbokslut_ar_en_bilaga_och_galler_ensamt_for_aret() {
    let (db, ctx) = miljo(Bolagsform::Enskild, Metod::Kontant).await;
    let ar = boka(&db, &ctx, dag(2024, 3, 1), &[(1910, 10_000), (3004, -10_000)]).await;
    moms::bokfor_period(&db, &ctx, dag(2024, 1, 1), dag(2024, 12, 31)).await.unwrap();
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
    moms::bokfor_period(&db, &ctx, dag(2025, 1, 1), dag(2025, 12, 31)).await.unwrap();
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
    andra(&db, sqlx::query("UPDATE rakenskapsar SET last_till = '2026-01-31' WHERE start = '2026-01-01'"))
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

    // provkor_bokslutsfordringar för 2025 måste hitta fakturan (upptagning 2025-12-31 + rättad betalning 2026-01-15)
    let prov = bokslut::provkor_bokslutsfordringar(&db, &ctx, ar2025.id).await.unwrap();
    assert_eq!(prov.len(), 3, "skulden 2025, vändning och ny betalning 2026");

    // Årsavslut 2025 måste nekas innan bokslutsfordringar bokförts
    assert!(bokslut::arsavslut(&db, &ctx, ar2025.id).await.is_err());

    // Bokför bokslutsfordringar -> kostnad + moms i 2025, 2440 nollas i 2026
    let vers = bokslut::bokfor_bokslutsfordringar(&db, &ctx, ar2025.id).await.unwrap();
    assert_eq!(vers.len(), 3);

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

#[tokio::test]
async fn kontantmetoden_kreditfaktura_i_januari_fore_bokslut_bokfors_mot_1510() {
    let (db, ctx) = miljo(Bolagsform::Enskild, Metod::Kontant).await;
    let ar2025 = boka(&db, &ctx, dag(2025, 3, 1), &[(1910, 10_000), (2018, -10_000)]).await;

    let kund = faktura::skapa_kund(&db, &ctx, "Kund AB", "Storgatan 1", "Stockholm", "").await.unwrap();
    let utkast = faktura::skapa_utkast(
        &db,
        &ctx,
        kund.id,
        30,
        &[NyFakturaRad {
            beskrivning: "Tjänst".into(),
            antal_tusendelar: 1000,
            enhet: "st".into(),
            apris_ore: 100_000,
            momssats: 25,
            extern_artikel_ref: String::new(),
        }],
    )
    .await
    .unwrap();
    let f = faktura::utfarda(&db, &ctx, utkast.id, dag(2025, 3, 15)).await.unwrap();

    // Kreditera hela fakturan 15 januari 2026 INNAN bokfor_bokslutsfordringar för 2025
    faktura::kreditera(&db, &ctx, f.id, dag(2026, 1, 15), None, "").await.unwrap();

    // Provkör och bokför bokslutsfordringar för 2025 -> både fordran (2025-12-31) och kredit (2026-01-15)
    let prov = bokslut::provkor_bokslutsfordringar(&db, &ctx, ar2025.id).await.unwrap();
    assert_eq!(prov.len(), 2);

    let vers = bokslut::bokfor_bokslutsfordringar(&db, &ctx, ar2025.id).await.unwrap();
    assert_eq!(vers.len(), 2);

    // Sammanlagt över båda åren ska 1510, 3001 och 2611 vara 0
    assert_eq!(saldo(&db, 1510).await, 0, "1510 ska nollas av kreditfakturan");
    assert_eq!(saldo(&db, 3001).await, 0, "3001 ska nollas av kreditfakturan");
    assert_eq!(saldo(&db, 2611).await, 0, "2611 ska nollas av kreditfakturan");
}

/// Leverantörsfaktura på 1 000 kr + 250 kr moms från december 2025, betald i januari 2026.
async fn levfaktura_betald_i_januari(db: &Db, ctx: &ForetagCtx) -> (Rakenskapsar, i64) {
    let ar = boka(db, ctx, dag(2025, 11, 1), &[(1930, 1_000_000), (2018, -1_000_000)]).await;
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();
    let id = underlag::spara(db, &store, ctx, "l.pdf", "application/pdf", b"%PDF-1.4 l").await.unwrap().id;
    let uppgifter = underlag::UnderlagUppgifter {
        leverantor: Some("Leverantören AB".into()),
        datum: Some(dag(2025, 12, 1)),
        total_ore: Some(Ore(125_000)),
        moms_ore: Some(Ore(25_000)),
        konto: Some(5460),
        obetald: Some(true),
        ..Default::default()
    };
    underlag::spara_uppgifter(db, ctx, id, &uppgifter).await.unwrap();
    (ar, id)
}

/// Betalningen bokförd för hand, med en bankavgift på samma verifikation.
async fn betala_med_avgift(db: &Db, ctx: &ForetagCtx, underlag_id: i64, konto: u16) {
    boka(db, ctx, dag(2026, 1, 15), &[(konto, 100_000), (2641, 25_000), (6570, 3_000), (1930, -128_000)]).await;
    andra(db, sqlx::query("INSERT INTO koppling (verifikation_id, underlag_id, skapad_av_id) VALUES ((SELECT MAX(id) FROM verifikation), ?, ?)")
        .bind(underlag_id)
        .bind(ctx.actor.user_id))
        .await
        .unwrap();
    andra(db, sqlx::query("UPDATE underlag SET status = 'bokford' WHERE id = ?").bind(underlag_id)).await.unwrap();
}

#[tokio::test]
async fn bankavgift_i_betalningen_blir_kvar_nar_leverantorsskulden_tas_upp() {
    let (db, ctx) = miljo(Bolagsform::Enskild, Metod::Kontant).await;
    let (ar, id) = levfaktura_betald_i_januari(&db, &ctx).await;
    betala_med_avgift(&db, &ctx, id, 5460).await;

    bokslut::bokfor_bokslutsfordringar(&db, &ctx, ar.id).await.unwrap();
    assert_eq!(saldo(&db, 2440).await, 0, "skulden är betald");
    assert_eq!(saldo_ar(&db, 5460, "2025").await, 100_000);
    assert_eq!(saldo(&db, 5460).await, 100_000);
    assert_eq!(saldo(&db, 2641).await, 25_000);
    assert_eq!(saldo_ar(&db, 6570, "2026").await, 3_000);
    // Andra gången finns inget kvar att ta upp
    assert!(bokslut::bokfor_bokslutsfordringar(&db, &ctx, ar.id).await.unwrap().is_empty());
}

#[tokio::test]
async fn betalning_pa_annat_konto_nekas_i_stallet_for_att_raknas_tva_ganger() {
    let (db, ctx) = miljo(Bolagsform::Enskild, Metod::Kontant).await;
    let (ar, id) = levfaktura_betald_i_januari(&db, &ctx).await;
    boka(&db, &ctx, dag(2026, 1, 15), &[(6110, 125_000), (1930, -125_000)]).await;
    andra(&db, sqlx::query("INSERT INTO koppling (verifikation_id, underlag_id, skapad_av_id) VALUES ((SELECT MAX(id) FROM verifikation), ?, ?)")
        .bind(id)
        .bind(ctx.actor.user_id))
        .await
        .unwrap();
    let fore = antal_ver(&db).await;
    assert!(bokslut::bokfor_bokslutsfordringar(&db, &ctx, ar.id).await.is_err());
    assert_eq!(antal_ver(&db).await, fore, "inget får sparas");
}

#[tokio::test]
async fn delvis_betald_och_sedan_krediterad_faktura_gar_jamnt_ut() {
    let (db, ctx, ar, f) = faktura_fore_bokslut().await;
    // Hela fakturan är 1 250 kr. Halva betalas i januari och resten krediteras i februari, före bokslutet.
    let total = grundbok_core::faktura::fakturasummor(
        &sqlx::query_as::<_, grundbok_core::faktura::FakturaRad>("SELECT * FROM fakturarad WHERE faktura_id = ?")
            .bind(f.id)
            .fetch_all(db.pool())
            .await
            .unwrap(),
    )
    .total;
    betala_kundfaktura(&db, &ctx, f.id, dag(2026, 1, 15), Ore(total.raw() / 2), Some(1930), None, false).await.unwrap();
    let halva = NyFakturaRad {
        beskrivning: "Avdrag".into(),
        antal_tusendelar: 1000,
        enhet: "st".into(),
        apris_ore: total.raw() * 4 / 5 / 2,
        momssats: 25,
        extern_artikel_ref: String::new(),
    };
    faktura::kreditera(&db, &ctx, f.id, dag(2026, 2, 1), Some(&[halva]), "").await.unwrap();

    bokslut::bokfor_bokslutsfordringar(&db, &ctx, ar.id).await.unwrap();
    assert_eq!(saldo(&db, 1510).await, 0);
    let intakt = total.raw() * 4 / 5;
    assert_eq!(saldo_ar(&db, 3001, "2025").await, -intakt, "hela intäkten hör till 2025");
    assert_eq!(saldo(&db, 3001).await, -intakt / 2, "krediteringen minskar 2026");
    assert_eq!(saldo(&db, 2611).await, -(total.raw() - intakt) / 2);
}

#[tokio::test]
async fn leverantorsbetalning_i_last_period_rattas_forsta_oppna_dag() {
    let (db, ctx) = miljo(Bolagsform::Enskild, Metod::Kontant).await;
    let (ar, id) = levfaktura_betald_i_januari(&db, &ctx).await;
    betala_med_avgift(&db, &ctx, id, 5460).await;
    andra(&db, sqlx::query("UPDATE rakenskapsar SET last_till = '2026-01-31' WHERE start = '2026-01-01'"))
        .await
        .unwrap();
    let prov = bokslut::provkor_bokslutsfordringar(&db, &ctx, ar.id).await.unwrap();
    assert_eq!(prov.len(), 3);
    let sparade = bokslut::bokfor_bokslutsfordringar(&db, &ctx, ar.id).await.unwrap();
    let datum: Vec<_> = sparade.iter().map(|v| v.verifikation.datum.as_str()).collect();
    assert_eq!(datum, ["2025-12-31", "2026-02-01", "2026-02-01"]);
    assert_eq!(saldo(&db, 2440).await, 0);
    assert_eq!(saldo_ar(&db, 5460, "2025").await, 100_000);
    assert_eq!(saldo_ar(&db, 5460, "2026").await, 0);
    assert_eq!(saldo_ar(&db, 2641, "2026").await, 0);
}

/// Underlag från december 2025 på 1 250 kr, varav 250 kr moms, på konto 6110.
async fn lev_underlag(db: &Db, ctx: &ForetagCtx, store: &FileStore, namn: &str) -> i64 {
    let data = format!("%PDF-1.4 {namn}");
    let u = underlag::spara(db, store, ctx, namn, "application/pdf", data.as_bytes()).await.unwrap();
    let uppgifter = underlag::UnderlagUppgifter {
        datum: Some(dag(2025, 12, 1)),
        leverantor: Some(namn.into()),
        total_ore: Some(Ore(125_000)),
        moms_ore: Some(Ore(25_000)),
        konto: Some(6110),
        ..Default::default()
    };
    underlag::spara_uppgifter(db, ctx, u.id, &uppgifter).await.unwrap();
    u.id
}

/// Betalning av två leverantörsfakturor på var sina 1 250 kr med en gemensam verifikation i januari.
#[tokio::test]
async fn januaribetalning_med_flera_underlag_stoppas() {
    let (db, ctx) = miljo(Bolagsform::Enskild, Metod::Kontant).await;
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();
    let ar = boka(&db, &ctx, dag(2025, 1, 10), &[(1930, 500_000), (2018, -500_000)]).await;
    let a = lev_underlag(&db, &ctx, &store, "a.pdf").await;
    let b = lev_underlag(&db, &ctx, &store, "b.pdf").await;
    boka(&db, &ctx, dag(2026, 1, 15), &[(6110, 200_000), (2641, 50_000), (1930, -250_000)]).await;
    let (vid,): (i64,) = sqlx::query_as("SELECT MAX(id) FROM verifikation").fetch_one(db.pool()).await.unwrap();
    for u in [a, b] {
        underlag::koppla_till_verifikation(&db, &ctx, vid, u).await.unwrap();
    }
    let fore = antal_ver(&db).await;
    let fel = bokslut::bokfor_bokslutsfordringar(&db, &ctx, ar.id).await.unwrap_err();
    assert!(fel.to_string().contains("flera"), "{fel}");
    assert_eq!(antal_ver(&db).await, fore, "inget ska bokföras");
}

/// Kortköp i december som dras i januari, där kvittot (och momsen) kommer efter bankraden.
#[tokio::test]
async fn kompletterat_kop_betalt_i_januari_flyttas_helt() {
    // Bankraden på samma konto som kvittot, och på ett annat
    for bankradens_konto in [6110, 5410] {
        let (db, ctx) = miljo(Bolagsform::Enskild, Metod::Kontant).await;
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path()).unwrap();
        let ar = boka(&db, &ctx, dag(2025, 1, 10), &[(1930, 500_000), (2018, -500_000)]).await;
        boka(&db, &ctx, dag(2026, 1, 2), &[(bankradens_konto, 125_000), (1930, -125_000)]).await;
        let (vid,): (i64,) = sqlx::query_as("SELECT MAX(id) FROM verifikation").fetch_one(db.pool()).await.unwrap();
        let u = lev_underlag(&db, &ctx, &store, "kvitto.pdf").await;
        underlag::komplettera(&db, &ctx, u, vid, None).await.unwrap();
        bokslut::bokfor_bokslutsfordringar(&db, &ctx, ar.id).await.unwrap();
        for (konto, i_2025, i_2026) in
            [(6110, 100_000, 0), (5410, 0, 0), (2641, 25_000, 0), (2440, -125_000, 125_000), (1930, 500_000, -125_000)]
        {
            assert_eq!(saldo_ar(&db, konto, "2025").await, i_2025, "{konto} 2025, bankrad på {bankradens_konto}");
            assert_eq!(saldo_ar(&db, konto, "2026").await, i_2026, "{konto} 2026, bankrad på {bankradens_konto}");
        }
        let status: (String,) =
            sqlx::query_as("SELECT status FROM underlag WHERE id = ?").bind(u).fetch_one(db.pool()).await.unwrap();
        assert_eq!(status.0, "bokford");
        assert!(bokslut::bokfor_bokslutsfordringar(&db, &ctx, ar.id).await.unwrap().is_empty(), "går att köra om");
    }
}

#[tokio::test]
async fn betalning_och_kredit_i_januari_flyttas_var_for_sig() {
    let (db, ctx, ar, f) = faktura_fore_bokslut().await;
    betala_kundfaktura(&db, &ctx, f.id, dag(2026, 1, 10), Ore(50_000), Some(1930), None, false).await.unwrap();
    faktura::kreditera(&db, &ctx, f.id, dag(2026, 1, 20), None, "").await.unwrap();
    bokslut::bokfor_bokslutsfordringar(&db, &ctx, ar.id).await.unwrap();
    // Hela fakturan krediterad, 500 kr inbetalt: kunden har 500 kr till godo, ingen intäkt kvar
    assert_eq!(saldo(&db, 1510).await, -50_000);
    assert_eq!(saldo(&db, 3001).await, 0);
    assert_eq!(saldo(&db, 2611).await, 0);
}

/// Ett kvitto som bokförts direkt mot banken är själv betalningen och får inte vändas som en komplettering.
#[tokio::test]
async fn direktbokfort_kvitto_i_januari_behaller_bankbetalningen() {
    let (db, ctx) = miljo(Bolagsform::Enskild, Metod::Kontant).await;
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();
    let ar = boka(&db, &ctx, dag(2025, 1, 10), &[(1930, 500_000), (2018, -500_000)]).await;
    let u = lev_underlag(&db, &ctx, &store, "kvitto.pdf").await;
    underlag::bokfor_underlag(&db, &ctx, u, dag(2026, 1, 2), "Butik", "Köp", 6110, Ore(125_000), Ore(25_000), None)
        .await
        .unwrap();
    andra(&db, sqlx::query("UPDATE underlag SET datum = '2025-12-30' WHERE id = ?").bind(u)).await.unwrap();
    bokslut::bokfor_bokslutsfordringar(&db, &ctx, ar.id).await.unwrap();
    for (konto, i_2025, i_2026) in [(6110, 100_000, 0), (2641, 25_000, 0), (2440, -125_000, 125_000), (1930, 500_000, -125_000)] {
        assert_eq!(saldo_ar(&db, konto, "2025").await, i_2025, "{konto} 2025");
        assert_eq!(saldo_ar(&db, konto, "2026").await, i_2026, "{konto} 2026");
    }
}

/// Nettoomsättning över 3 miljoner kronor ger varningar för kontantmetoden och K1, och hindrar byte till kontantmetoden.
#[tokio::test]
async fn tre_miljoner_gransen_varnar_och_hindrar_byte_till_kontantmetoden() {
    let (db, ctx) = miljo(Bolagsform::Enskild, Metod::Kontant).await;
    // Under gränsen: inga varningar
    let ar = boka(&db, &ctx, dag(2024, 3, 1), &[(1910, 200_000_000), (3004, -200_000_000)]).await;
    assert!(bokslut::arsavslut_varningar(&db, ctx.id(), ar.id).await.unwrap().is_empty());
    assert!(arsbokslut::berakna(&db, &ar).await.unwrap().varningar.is_empty());

    // Passerar 3 000 000 kr (3 100 000 kr totalt)
    boka(&db, &ctx, dag(2024, 6, 1), &[(1910, 110_000_000), (3004, -110_000_000)]).await;
    let varningar = bokslut::arsavslut_varningar(&db, ctx.id(), ar.id).await.unwrap();
    assert_eq!(varningar.len(), 2, "{varningar:?}");
    assert!(varningar.iter().any(|v| v.contains("5 kap. 2")));
    assert!(varningar.iter().any(|v| v.contains("6 kap. 3")));

    let k1 = arsbokslut::berakna(&db, &ar).await.unwrap();
    assert!(k1.varningar.iter().any(|v| v.contains("6 kap. 3")), "{:?}", k1.varningar);

    // Avsluta året, byt till fakturametoden och kontrollera att byte tillbaka till kontantmetoden nekas
    moms::bokfor_period(&db, &ctx, dag(2024, 1, 1), dag(2024, 12, 31)).await.unwrap();
    bokslut::arsavslut(&db, &ctx, ar.id).await.unwrap();
    foretag::byt_bokforingsmetod(&db, &ctx, Metod::Faktura).await.unwrap();
    let fel = foretag::byt_bokforingsmetod(&db, &ctx, Metod::Kontant).await.unwrap_err().to_string();
    assert!(fel.contains("3 000 000") && fel.contains("5 kap. 2"), "{fel}");
}

/// HB/KB får inte skapa K1 förenklat årsbokslut (6 kap. 3 § BFL), och HB/KB med juridisk person som delägare
/// kräver årsredovisning (6 kap. 1 § 2 p. BFL).
#[tokio::test]
async fn hb_och_kb_arsbokslut_foljer_bfl_6_kap() {
    let (db, ctx) = miljo(Bolagsform::Hb, Metod::Faktura).await;
    foretag::lagg_till_delagare(&db, &ctx, 1, "Anna", "person", "", 1, 2).await.unwrap();
    foretag::lagg_till_delagare(&db, &ctx, 2, "Bo", "person", "", 1, 2).await.unwrap();
    // Inkludera 2150 (överavskrivning), som K1 förbjuder men HB/KB får använda i vanligt årsbokslut
    let ar = boka(&db, &ctx, dag(2024, 3, 1), &[(1910, 50_000), (3004, -50_000)]).await;
    boka(&db, &ctx, dag(2024, 12, 31), &[(8850, 10_000), (2150, -10_000)]).await;
    moms::bokfor_period(&db, &ctx, dag(2024, 1, 1), dag(2024, 12, 31)).await.unwrap();
    grundbok_core::delagare::bekrafta_fordelning(&db, &ctx, ar.id, None).await.unwrap();
    bokslut::arsavslut(&db, &ctx, ar.id).await.unwrap();
    let ar: Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?").bind(ar.id).fetch_one(db.pool()).await.unwrap();

    // K1 nekas för HB
    assert!(arsbokslut::berakna(&db, &ar).await.unwrap_err().to_string().contains("enskild firma"));

    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();
    // K1-upplysningar U1–U4 nekas för HB
    let u = UpplysningarK1 { u1: "Test".into(), ..Default::default() };
    assert!(arsbokslut::uppratta(&db, &store, &ctx, &ar, Some(&u)).await.is_err());

    // Vanligt HB-årsbokslut enligt 6 kap. 4 § BFL fungerar (inkl. 2150) och skapar PDF
    let sparat = arsbokslut::uppratta(&db, &store, &ctx, &ar, None).await.unwrap();
    assert_eq!(sparat.slag, "arsbokslut");
    let pdf = String::from_utf8_lossy(&store.read_verified(&sparat.pdf, Some(&sparat.pdf_sha256)).unwrap()).into_owned();
    assert!(pdf.starts_with("%PDF-1.4"));
    assert!(pdf.contains("6 kap. 4") && pdf.contains("Anna") && pdf.contains("Bo"));

    // KB med juridisk person som delägare kräver årsredovisning (6 kap. 1 § BFL)
    let (db_kb, ctx_kb) = miljo(Bolagsform::Kb, Metod::Faktura).await;
    foretag::lagg_till_kb_delagare(&db_kb, &ctx_kb, 1, "Moder AB", "foretag", "komplementar", Ore::ZERO, "", 1, 2)
        .await
        .unwrap();
    foretag::lagg_till_kb_delagare(&db_kb, &ctx_kb, 2, "Anna", "person", "kommanditdelagare", Ore(10_000), "", 1, 2)
        .await
        .unwrap();
    let ar_kb = boka(&db_kb, &ctx_kb, dag(2024, 3, 1), &[(1910, 20_000), (3004, -20_000)]).await;
    moms::bokfor_period(&db_kb, &ctx_kb, dag(2024, 1, 1), dag(2024, 12, 31)).await.unwrap();
    grundbok_core::delagare::bekrafta_fordelning(&db_kb, &ctx_kb, ar_kb.id, None).await.unwrap();
    bokslut::arsavslut(&db_kb, &ctx_kb, ar_kb.id).await.unwrap();
    let ar_kb: Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?").bind(ar_kb.id).fetch_one(db_kb.pool()).await.unwrap();
    let fel = arsbokslut::uppratta(&db_kb, &store, &ctx_kb, &ar_kb, None).await.unwrap_err().to_string();
    assert!(fel.contains("årsredovisning") && fel.contains("6 kap. 1"), "{fel}");
}
