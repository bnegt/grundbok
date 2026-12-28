//! Resultat- och balansräkning med jämförelse mot förra året, med påhittade uppgifter.

use chrono::NaiveDate;
use grundbok_core::foretag::{self, NyttForetag, Rakenskapsar};
use grundbok_core::rapporter::{balansrapport, balansrapport_jamford, resultatrapport, resultatrapport_jamford, RapportRad};
use grundbok_core::tjanst::{self, NyRad, NyVerifikation};
use grundbok_core::{bokslut, Actor, Bolagsform, Db, ForetagCtx, Metod, Ore};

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
