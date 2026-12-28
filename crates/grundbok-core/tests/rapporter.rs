//! Resultat- och balansräkning med jämförelse mot förra året, med påhittade uppgifter.

use chrono::NaiveDate;
use grundbok_core::foretag::{self, NyttForetag, Rakenskapsar};
use grundbok_core::rapporter::{
    balansrapport, balansrapport_period, huvudbok, resultatrapport, resultatrapport_period, BalansRapport, Period, RapportRad, ResultatRapport,
};
use grundbok_core::tjanst::{self, NyRad, NyVerifikation};
use grundbok_core::{bokslut, pdf, Actor, Bolagsform, Db, ForetagCtx, Metod, Ore};

struct Miljo {
    db: Db,
    ctx: ForetagCtx,
}

async fn miljo() -> Miljo {
    let db = Db::connect_memory().await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "eva", "Eva Test", "eva@example.se", "hemligt123").await.unwrap();
    let nytt = NyttForetag {
        namn: "Påhittad Firma".into(),
        orgnr: String::new(),
        form: Bolagsform::Enskild,
        metod: Metod::Faktura,
        momsregistrerad: false,
        momsperiod: None,
        ar_borjar: Some(1),
    };
    let f = foretag::skapa_foretag(&db, uid, nytt).await.unwrap();
    Miljo { db, ctx: ForetagCtx::new(f.id, Actor::new(uid, "eva", "test")) }
}

impl Miljo {
    async fn bokfor(&self, datum: &str, rader: &[(u16, i64)]) -> i64 {
        let ny = NyVerifikation {
            datum: datum.parse::<NaiveDate>().unwrap(),
            text: "Prov".into(),
            motpart: "Prov".into(),
            hanvisning: String::new(),
            kalla: "manuell".into(),
            rader: rader.iter().map(|&(konto, ore)| NyRad { konto, ore: Ore(ore) }).collect(),
            rattar_id: None,
            i_last_period: false,
        };
        tjanst::bokfor(&self.db, &self.ctx, &ny).await.unwrap().verifikation.ar_id
    }

    async fn ar(&self, id: i64) -> Rakenskapsar {
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?").bind(id).fetch_one(self.db.pool()).await.unwrap()
    }
}

async fn resultatrapport_jamford(db: &Db, ar: &Rakenskapsar) -> grundbok_core::Result<ResultatRapport> {
    resultatrapport_period(db, ar, Period::inom(ar, None, None)?, true).await
}

async fn balansrapport_jamford(db: &Db, ar: &Rakenskapsar) -> grundbok_core::Result<BalansRapport> {
    balansrapport_period(db, ar, Period::inom(ar, None, None)?, true).await
}

/// (konto, i år, förra året)
fn rader(r: &[RapportRad]) -> Vec<(u16, i64, Option<i64>)> {
    r.iter().map(|r| (r.konto, r.ore.raw(), r.foregaende.map(|o| o.raw()))).collect()
}

#[tokio::test]
async fn jamforelsen_har_konton_fran_bada_aren() {
    let m = miljo().await;
    let forra = m.bokfor("2024-03-01", &[(1910, 100_000), (3004, -100_000)]).await;
    m.bokfor("2024-04-01", &[(5410, 30_000), (1250, -30_000)]).await;
    let i_ar = m.bokfor("2025-03-01", &[(1910, 150_000), (3004, -150_000)]).await;
    m.bokfor("2025-04-01", &[(6110, 20_000), (1910, -20_000)]).await;
    m.bokfor("2025-04-02", &[(1250, 30_000), (1910, -30_000)]).await;

    // Första året har inget att jämföra med och är som förut
    let ensamt = serde_json::to_value(resultatrapport_jamford(&m.db, &m.ar(forra).await).await.unwrap()).unwrap();
    assert_eq!(ensamt, serde_json::to_value(resultatrapport(&m.db, &m.ar(forra).await).await.unwrap()).unwrap());
    assert!(!ensamt.to_string().contains("foregaende"));

    for stangt in [false, true] {
        if stangt {
            bokslut::arsavslut(&m.db, &m.ctx, forra).await.unwrap();
        }
        let ar = m.ar(i_ar).await;
        let r = resultatrapport_jamford(&m.db, &ar).await.unwrap();
        assert_eq!(rader(&r.intakter), [(3004, 150_000, Some(100_000))]);
        assert_eq!(rader(&r.kostnader), [(5410, 0, Some(30_000)), (6110, 20_000, Some(0))]);
        assert!(r.kostnader.iter().all(|k| !k.namn.is_empty()));
        let f = r.foregaende.unwrap();
        assert_eq!((f.ar.id, f.ar.annan_langd), (forra, false), "2024 är skottår men lika långt");
        assert_eq!([f.summa_intakter, f.summa_kostnader, f.resultat].map(|o| o.raw()), [100_000, 30_000, 70_000]);
        assert_eq!([r.summa_intakter, r.summa_kostnader, r.resultat].map(|o| o.raw()), [150_000, 20_000, 130_000]);

        let b = balansrapport_jamford(&m.db, &ar).await.unwrap();
        assert_eq!(rader(&b.tillgangar), [(1250, 0, Some(-30_000)), (1910, 200_000, Some(100_000))]);
        let f = b.foregaende.unwrap();
        let ensam = balansrapport(&m.db, &m.ar(forra).await).await.unwrap();
        assert_eq!(f.summa_tillgangar, ensam.summa_tillgangar);
        assert_eq!(f.summa_ek_skulder, ensam.summa_ek_skulder);
        // Resultatet ligger på eget kapital först efter årsavslutet
        assert_eq!((f.summa_tillgangar - f.summa_ek_skulder).raw(), if stangt { 0 } else { 70_000 });
        let summa: i64 = b.eget_kapital_och_skulder.iter().filter_map(|r| r.foregaende).map(|o| o.raw()).sum();
        assert_eq!(summa, f.summa_ek_skulder.raw());
    }
}

#[tokio::test]
async fn olika_langa_ar_marks_ut() {
    let m = miljo().await;
    let dag = |y, man, d| NaiveDate::from_ymd_opt(y, man, d).unwrap();
    foretag::satt_forsta_rakenskapsar(&m.db, &m.ctx, dag(2024, 5, 17), dag(2024, 12, 31)).await.unwrap();
    m.bokfor("2024-06-01", &[(1910, 1_000), (3004, -1_000)]).await;
    let ar = m.bokfor("2025-06-01", &[(1910, 1_000), (3004, -1_000)]).await;
    let nasta = m.bokfor("2026-06-01", &[(1910, 1_000), (3004, -1_000)]).await;
    let f = resultatrapport_jamford(&m.db, &m.ar(ar).await).await.unwrap().foregaende.unwrap();
    assert_eq!((f.ar.start.as_str(), f.ar.annan_langd), ("2024-05-17", true));
    assert!(!resultatrapport_jamford(&m.db, &m.ar(nasta).await).await.unwrap().foregaende.unwrap().ar.annan_langd);
}

#[tokio::test]
async fn perioderna_blir_tillsammans_hela_aret() {
    let m = miljo().await;
    let dag = |y, man, d| NaiveDate::from_ymd_opt(y, man, d).unwrap();
    let forra = m.bokfor("2024-02-29", &[(1910, 7_000), (3004, -7_000)]).await;
    m.bokfor("2024-03-01", &[(1910, 500), (3004, -500)]).await;
    let mut id = 0;
    for (datum, ore) in [("2025-01-31", 1_000), ("2025-02-01", 2_000), ("2025-02-28", 4_000), ("2025-03-01", 8_000), ("2025-12-31", 16_000)] {
        id = m.bokfor(datum, &[(1910, ore), (3004, -ore)]).await;
    }
    bokslut::arsavslut(&m.db, &m.ctx, forra).await.unwrap();
    bokslut::arsavslut(&m.db, &m.ctx, id).await.unwrap();
    let ar = m.ar(id).await;

    let mut summa = 0;
    for man in 1..=12 {
        let slut = dag(2025, man, 1) + chrono::Months::new(1) - chrono::Duration::days(1);
        let p = Period::inom(&ar, Some(dag(2025, man, 1)), Some(slut)).unwrap();
        summa += resultatrapport_period(&m.db, &ar, p, false).await.unwrap().resultat.raw();
        // Varje balansräkning går ihop. Per årets sista dag är resultatet redan bokfört på eget kapital.
        let b = balansrapport_period(&m.db, &ar, p, false).await.unwrap();
        let ej_bokfort = if man == 12 { 0 } else { b.beraknat_resultat.raw() };
        assert_eq!(b.summa_tillgangar.raw(), b.summa_ek_skulder.raw() + ej_bokfort, "{man}");
    }
    assert_eq!(summa, resultatrapport(&m.db, &ar).await.unwrap().resultat.raw());
    assert_eq!(summa, 31_000);

    let feb = Period::inom(&ar, Some(dag(2025, 2, 1)), Some(dag(2025, 2, 28))).unwrap();
    let r = resultatrapport_period(&m.db, &ar, feb, true).await.unwrap();
    let f = r.foregaende.unwrap();
    assert_eq!((r.resultat.raw(), f.resultat.raw()), (6_000, 7_000));
    assert_eq!((f.ar.start.as_str(), f.ar.slut.as_str(), f.ar.annan_langd), ("2024-02-01", "2024-02-29", false));
    let b = balansrapport_period(&m.db, &ar, feb, true).await.unwrap();
    assert_eq!((b.summa_tillgangar.raw(), b.beraknat_resultat.raw()), (14_500, 7_000));
    assert_eq!(b.foregaende.unwrap().summa_tillgangar.raw(), 7_000);

    let h = huvudbok(&m.db, &ar, Some(1910), feb).await.unwrap();
    assert_eq!((h[0].ingaende.raw(), h[0].utgaende.raw(), h[0].poster.len()), (8_500, 14_500, 2));
    // Utan rörelser i perioden visas saldot ändå
    let april = Period::inom(&ar, Some(dag(2025, 4, 1)), Some(dag(2025, 4, 30))).unwrap();
    let h = huvudbok(&m.db, &ar, None, april).await.unwrap();
    let saldon: Vec<_> = h.iter().map(|k| (k.konto, k.ingaende.raw(), k.utgaende.raw(), k.poster.len())).collect();
    assert_eq!(saldon, [(1910, 22_500, 22_500, 0), (2010, -7_500, -7_500, 0), (3004, -15_000, -15_000, 0)]);

    for (fran, tom, fel) in [
        (dag(2024, 12, 31), dag(2025, 1, 31), "inte inom räkenskapsåret 2025-01-01 – 2025-12-31"),
        (dag(2025, 12, 1), dag(2026, 1, 1), "inte inom räkenskapsåret"),
        (dag(2025, 3, 1), dag(2025, 2, 1), "är efter den sista"),
    ] {
        let svar = Period::inom(&ar, Some(fran), Some(tom)).unwrap_err().to_string();
        assert!(svar.contains(fel), "{svar}");
    }
}

#[tokio::test]
async fn period_utan_motsvarighet_i_forra_aret_jamfors_inte() {
    let m = miljo().await;
    let dag = |y, man, d| NaiveDate::from_ymd_opt(y, man, d).unwrap();
    foretag::satt_forsta_rakenskapsar(&m.db, &m.ctx, dag(2024, 5, 17), dag(2024, 12, 31)).await.unwrap();
    m.bokfor("2024-06-01", &[(1910, 1_000), (3004, -1_000)]).await;
    let id = m.bokfor("2025-06-01", &[(1910, 1_000), (3004, -1_000)]).await;
    let ar = m.ar(id).await;
    for (man, finns) in [(5, false), (6, true)] {
        let p = Period::inom(&ar, Some(dag(2025, man, 1)), Some(dag(2025, man, 30))).unwrap();
        assert_eq!(resultatrapport_period(&m.db, &ar, p, true).await.unwrap().foregaende.is_some(), finns, "{man}");
    }
}

/// Belopp som det står i PDF:en, med vanliga mellanslag.
fn kr(ore: Ore) -> String {
    format!("({})", ore.kr().replace('\u{a0}', " "))
}

/// PDF:ens text som Latin-1. Strömmarna är inte komprimerade.
fn text(pdf: &[u8]) -> String {
    pdf.iter().map(|&b| char::from(b)).collect()
}

#[tokio::test]
async fn rapporterna_som_pdf_har_sidhuvud_pa_varje_sida_och_alla_belopp() {
    let m = miljo().await;
    m.bokfor("2024-03-01", &[(1910, 100_000), (3004, -100_000)]).await;
    let mut id = 0;
    for i in 1..=120 {
        id = m.bokfor(&format!("2025-03-{:02}", i % 28 + 1), &[(1910, 100 + i), (3004, -100 - i)]).await;
    }
    let ar = m.ar(id).await;
    let foretag = foretag::hamta_foretag(&m.db, m.ctx.id()).await.unwrap();
    let utskriven = NaiveDate::from_ymd_opt(2026, 1, 15).unwrap();
    let mars = Period::inom(&ar, NaiveDate::from_ymd_opt(2025, 3, 1), NaiveDate::from_ymd_opt(2025, 3, 31)).unwrap();

    let konton = huvudbok(&m.db, &ar, None, mars).await.unwrap();
    let t = text(&pdf::huvudbok_pdf(&foretag, &konton, mars, utskriven).unwrap());
    let sidor = t.matches("/Type /Page ").count();
    assert!(sidor > 3, "{sidor} sidor");
    for sidhuvud in ["(Huvudbok)", "(P\u{e5}hittad Firma)", "(2025-03-01 \u{96} 2025-03-31)", "(Utskriven 2026-01-15)", "(Saldo)", &format!(" av {sidor})")] {
        assert_eq!(t.matches(sidhuvud).count(), sidor, "{sidhuvud}");
    }
    assert!(t.contains("forts\u{e4}ttning)"));
    for k in &konton {
        for p in &k.poster {
            assert!(t.contains(&kr(p.saldo)), "{}", p.saldo.kr());
        }
    }

    let r = resultatrapport_period(&m.db, &ar, mars, true).await.unwrap();
    let t = text(&pdf::resultatrapport_pdf(&foretag, &r, mars, utskriven).unwrap());
    for ord in ["(2024)", "(Skillnad)", &kr(r.resultat), "(1 000,00)", "(Sida 1 av 1)"] {
        assert!(t.contains(ord), "{ord}");
    }
    let b = balansrapport_period(&m.db, &ar, mars, false).await.unwrap();
    let t = text(&pdf::balansrapport_pdf(&foretag, &b, mars, utskriven).unwrap());
    for ord in ["(Per 2025-03-31)", "(Kronor)", &kr(b.summa_tillgangar), "inte bokf\u{f6}rt p\u{e5} eget kapital"] {
        assert!(t.contains(ord), "{ord}");
    }
}
