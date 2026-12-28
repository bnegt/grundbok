//! Periodisering över årsskiftet (#328): rätt belopp, rätt konto, återföring och att momsen inte rörs.

use chrono::{Datelike, NaiveDate};
use grundbok_core::foretag::{self, NyttForetag, Rakenskapsar};
use grundbok_core::periodisering::{self as per, andel_till, Forslag, Val};
use grundbok_core::tjanst::{self, NyRad, NyVerifikation, VerifikationMedRader};
use grundbok_core::{bokslut, moms, Actor, Bolagsform, Db, ForetagCtx, Metod, Ore};

fn dag(ar: i32, manad: u32, dag: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(ar, manad, dag).unwrap()
}

/// Två år tillbaka är alltid slut, och året efter pågår eller är också slut.
fn y() -> i32 {
    grundbok_core::types::idag().year() - 2
}

async fn miljo(form: Bolagsform, momsregistrerad: bool) -> (Db, ForetagCtx) {
    let db = Db::connect_memory().await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "eva", "Eva Test", "eva@example.se", "hemligt123").await.unwrap();
    let nytt = NyttForetag {
        namn: "Periodprov".into(),
        orgnr: "559111-2233".into(),
        form,
        metod: Metod::Faktura,
        momsregistrerad,
        momsperiod: Some("ar".into()),
        ar_borjar: Some(1),
    };
    let f = foretag::skapa_foretag(&db, uid, nytt).await.unwrap();
    (db, ForetagCtx::new(f.id, Actor::new(uid, "eva", "test")))
}

fn ny(datum: NaiveDate, rader: &[(u16, i64)]) -> NyVerifikation {
    NyVerifikation {
        datum,
        text: "Försäkring".into(),
        motpart: "Motpart AB".into(),
        hanvisning: String::new(),
        kalla: "manuell".into(),
        rader: rader.iter().map(|&(konto, ore)| NyRad { konto, ore: Ore(ore) }).collect(),
        rattar_id: None,
        i_last_period: false,
    }
}

async fn boka(db: &Db, ctx: &ForetagCtx, datum: NaiveDate, rader: &[(u16, i64)]) -> VerifikationMedRader {
    tjanst::bokfor(db, ctx, &ny(datum, rader)).await.unwrap()
}

async fn ar(db: &Db, id: i64) -> Rakenskapsar {
    sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?").bind(id).fetch_one(db.pool()).await.unwrap()
}

/// Årets rörelse på kontot, i öre.
async fn rorelse(db: &Db, ar_id: i64, konto: u16) -> i64 {
    let (s,): (i64,) = sqlx::query_as(
        "SELECT COALESCE(SUM(r.ore), 0) FROM verifikationrad r JOIN verifikation v ON v.id = r.verifikation_id \
         WHERE v.ar_id = ? AND r.konto_id = ?",
    )
    .bind(ar_id)
    .bind(i64::from(konto))
    .fetch_one(db.pool())
    .await
    .unwrap();
    s
}

async fn forslag(db: &Db, ctx: &ForetagCtx, ar_id: i64) -> Vec<Forslag> {
    per::oversikt(db, ctx.id(), ar_id).await.unwrap().forslag
}

fn val(f: &Forslag) -> Vec<Val> {
    vec![Val { periodisering_id: f.periodisering_id, interimskonto: None }]
}

#[test]
fn andelen_raknas_i_manader_eller_dagar_utan_att_tappa_oren() {
    // Hela månader: tre av tolv
    assert_eq!(andel_till(Ore(1_200_000), dag(2025, 10, 1), dag(2026, 9, 30), dag(2025, 12, 31)), Ore(300_000));
    // Del av månad räknas i dagar: 17 av 31
    assert_eq!(andel_till(Ore(31_000), dag(2025, 12, 15), dag(2026, 1, 14), dag(2025, 12, 31)), Ore(17_000));
    // Före och efter perioden
    assert_eq!(andel_till(Ore(5), dag(2026, 1, 1), dag(2026, 1, 31), dag(2025, 12, 31)), Ore(0));
    assert_eq!(andel_till(Ore(5), dag(2025, 1, 1), dag(2025, 12, 31), dag(2025, 12, 31)), Ore(5));
    // Avrundas lika åt båda hållen, och resten hamnar alltid på det andra året
    let (fran, tom, slut) = (dag(2025, 11, 1), dag(2026, 1, 31), dag(2025, 12, 31));
    assert_eq!(andel_till(Ore(10_000), fran, tom, slut), Ore(6_667));
    assert_eq!(andel_till(Ore(-10_000), fran, tom, slut), Ore(-6_667));
    // Skottdagen räknas
    assert_eq!(andel_till(Ore(6_000), dag(2024, 2, 10), dag(2024, 4, 9), dag(2024, 2, 29)), Ore(2_000));
}

#[tokio::test]
async fn kostnad_flyttas_och_aterfors_nar_nasta_ar_finns() {
    let (db, ctx) = miljo(Bolagsform::Ab, false).await;
    let v = boka(&db, &ctx, dag(y(), 10, 1), &[(6310, 1_200_000), (1910, -1_200_000)]).await;
    let nasta = boka(&db, &ctx, dag(y() + 1, 1, 5), &[(6250, 1_000), (1910, -1_000)]).await.verifikation.ar_id;
    let ar1 = v.verifikation.ar_id;
    assert!(forslag(&db, &ctx, ar1).await.is_empty(), "inget är märkt");
    per::satt(&db, &ctx, v.rader[0].id, dag(y(), 10, 1), dag(y() + 1, 9, 30)).await.unwrap();

    let f = forslag(&db, &ctx, ar1).await;
    assert_eq!((f.len(), f[0].periodiseras, f[0].interimskonto, f[0].vald), (1, Ore(900_000), 1790, true));
    assert_eq!(per::provkor_bokfor(&db, &ctx, ar1, &val(&f[0])).await.unwrap().len(), 2);
    assert_eq!(rorelse(&db, ar1, 1790).await, 0, "provkörningen sparar inget");

    let bokfort = per::bokfor(&db, &ctx, ar1, &val(&f[0])).await.unwrap();
    let datum: Vec<_> = bokfort.iter().map(|v| v.verifikation.datum.clone()).collect();
    assert_eq!(datum, [dag(y(), 12, 31).to_string(), dag(y() + 1, 1, 1).to_string()]);
    assert_eq!((rorelse(&db, ar1, 6310).await, rorelse(&db, ar1, 1790).await), (300_000, 900_000));
    assert_eq!((rorelse(&db, nasta, 6310).await, rorelse(&db, nasta, 1790).await), (900_000, -900_000));

    // Samma post kommer inte en gång till, och kan inte bokföras två gånger
    assert!(forslag(&db, &ctx, ar1).await.is_empty());
    assert!(forslag(&db, &ctx, nasta).await.is_empty(), "perioden är slut det nya året");
    assert!(per::bokfor(&db, &ctx, ar1, &val(&f[0])).await.is_err());
}

#[tokio::test]
async fn intakt_och_kostnad_som_betalas_i_efterskott() {
    let (db, ctx) = miljo(Bolagsform::Ab, false).await;
    // Förskottsbetald intäkt: en av två månader hör till nästa år
    let i = boka(&db, &ctx, dag(y(), 12, 1), &[(1910, 3_000_000), (3001, -3_000_000)]).await;
    per::satt(&db, &ctx, i.rader[1].id, dag(y(), 12, 1), dag(y() + 1, 1, 31)).await.unwrap();
    // Kostnad som bokförs i januari men gäller december
    let k = boka(&db, &ctx, dag(y() + 1, 1, 20), &[(5420, 800_000), (1910, -800_000)]).await;
    per::satt(&db, &ctx, k.rader[0].id, dag(y(), 12, 1), dag(y(), 12, 31)).await.unwrap();

    let ar1 = i.verifikation.ar_id;
    let f = forslag(&db, &ctx, ar1).await;
    let poster: Vec<_> = f.iter().map(|f| (f.konto, f.periodiseras.raw(), f.interimskonto)).collect();
    assert_eq!(poster, [(3001, -1_500_000, 2990), (5420, -800_000, 2990)]);
    let alla: Vec<Val> = f.iter().flat_map(val).collect();
    per::bokfor(&db, &ctx, ar1, &alla).await.unwrap();
    assert_eq!(rorelse(&db, ar1, 5420).await, 800_000, "kostnaden hör till det gamla året");
    assert_eq!(rorelse(&db, k.verifikation.ar_id, 5420).await, 0);
    assert_eq!(rorelse(&db, ar1, 2990).await + rorelse(&db, k.verifikation.ar_id, 2990).await, 0);
}

#[tokio::test]
async fn perioden_racker_over_flera_ar_och_oren_gar_ihop() {
    let (db, ctx) = miljo(Bolagsform::Ab, false).await;
    // 100,01 kr över 14 månader från 1 december: 1 + 12 + 1
    let v = boka(&db, &ctx, dag(y(), 12, 1), &[(6310, 1_000_001), (1910, -1_000_001)]).await;
    per::satt(&db, &ctx, v.rader[0].id, dag(y(), 12, 1), dag(y() + 2, 1, 31)).await.unwrap();
    let ar1 = v.verifikation.ar_id;
    per::bokfor(&db, &ctx, ar1, &val(&forslag(&db, &ctx, ar1).await[0])).await.unwrap();

    // Nästa år fanns inte, så återföringen föreslås där och krävs före årsavslutet
    let ar2 = boka(&db, &ctx, dag(y() + 1, 3, 1), &[(6250, 100), (1910, -100)]).await.verifikation.ar_id;
    assert_eq!(per::oversikt(&db, ctx.id(), ar2).await.unwrap().att_aterfora.len(), 1);
    let hinder = bokslut::arsavslut_hinder(&db, ctx.id(), ar2).await.unwrap();
    assert!(hinder.iter().any(|h| h.contains("inte återförda")), "{hinder:?}");
    per::aterfor(&db, &ctx, ar2).await.unwrap();
    assert!(per::aterfor(&db, &ctx, ar2).await.is_err());
    let hinder = bokslut::arsavslut_hinder(&db, ctx.id(), ar2).await.unwrap();
    assert!(!hinder.iter().any(|h| h.contains("inte återförda")), "{hinder:?}");

    per::bokfor(&db, &ctx, ar2, &val(&forslag(&db, &ctx, ar2).await[0])).await.unwrap();
    let ar3 = boka(&db, &ctx, dag(y() + 2, 1, 1), &[(6250, 100), (1910, -100)]).await.verifikation.ar_id;
    per::aterfor(&db, &ctx, ar3).await.unwrap();
    let per_ar = [rorelse(&db, ar1, 6310).await, rorelse(&db, ar2, 6310).await, rorelse(&db, ar3, 6310).await];
    assert_eq!(per_ar, [71_429, 857_143, 71_429], "1, 12 och 1 månad av 14");
    assert_eq!(per_ar.iter().sum::<i64>(), 1_000_001);
}

#[tokio::test]
async fn hoppas_aret_over_foreslas_inget_avdrag_senare() {
    let (db, ctx) = miljo(Bolagsform::Ab, false).await;
    let v = boka(&db, &ctx, dag(y(), 1, 1), &[(6310, 3_600_000), (1910, -3_600_000)]).await;
    let ar2 = boka(&db, &ctx, dag(y() + 1, 3, 1), &[(6250, 100), (1910, -100)]).await.verifikation.ar_id;
    per::satt(&db, &ctx, v.rader[0].id, dag(y(), 1, 1), dag(y() + 2, 12, 31)).await.unwrap();
    assert_eq!(forslag(&db, &ctx, v.verifikation.ar_id).await.len(), 1);
    assert!(forslag(&db, &ctx, ar2).await.is_empty(), "hela kostnaden togs redan det första året");
}

#[tokio::test]
async fn momsen_ror_inte_ens_i_en_redovisad_period() {
    let (db, ctx) = miljo(Bolagsform::Ab, true).await;
    let v = boka(&db, &ctx, dag(y(), 12, 1), &[(1910, 1_250_000), (3001, -1_000_000), (2611, -250_000)]).await;
    boka(&db, &ctx, dag(y() + 1, 1, 5), &[(6250, 1_000), (1910, -1_000)]).await;
    per::satt(&db, &ctx, v.rader[1].id, dag(y(), 12, 1), dag(y() + 1, 1, 31)).await.unwrap();
    let helar = |ar: i32| tjanst::momsrutor(&db, ctx.id(), dag(ar, 1, 1), dag(ar, 12, 31));
    let (fore, fore_nasta) = (helar(y()).await.unwrap(), helar(y() + 1).await.unwrap());
    assert_eq!(fore["05"], 10_000);
    moms::bokfor_period(&db, &ctx, dag(y(), 1, 1), dag(y(), 12, 31)).await.unwrap();

    let ar1 = v.verifikation.ar_id;
    per::bokfor(&db, &ctx, ar1, &val(&forslag(&db, &ctx, ar1).await[0])).await.unwrap();
    assert_eq!(rorelse(&db, ar1, 3001).await, -500_000);
    assert_eq!((helar(y()).await.unwrap(), helar(y() + 1).await.unwrap()), (fore.clone(), fore_nasta.clone()));
    let b = per::oversikt(&db, ctx.id(), ar1).await.unwrap().bokforda[0].id;
    per::angra(&db, &ctx, b).await.unwrap();
    assert_eq!((helar(y()).await.unwrap(), helar(y() + 1).await.unwrap()), (fore, fore_nasta), "även när den ångras");

    // Källan går inte att låna för att komma runt momsen eller låset
    let mut fusk = ny(dag(y() + 1, 2, 1), &[(1910, 100), (3001, -100)]);
    fusk.kalla = per::KALLA.into();
    assert!(tjanst::bokfor(&db, &ctx, &fusk).await.is_err());
}

#[tokio::test]
async fn angra_och_ratta_haller_ihop() {
    let (db, ctx) = miljo(Bolagsform::Ab, false).await;
    let v = boka(&db, &ctx, dag(y(), 10, 1), &[(6310, 1_200_000), (1910, -1_200_000)]).await;
    let nasta = boka(&db, &ctx, dag(y() + 1, 1, 5), &[(6250, 1_000), (1910, -1_000)]).await.verifikation.ar_id;
    let ar1 = v.verifikation.ar_id;
    let p = per::satt(&db, &ctx, v.rader[0].id, dag(y(), 10, 1), dag(y() + 1, 9, 30)).await.unwrap();
    let bokfort = per::bokfor(&db, &ctx, ar1, &val(&forslag(&db, &ctx, ar1).await[0])).await.unwrap();

    // Medan bokslutet är öppet går varken perioden, verifikationen eller periodiseringen att ändra var för sig
    assert!(per::satt(&db, &ctx, v.rader[0].id, dag(y(), 10, 1), dag(y(), 12, 31)).await.is_err());
    assert!(per::ta_bort(&db, &ctx, p.id).await.is_err());
    for id in [v.verifikation.id, bokfort[0].verifikation.id, bokfort[1].verifikation.id] {
        let fel = tjanst::ratta(&db, &ctx, id, None, None, None).await.unwrap_err().to_string();
        assert!(fel.contains("Ångra periodiseringen"), "{fel}");
    }

    let b = per::oversikt(&db, ctx.id(), ar1).await.unwrap().bokforda[0].id;
    assert_eq!(per::angra(&db, &ctx, b).await.unwrap().len(), 2);
    assert!(per::angra(&db, &ctx, b).await.is_err());
    for a in [ar1, nasta] {
        assert_eq!(rorelse(&db, a, 1790).await, 0);
    }
    assert_eq!(rorelse(&db, ar1, 6310).await, 1_200_000);

    // Perioden följer med till verifikationen som ersätter
    let rader = vec![NyRad { konto: 6310, ore: Ore(2_400_000) }, NyRad { konto: 1910, ore: Ore(-2_400_000) }];
    tjanst::ratta(&db, &ctx, v.verifikation.id, Some(dag(y(), 11, 1)), Some(rader), None).await.unwrap();
    let f = forslag(&db, &ctx, ar1).await;
    assert_eq!((f.len(), f[0].periodiseras), (1, Ore(1_800_000)));
}

#[tokio::test]
async fn bara_ratt_rader_och_konton() {
    let (db, ctx) = miljo(Bolagsform::Ab, false).await;
    let v = boka(&db, &ctx, dag(y(), 10, 1), &[(6310, 1_200_000), (1910, -1_200_000)]).await;
    let period = (dag(y(), 10, 1), dag(y() + 1, 9, 30));
    assert!(per::satt(&db, &ctx, v.rader[1].id, period.0, period.1).await.is_err(), "bankkontot periodiseras inte");
    assert!(per::satt(&db, &ctx, v.rader[0].id, period.1, period.0).await.is_err(), "bakvänd period");
    per::satt(&db, &ctx, v.rader[0].id, period.0, period.1).await.unwrap();

    let f = &forslag(&db, &ctx, v.verifikation.ar_id).await[0];
    let med = |konto| vec![Val { periodisering_id: f.periodisering_id, interimskonto: Some(konto) }];
    assert!(per::bokfor(&db, &ctx, f_ar(&v), &med(2990)).await.is_err(), "en förutbetald kostnad är ingen skuld");
    assert!(per::bokfor(&db, &ctx, f_ar(&v), &[]).await.is_err());
    // Finns kontot för försäkringar i företaget väljs det
    foretag::spara_kontoval(&db, &ctx, 1730, "Förutbetalda försäkringspremier", None, None, Some(true)).await.unwrap();
    assert_eq!(forslag(&db, &ctx, f_ar(&v)).await[0].interimskonto, 1730);

    // Ett annat företag kommer inte åt raden
    let nytt = NyttForetag {
        namn: "Annat".into(), orgnr: "559111-4455".into(), form: Bolagsform::Ab, metod: Metod::Faktura,
        momsregistrerad: false, momsperiod: None, ar_borjar: Some(1),
    };
    let annat = foretag::skapa_foretag(&db, ctx.actor.user_id, nytt).await.unwrap();
    let annan = ForetagCtx::new(annat.id, ctx.actor.clone());
    assert!(per::satt(&db, &annan, v.rader[0].id, period.0, period.1).await.is_err());
}

fn f_ar(v: &VerifikationMedRader) -> i64 {
    v.verifikation.ar_id
}

#[tokio::test]
async fn gransen_foljer_bolagsform_och_ar() {
    let (db, ctx) = miljo(Bolagsform::Ab, false).await;
    let id = boka(&db, &ctx, dag(y(), 10, 1), &[(6310, 699_900), (1910, -699_900)]).await.verifikation.ar_id;
    let mall = ar(&db, id).await;
    let med = |start: NaiveDate, slut: NaiveDate| Rakenskapsar { start: start.to_string(), slut: slut.to_string(), ..mall.clone() };
    let helar = |ar: i32| med(dag(ar, 1, 1), dag(ar, 12, 31));
    let kr = |form, ar: &Rakenskapsar| per::grans(form, ar).unwrap().ore.raw() / 100;
    // K2: år som börjar efter 2025-12-31
    assert_eq!((kr(Bolagsform::Ab, &helar(2025)), kr(Bolagsform::Ab, &helar(2026))), (5_000, 7_000));
    assert_eq!(kr(Bolagsform::Ab, &med(dag(2025, 7, 1), dag(2026, 6, 30))), 5_000);
    // Årsbokslut: år som börjar efter 2026-12-31, och frivilligt för år som slutar då eller senare
    assert_eq!((kr(Bolagsform::Hb, &helar(2026)), kr(Bolagsform::Kb, &helar(2027))), (5_000, 7_000));
    assert!(per::grans(Bolagsform::Hb, &helar(2026)).unwrap().forklaring.contains("redan det här året"));
    assert!(!per::grans(Bolagsform::Hb, &helar(2025)).unwrap().forklaring.contains("redan det här året"));
    // Förenklat årsbokslut: inget är valt från början
    assert!(!per::grans(Bolagsform::Enskild, &helar(2026)).unwrap().forvald);
}

#[tokio::test]
async fn enskild_firma_tvingas_inte_men_far() {
    let (db, ctx) = miljo(Bolagsform::Enskild, false).await;
    let v = boka(&db, &ctx, dag(y(), 10, 1), &[(6310, 1_200_000), (1910, -1_200_000)]).await;
    per::satt(&db, &ctx, v.rader[0].id, dag(y(), 10, 1), dag(y() + 1, 9, 30)).await.unwrap();
    let f = forslag(&db, &ctx, f_ar(&v)).await;
    assert!(!f[0].vald);
    let varningar = bokslut::arsavslut_varningar(&db, ctx.id(), f_ar(&v)).await.unwrap();
    assert!(varningar.is_empty(), "{varningar:?}");
    // Året går att avsluta ändå
    assert!(bokslut::arsavslut_hinder(&db, ctx.id(), f_ar(&v)).await.unwrap().is_empty());
    per::bokfor(&db, &ctx, f_ar(&v), &val(&f[0])).await.unwrap();
    assert_eq!(rorelse(&db, f_ar(&v), 6310).await, 300_000);
}

#[tokio::test]
async fn avslutat_ar_gar_inte_att_angra_men_verifikationen_gar_att_ratta() {
    let (db, ctx) = miljo(Bolagsform::Enskild, false).await;
    let v = boka(&db, &ctx, dag(y(), 10, 1), &[(6310, 1_200_000), (1910, -1_200_000)]).await;
    let nasta = boka(&db, &ctx, dag(y() + 1, 1, 5), &[(6250, 1_000), (1910, -1_000)]).await.verifikation.ar_id;
    per::satt(&db, &ctx, v.rader[0].id, dag(y(), 10, 1), dag(y() + 1, 9, 30)).await.unwrap();
    per::bokfor(&db, &ctx, f_ar(&v), &val(&forslag(&db, &ctx, f_ar(&v)).await[0])).await.unwrap();
    bokslut::arsavslut(&db, &ctx, f_ar(&v)).await.unwrap();
    let o = per::oversikt(&db, ctx.id(), f_ar(&v)).await.unwrap();
    assert!(per::angra(&db, &ctx, o.bokforda[0].id).await.is_err());
    tjanst::ratta(&db, &ctx, v.verifikation.id, Some(dag(y() + 1, 2, 1)), None, None).await.unwrap();
    // Kostnaden som togs det gamla året tas tillbaka, och inget blir kvar på interimskontot
    assert_eq!(rorelse(&db, nasta, 6310).await, -300_000);
    assert_eq!(rorelse(&db, f_ar(&v), 1790).await + rorelse(&db, nasta, 1790).await, 0);
}
