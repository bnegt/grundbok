//! Aktiebolagets steg runt årsavslutet, med påhittade uppgifter.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use grundbok_core::foretag::{self, NyttForetag, Rakenskapsar};
use grundbok_core::tjanst::{self, NyRad, NyVerifikation};
use grundbok_core::{ab, ab_bokslut, bokslut, ink2, pdf, Actor, Bolagsform, Db, ForetagCtx, Metod, Ore};

struct Miljo {
    db: Db,
    ctx: ForetagCtx,
}

async fn miljo() -> Miljo {
    miljo_med_ar_fran(1).await
}

async fn miljo_med_ar_fran(manad: u32) -> Miljo {
    let db = Db::connect_memory().await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "eva", "Eva Test", "eva@example.se", "hemligt123").await.unwrap();
    let nytt = NyttForetag {
        namn: "Bokslutsbolaget AB".into(),
        orgnr: "559222-3344".into(),
        form: Bolagsform::Ab,
        metod: Metod::Faktura,
        momsregistrerad: false,
        momsperiod: None,
        ar_borjar: Some(manad as _),
    };
    let f = foretag::skapa_foretag(&db, uid, nytt).await.unwrap();
    let ctx = ForetagCtx::new(f.id, Actor::new(uid, "eva", "test"));
    Miljo { db, ctx }
}

impl Miljo {
    /// Bokför i kronor den 1 maj och ger räkenskapsåret.
    async fn bokfor(&self, ar: i32, rader: &[(u16, i64)]) -> Rakenskapsar {
        let ny = NyVerifikation {
            datum: NaiveDate::from_ymd_opt(ar, 5, 1).unwrap(),
            text: "Prov".into(),
            motpart: "Prov".into(),
            hanvisning: String::new(),
            kalla: "manuell".into(),
            rader: rader.iter().map(|&(konto, kr)| NyRad { konto, ore: Ore(kr * 100) }).collect(),
            rattar_id: None,
            i_last_period: false,
        };
        let v = tjanst::bokfor(&self.db, &self.ctx, &ny).await.unwrap();
        self.ar(v.verifikation.ar_id).await
    }

    /// Lägger upp kontot om det inte finns.
    async fn konto(&self, nummer: u16) {
        sqlx::query("INSERT OR IGNORE INTO konto (nummer, namn, egen) VALUES (?, 'Prov', 0)")
            .bind(nummer)
            .execute(self.db.pool())
            .await
            .unwrap();
    }

    /// Bokför i ören den 1 maj, med resten på banken.
    async fn bokfor_med_bank(&self, ar: i32, mut rader: Vec<NyRad>) -> Rakenskapsar {
        let rest: i64 = rader.iter().map(|r| r.ore.raw()).sum();
        rader.push(NyRad { konto: 1930, ore: Ore(-rest) });
        let ny = NyVerifikation {
            datum: NaiveDate::from_ymd_opt(ar, 5, 1).unwrap(),
            text: "Prov".into(),
            motpart: "Prov".into(),
            hanvisning: String::new(),
            kalla: "manuell".into(),
            rader,
            rattar_id: None,
            i_last_period: false,
        };
        let v = tjanst::bokfor(&self.db, &self.ctx, &ny).await.unwrap();
        self.ar(v.verifikation.ar_id).await
    }

    async fn ar(&self, id: i64) -> Rakenskapsar {
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?").bind(id).fetch_one(self.db.pool()).await.unwrap()
    }

    async fn ink2(&self, ar: &Rakenskapsar) -> ink2::Ink2Underlag {
        ink2::berakna(&self.db, &self.ar(ar.id).await).await.unwrap()
    }

    async fn justera(&self, ar: &Rakenskapsar, belopp: &[(&str, Option<i64>)]) -> grundbok_core::Result<ink2::Ink2Underlag> {
        let belopp: BTreeMap<String, Option<i64>> = belopp.iter().map(|(p, kr)| (p.to_string(), *kr)).collect();
        ab_bokslut::spara_justeringar(&self.db, &self.ctx, ar.id, &belopp).await
    }

    async fn saldo(&self, ar: &Rakenskapsar, konto: u16) -> i64 {
        tjanst::utgaende(&self.db, ar).await.unwrap().get(&konto).map_or(0, |o| o.raw() / 100)
    }
}

fn rad<'a>(u: &'a ink2::Ink2Underlag, punkt: &str) -> &'a ink2::Skattejustering {
    u.justeringar.iter().find(|r| r.punkt == punkt).unwrap()
}

#[tokio::test]
async fn fonder_foljs_per_ar_och_maste_aterforas_efter_sex_ar() {
    let m = miljo().await;
    let vinst = [(1930, 100_000), (3004, -100_000)];
    let mut aren = Vec::new();
    for ar in 2020..=2026 {
        aren.push(m.bokfor(ar, &vinst).await);
    }
    let (ar20, ar25, ar26) = (&aren[0], &aren[5], &aren[6]);
    ab::bokfor_periodiseringsfond(&m.db, &m.ctx, ar20, Ore(1_000_000)).await.unwrap();
    ab::bokfor_periodiseringsfond(&m.db, &m.ctx, ar25, Ore(500_000)).await.unwrap();

    let fonder = |ar| ab_bokslut::periodiseringsfonder(&m.db, ar);
    assert!(fonder(ar25).await.unwrap().iter().all(|f| !f.maste_aterforas));
    let f: Vec<_> = fonder(ar26).await.unwrap().into_iter().map(|f| (f.konto, f.avsatt_ar, f.belopp.raw() / 100, f.maste_aterforas)).collect();
    assert_eq!(f, [(2120, Some(2020), 10_000, true), (2125, Some(2025), 5_000, false)]);
    let hinder = bokslut::arsavslut_hinder(&m.db, m.ctx.id(), ar26.id).await.unwrap().join(" ");
    assert!(hinder.contains("Periodiseringsfonden från 2020"), "{hinder}");

    // Schablonintäkt på 15 000 kr med 2,55 % (2026)
    assert_eq!(rad(&m.ink2(ar26).await, "4.6a").kronor, 383);

    let aterfor = |kr: i64, konto| ab::aterfor_periodiseringsfond(&m.db, &m.ctx, ar26, Ore(kr * 100), konto);
    assert!(aterfor(5_001, Some(2125)).await.is_err());
    aterfor(1_000, Some(2125)).await.unwrap();
    // Utan konto tas den äldsta först
    let v = aterfor(11_000, None).await.unwrap();
    let rader: Vec<_> = v.rader.iter().map(|r| (r.konto_id, r.ore / 100)).collect();
    assert_eq!(rader, [(2120, 10_000), (2125, 1_000), (8819, -11_000)]);
    assert!(aterfor(3_001, None).await.is_err());
    assert_eq!(m.saldo(ar26, 2125).await, -3_000);
    // Fonden från 2020 räknas upp med 4 %, den från 2025 inte
    let u = m.ink2(ar26).await;
    assert_eq!((rad(&u, "4.6d").kronor, u.varningar.len()), (400, 0));
    let hinder = bokslut::arsavslut_hinder(&m.db, m.ctx.id(), ar26.id).await.unwrap().join(" ");
    assert!(!hinder.contains("Periodiseringsfond"), "{hinder}");
}

#[tokio::test]
async fn underskott_och_justeringar_raknas_in_i_skatten() {
    let m = miljo().await;
    let ar23 = m.bokfor(2023, &[(5410, 30_000), (1930, -30_000)]).await;
    let ar24 = m.bokfor(2024, &[(1930, 10_000), (3004, -10_000)]).await;
    let ar25 = m.bokfor(2025, &[(1930, 100_005), (3004, -100_005)]).await;
    assert_eq!(m.ink2(&ar23).await.underskott_kvar_kr, 30_000);
    assert_eq!(m.ink2(&ar24).await.underskott_kvar_kr, 20_000);
    let u = m.ink2(&ar25).await;
    assert_eq!((u.skattemassigt_resultat_kr, u.skatteunderlag_kr, u.beraknad_bolagsskatt_kr), (80_005, 80_000, 16_480));

    // Underskott från åren innan bokföringen började
    m.justera(&ar23, &[("4.14a", Some(5_000))]).await.unwrap();
    assert_eq!(rad(&m.ink2(&ar25).await, "4.14a").kronor, 25_000);
    let u = m.justera(&ar25, &[("4.5b", Some(10_000)), ("4.3c", Some(2_000))]).await.unwrap();
    assert_eq!(u.skattemassigt_resultat_kr, 100_005 - 25_000 - 10_000 + 2_000);
    assert_eq!((rad(&u, "4.3c").sparat, rad(&u, "4.3c").beraknat_kr), (true, 0));
    let u = m.justera(&ar25, &[("4.5b", None)]).await.unwrap();
    assert_eq!(u.skattemassigt_resultat_kr, 77_005, "bara den punkten återställs");

    assert!(m.justera(&ar25, &[("4.3a", Some(1))]).await.is_err(), "skatten räknas ur bokföringen");
    assert!(m.justera(&ar25, &[("9.9", Some(1))]).await.is_err());
    assert!(m.justera(&ar25, &[("4.5b", Some(-1))]).await.is_err());
}

#[tokio::test]
async fn bolagsskatten_kan_tas_bort_och_raknas_om() {
    let m = miljo().await;
    let ar = m.bokfor(2024, &[(1930, 100_000), (3004, -100_000)]).await;
    m.bokfor(2024, &[(2518, 15_000), (1930, -15_000)]).await;
    let bokfor = || ab::bokfor_bolagsskatt(&m.db, &m.ctx, &ar, None);
    let ta_bort = || ab_bokslut::ta_bort_bolagsskatt(&m.db, &m.ctx, ar.id);
    assert!(ta_bort().await.is_err(), "inget är bokfört");
    bokfor().await.unwrap();
    assert!(bokfor().await.unwrap_err().to_string().contains("redan bokförd"));
    ab::avrakna_fskatt(&m.db, &m.ctx, &ar).await.unwrap();
    assert_eq!((m.saldo(&ar, 2510).await, m.saldo(&ar, 2518).await), (-5_600, 0));

    m.bokfor(2024, &[(5410, 20_000), (1930, -20_000)]).await;
    assert_eq!(ta_bort().await.unwrap().len(), 2, "avräkningen vänds också");
    for (konto, kr) in [(8910, 0), (2510, 0), (2512, 0), (2518, 15_000)] {
        assert_eq!(m.saldo(&ar, konto).await, kr, "{konto}");
    }
    let v = bokfor().await.unwrap();
    assert_eq!(v.rader[0].ore, 1_648_000);
    ab::avrakna_fskatt(&m.db, &m.ctx, &ar).await.unwrap();
    assert_eq!(m.saldo(&ar, 2510).await, -1_480);
}

#[tokio::test]
async fn genomgangen_och_protokollet() {
    let m = miljo().await;
    let ar = m.bokfor(2024, &[(1910, 100_000), (3004, -100_000)]).await;
    let mut klara: Vec<String> = ab_bokslut::GENOMGANG.iter().map(|(id, _)| id.to_string()).collect();
    let sista = klara.pop().unwrap();
    let spara = |klara: Vec<String>| {
        let (m, id) = (&m, ar.id);
        async move { ab_bokslut::spara_genomgang(&m.db, &m.ctx, id, &klara).await }
    };
    assert!(spara(klara.clone()).await.unwrap_err().to_string().contains(&sista));
    assert!(ab_bokslut::genomgang(&m.ar(ar.id).await).is_none());
    klara.push(sista);
    spara(klara.clone()).await.unwrap();
    let g = ab_bokslut::genomgang(&m.ar(ar.id).await).unwrap();
    assert!(g.av == "eva" && g.tid.ends_with('Z'), "{g:?}");

    let protokoll = async || ab_bokslut::stammoprotokoll(&m.db, &m.ar(ar.id).await).await.unwrap();
    let p = protokoll().await;
    assert_eq!((p.datum, p.till_forfogande_kr), (None, 100_000));
    bokslut::arsavslut(&m.db, &m.ctx, ar.id).await.unwrap();
    assert!(spara(klara).await.is_err(), "året är avslutat");
    assert!(ab_bokslut::ta_bort_bolagsskatt(&m.db, &m.ctx, ar.id).await.is_err());

    let stamma = NaiveDate::from_ymd_opt(2025, 5, 20).unwrap();
    let v = ab::bokfor_vinstdisposition(&m.db, &m.ctx, stamma, None, Ore(4_000_000), "Eva Test", "Bo Prov").await.unwrap();
    let p = protokoll().await;
    assert_eq!((p.datum.as_deref(), p.ordforande.as_deref()), (Some("2025-05-20"), Some("Eva Test")));
    assert_eq!((p.till_forfogande_kr, p.utdelning_kr), (100_000, 40_000));
    let fil = pdf::stammoprotokoll_pdf(&p);
    let text = String::from_utf8_lossy(&fil);
    assert!(text.contains("Bo Prov") && text.contains("40 000,00 kr"));
    if let Ok(mapp) = std::env::var("PDF_UT") {
        std::fs::write(format!("{mapp}/protokoll.pdf"), &fil).unwrap();
    }

    // Rättas beslutet gäller det inte längre
    tjanst::ratta(&m.db, &m.ctx, v.verifikation.id, Some(stamma), None, None).await.unwrap();
    assert_eq!(protokoll().await.datum, None);
}

fn ruta<'a>(poster: &'a [ink2::Ink2Post], nr: &str) -> Option<&'a ink2::Ink2Post> {
    poster.iter().find(|p| p.ruta == nr)
}

#[tokio::test]
async fn ink2r_har_blankettens_rutor_och_gar_ihop_efter_avrundning() {
    let m = miljo().await;
    let konton = [1088, 1220, 1310, 1460, 1510, 1630, 1790, 2081, 2350, 2440, 2893, 2990, 3001, 3900, 4010, 4910, 5010, 7010];
    for konto in konton.into_iter().chain([7830, 7960, 8010, 8113, 8310, 8410, 8850, 8910]) {
        m.konto(konto).await;
    }
    // Varje belopp har ören som avrundas, så att summan av rutorna annars hamnar fel
    let rader: Vec<NyRad> = [
        (1088, 100_050), (1220, 200_050), (1310, 300_050), (1460, 50_050), (1510, 120_049), (1630, 7_050), (1790, 3_050),
        (2081, -2_500_000), (2350, -150_050), (2440, -40_050), (2893, -10_049), (2990, -5_050),
        (3001, -900_050), (3900, -1_050), (4010, 200_050), (4910, 10_050), (5010, 90_050), (7010, 250_050), (7830, 40_049),
        (7960, 2_050), (8010, -30_050), (8113, 4_050), (8310, -1_049), (8410, 3_050), (8850, 20_050), (8910, 25_050),
    ]
    .into_iter()
    .map(|(konto, ore)| NyRad { konto, ore: Ore(ore) })
    .collect();
    let ar = m.bokfor_med_bank(2025, rader).await;

    let u = m.ink2(&ar).await;
    assert_eq!(u.varningar, Vec::<String>::new());
    let nr = |p: &[ink2::Ink2Post]| p.iter().map(|p| p.ruta.clone()).collect::<Vec<_>>();
    assert_eq!(nr(&u.tillgangar), ["2.2", "2.4", "2.7", "2.15", "2.19", "2.21", "2.23", "2.26"]);
    assert_eq!(nr(&u.eget_kapital_och_skulder), ["2.27", "2.28", "2.37", "2.45", "2.48", "2.50"]);
    assert_eq!(
        nr(&u.resultat),
        ["3.1", "3.4", "3.5", "3.6", "3.7", "3.8", "3.9", "3.11", "3.12", "3.14", "3.16", "3.18", "3.23", "3.25"]
    );
    let kod = |r: &str| ruta(&u.resultat, r).unwrap().kod.unwrap();
    assert_eq!([kod("3.1"), kod("3.12"), kod("3.14"), kod("3.23")], [7410, 7414, 7530, 7526]);
    assert!(ruta(&u.resultat, "3.14").unwrap().kronor < 0);

    let summa = |p: &[ink2::Ink2Post]| p.iter().map(|p| p.kronor).sum::<i64>();
    assert_eq!(summa(&u.tillgangar), summa(&u.eget_kapital_och_skulder));
    let kostnad = [7511, 7512, 7513, 7514, 7515, 7517, 7522, 7528];
    let resultat: i64 =
        u.resultat.iter().map(|p| if kostnad.contains(&p.kod.unwrap()) { -p.kronor } else { p.kronor }).sum();
    assert_eq!(resultat, u.bokfort_resultat_fore_skatt_kr - u.bokford_skatt_kr);

    // Rutorna är desamma när resultatet är överfört till 2099
    let kvar: i64 = tjanst::rorelser(&m.db, ar.id, None, None, false).await.unwrap().range(3000..).map(|(_, o)| o.raw()).sum();
    let avslut = NyVerifikation {
        datum: NaiveDate::from_ymd_opt(2025, 12, 31).unwrap(),
        text: "Årets resultat".into(),
        motpart: "Årsavslut".into(),
        hanvisning: String::new(),
        kalla: "arsavslut".into(),
        rader: vec![NyRad { konto: 8999, ore: Ore(-kvar) }, NyRad { konto: 2099, ore: Ore(kvar) }],
        rattar_id: None,
        i_last_period: false,
    };
    tjanst::bokfor(&m.db, &m.ctx, &avslut).await.unwrap();
    let efter = m.ink2(&ar).await;
    assert_eq!(serde_json::to_value(&efter).unwrap(), serde_json::to_value(&u).unwrap());
}

#[tokio::test]
async fn konton_utan_ruta_i_ink2r_ger_en_varning() {
    let m = miljo().await;
    m.konto(4800).await;
    m.konto(2860).await;
    let ar = m.bokfor(2025, &[(1930, 7_000), (4800, 1_000), (2860, -2_000), (3001, -6_000)]).await;
    let u = m.ink2(&ar).await;
    assert_eq!(u.varningar.len(), 2, "{:?}", u.varningar);
    assert!(u.varningar[0].contains("2860") && u.varningar[1].contains("4800"), "{:?}", u.varningar);
    assert_eq!(u.skattemassigt_resultat_kr, 5_000);
}

#[tokio::test]
async fn hela_kontoplanen_for_aktiebolag_har_rutor_i_ink2r() {
    use grundbok_core::ink2_rutor::{hitta, EGET_KAPITAL_OCH_SKULDER, RESULTAT, TILLGANGAR};
    let m = miljo().await;
    let konton: Vec<(i64,)> = sqlx::query_as("SELECT nummer FROM konto WHERE nummer < 8990").fetch_all(m.db.pool()).await.unwrap();
    assert!(konton.len() > 50);
    let saknas: Vec<i64> = konton
        .into_iter()
        .map(|(k,)| k)
        // Enskild firma och handelsbolag
        .filter(|k| !(2010..2050).contains(k))
        .filter(|&k| {
            let tabell = if k < 2000 { TILLGANGAR } else if k < 3000 { EGET_KAPITAL_OCH_SKULDER } else { RESULTAT };
            hitta(tabell, k as u16, 100).is_none()
        })
        .collect();
    assert_eq!(saknas, Vec::<i64>::new());
}

mod blankett {
    use super::*;
    use grundbok_core::ink2_blankett::{self, Blankett, BlankettRad};
    use serde_json::{json, Value};

    async fn hamta(m: &Miljo, ar: &Rakenskapsar) -> Blankett {
        ink2_blankett::berakna(&m.db, &m.ar(ar.id).await).await.unwrap()
    }

    async fn spara(m: &Miljo, ar: &Rakenskapsar, uppgifter: Value) -> grundbok_core::Result<Blankett> {
        let uppgifter: BTreeMap<String, Option<Value>> = serde_json::from_value(uppgifter).unwrap();
        ink2_blankett::spara(&m.db, &m.ctx, ar.id, &uppgifter).await
    }

    fn kr(rader: &[BlankettRad], ruta: &str) -> Vec<Option<i64>> {
        rader.iter().filter(|r| r.ruta == ruta).map(|r| r.kronor).collect()
    }

    fn med_kod(rader: &[BlankettRad], kod: u16) -> &BlankettRad {
        rader.iter().find(|r| r.kod == kod).unwrap()
    }

    #[tokio::test]
    async fn vinst_forlust_och_underskott_flyttas_mellan_sidorna() {
        let m = miljo().await;
        // Förlust 2024 på 30 000 kr, vinst 2025 på 100 000 kr
        let ar24 = m.bokfor(2024, &[(5010, 30_000), (1930, -30_000)]).await;
        let ar25 = m.bokfor(2025, &[(1930, 100_000), (3004, -100_000)]).await;

        let b = hamta(&m, &ar24).await;
        assert_eq!([kr(&b.resultat, "3.26"), kr(&b.resultat, "3.27")], [[None], [Some(30_000)]]);
        assert_eq!([kr(&b.justeringar, "4.1"), kr(&b.justeringar, "4.2")], [[None], [Some(30_000)]]);
        assert_eq!([kr(&b.justeringar, "4.15"), kr(&b.justeringar, "4.16")], [[None], [Some(30_000)]]);
        assert_eq!([kr(&b.huvudblankett, "1.1"), kr(&b.huvudblankett, "1.2")], [[None], [Some(30_000)]]);

        let b = hamta(&m, &ar25).await;
        assert_eq!([kr(&b.resultat, "3.26"), kr(&b.justeringar, "4.1")], [[Some(100_000)], [Some(100_000)]]);
        assert_eq!(kr(&b.justeringar, "4.14a"), [Some(30_000)]);
        assert_eq!([kr(&b.justeringar, "4.15"), kr(&b.huvudblankett, "1.1")], [[Some(70_000)], [Some(70_000)]]);
        assert_eq!(kr(&b.huvudblankett, "1.2"), [None]);
        assert_eq!(med_kod(&b.resultat, 7410).konton, [3004]);
    }

    #[tokio::test]
    async fn alla_rutor_finns_en_gang_med_egen_faltkod() {
        let m = miljo().await;
        let ar = m.bokfor(2025, &[(1930, 1_000), (3004, -1_000)]).await;
        let b = hamta(&m, &ar).await;
        let delar = [&b.huvudblankett, &b.tillgangar, &b.eget_kapital_och_skulder, &b.resultat, &b.justeringar, &b.ovriga_uppgifter];
        let koder: Vec<u16> = delar.iter().flat_map(|d| d.iter().map(|r| r.kod)).collect();
        let unika: std::collections::BTreeSet<u16> = koder.iter().copied().collect();
        assert_eq!(koder.len(), unika.len());
        // 18 på sidan 1, 50 i balansräkningen, 34 i resultaträkningen, 38 justeringar och 6 övriga uppgifter
        assert_eq!(delar.map(|d| d.len()), [18, 26, 24, 34, 38, 6]);
    }

    #[tokio::test]
    async fn uppgifter_for_hand_sparas_aven_nar_aret_ar_avslutat() {
        let m = miljo().await;
        let ar = m.bokfor(2025, &[(1930, 1_000), (3004, -1_000)]).await;
        for fel in [json!({ "1.1": 5 }), json!({ "9.9": null }), json!({ "1.8": -1 }), json!({ "1.8": 1.5 }), json!({ "revision": "kanske" }), json!({ "varuinkop": "3.7" })] {
            assert!(spara(&m, &ar, fel.clone()).await.is_err(), "{fel}");
        }
        let mut tx = m.db.begin_handelse(&m.ctx, "prov").await.unwrap();
        sqlx::query("UPDATE rakenskapsar SET stangt = 1 WHERE id = ?").bind(ar.id).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        let b = spara(&m, &ar, json!({ "1.8": 1_500_000, "4.21": 20, "revision": "nej", "ovriga_upplysningar": true })).await.unwrap();
        assert_eq!([kr(&b.huvudblankett, "1.8"), kr(&b.ovriga_uppgifter, "4.21")], [[Some(1_500_000)], [Some(20)]]);
        assert_eq!(b.fragor.iter().map(|f| f.svar.as_deref()).collect::<Vec<_>>(), [None, Some("nej")]);
        assert!(b.ovriga_upplysningar);

        // null tar bort bara den uppgiften
        let b = spara(&m, &ar, json!({ "1.8": null })).await.unwrap();
        assert_eq!([kr(&b.huvudblankett, "1.8"), kr(&b.ovriga_uppgifter, "4.21")], [[None], [Some(20)]]);
    }

    #[tokio::test]
    async fn varuinkop_foljer_valet_aven_nasta_ar() {
        let m = miljo().await;
        m.konto(4010).await;
        let ar25 = m.bokfor(2025, &[(4010, 1_000), (1930, -1_000)]).await;
        let ar26 = m.bokfor(2026, &[(4010, 2_000), (1930, -2_000)]).await;
        let b = hamta(&m, &ar25).await;
        assert_eq!([kr(&b.resultat, "3.5"), kr(&b.resultat, "3.6")], [[None], [Some(1_000)]]);
        spara(&m, &ar25, json!({ "varuinkop": "3.5" })).await.unwrap();
        for (ar, belopp) in [(&ar25, 1_000), (&ar26, 2_000)] {
            let b = hamta(&m, ar).await;
            assert_eq!([kr(&b.resultat, "3.5"), kr(&b.resultat, "3.6")], [[Some(belopp)], [None]]);
        }
    }

    #[tokio::test]
    async fn brutet_ar_och_rutor_med_tva_tecken() {
        let m = miljo_med_ar_fran(7).await;
        m.konto(8210).await;
        let ar = m.bokfor(2025, &[(1930, -500), (8210, 500)]).await;
        let b = hamta(&m, &ar).await;
        assert_eq!((med_kod(&b.resultat, 7416).kronor, med_kod(&b.resultat, 7520).kronor), (None, Some(500)));
        assert_eq!((b.start.as_str(), b.slut.as_str()), ("2024-07-01", "2025-06-30"));
    }
}

mod k2 {
    use super::*;
    use grundbok_core::ab_bokslut::stammoprotokoll;
    use grundbok_core::arsbokslut::uppratta_med_anstallda;
    use grundbok_core::k2_ab::{self, K2Arsredovisning, K2Rad, K2Uppgifter, Slag, TidigareAr, Underskrift};
    use grundbok_core::k2_poster::{self, Del, Omfang};
    use grundbok_core::ink2_rutor;

    async fn hamta(m: &Miljo, ar: &Rakenskapsar) -> K2Arsredovisning {
        k2_ab::berakna(&m.db, &m.ar(ar.id).await).await.unwrap()
    }

    /// Allt som krävs utom det som beror på siffrorna.
    fn ifyllt() -> K2Uppgifter {
        let fragor = ["storre", "publikt", "koncern", "filial", "aktieersattning", "konvertibler", "krypto", "byggnader_skatt"];
        K2Uppgifter {
            hinder: fragor.iter().map(|f| (f.to_string(), false)).collect(),
            verksamhet: "Bolaget säljer påhittade tjänster.".into(),
            underskrifter: vec![Underskrift { namn: "Eva Test".into(), roll: "Styrelseledamot".into(), datum: "2026-03-01".into() }],
            ..K2Uppgifter::default()
        }
    }

    async fn sate(m: &Miljo) {
        let mut tx = m.db.begin_handelse(&m.ctx, "prov").await.unwrap();
        sqlx::query("UPDATE foretag SET sate = 'Umeå'").execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    fn rad<'a>(rader: &'a [K2Rad], namn: &str) -> &'a K2Rad {
        rader.iter().find(|r| r.namn == namn).unwrap_or_else(|| panic!("{namn} saknas"))
    }

    fn poster(rader: &[K2Rad]) -> i64 {
        rader.iter().filter(|r| r.slag == Slag::Post).filter_map(|r| r.kronor).sum()
    }

    /// Alla konton K2 har en post för, också dem som står i råvaror eller handelsvaror efter eget val.
    #[test]
    fn varje_konto_har_hogst_en_post_som_passar_ink2r() {
        let mut utan_ruta = Vec::new();
        for nya in [false, true] {
            let tabeller = [k2_poster::RESULTAT.to_vec(), k2_poster::tillgangar(nya), k2_poster::eget_kapital_och_skulder(nya)];
            let ink2 = [ink2_rutor::RESULTAT, ink2_rutor::TILLGANGAR, ink2_rutor::EGET_KAPITAL_OCH_SKULDER];
            for (tabell, rutor) in tabeller.iter().zip(ink2) {
                let mut sedda = std::collections::BTreeSet::new();
                let mut ids = std::collections::BTreeSet::new();
                for d in tabell {
                    let Del::Post(id, _, konton) = d else { continue };
                    assert!(ids.insert(*id), "{id} finns två gånger");
                    for konto in konton.iter().flat_map(|&(a, b)| a..=b) {
                        assert!(sedda.insert(konto), "{konto} har två poster");
                        if ink2_rutor::hitta(rutor, konto, 100).is_none() {
                            utan_ruta.push(konto);
                        }
                    }
                }
                assert!(matches!(tabell.last(), Some(Del::Summa(_, Omfang::Allt))));
            }
        }
        // Kopplingstabellen för INK2 har luckor där K2:s post är given av kontogruppen
        utan_ruta.retain(|k| !matches!(k, 1670 | 2140..=2149 | 2473 | 2860..=2873 | 4921..=4929 | 8812..=8818));
        assert_eq!(utan_ruta, Vec::<u16>::new());
    }

    #[tokio::test]
    async fn poster_summerar_till_bokforingen_aven_med_oren() {
        let m = miljo().await;
        for k in [1220, 1460, 1510, 2081, 2091, 2440, 4010, 5010, 6991, 7990, 8310, 8410] {
            m.konto(k).await;
        }
        let ore = |rader: &[(u16, i64)]| rader.iter().map(|&(konto, o)| NyRad { konto, ore: Ore(o) }).collect::<Vec<_>>();
        m.bokfor_med_bank(2024, ore(&[(2081, -2_500_000), (3004, -10_000_049), (5010, 3_333_333)])).await;
        let ar = m
            .bokfor_med_bank(
                2025,
                ore(&[(1220, 1_000_050), (1460, 300_049), (1510, 700_051), (2440, -400_050), (3004, -9_000_051), (4010, 1_234_550), (5010, 999_950), (6991, 50), (7990, 151), (8310, -50), (8410, 49)]),
            )
            .await;
        let k2 = hamta(&m, &ar).await;
        assert_eq!(poster(&k2.resultat), k2.arets_resultat_kr);
        // 90 000,51 − 12 345,50 − 9 999,50 − 0,50 − 1,51 + 0,50 − 0,49 kronor
        assert_eq!(k2.arets_resultat_kr, 67_654);
        assert_eq!(rad(&k2.resultat, "Årets resultat").kronor, Some(67_654));
        assert_eq!(rad(&k2.ek_och_skulder, "Årets resultat").kronor, Some(67_654));
        assert_eq!((poster(&k2.tillgangar), poster(&k2.ek_och_skulder)), (k2.summa_tillgangar_kr, k2.summa_ek_skulder_kr));
        assert_eq!(k2.summa_tillgangar_kr, k2.summa_ek_skulder_kr);
        // Jämförelsetal på båda räkningarna
        assert_eq!(rad(&k2.resultat, "Nettoomsättning").foregaende_kr, Some(100_000));
        assert_eq!(rad(&k2.ek_och_skulder, "Aktiekapital").foregaende_kr, Some(25_000));
        assert_eq!(rad(&k2.tillgangar, "Kundfordringar").foregaende_kr, Some(0));
        // Inga tomma poster och inga rubriker utan poster
        assert!(!k2.tillgangar.iter().any(|r| r.namn.contains("Goodwill") || r.namn.contains("Finansiella")));
        assert!(!k2.fel.iter().any(|f| f.contains("går inte ihop") || f.contains("ingen post")), "{:?}", k2.fel);
        // Stämmoprotokollet har samma belopp
        assert_eq!(stammoprotokoll(&m.db, &ar).await.unwrap().till_forfogande_kr, k2.disposition.till_forfogande_kr);
    }

    #[tokio::test]
    async fn lydelsen_foljer_rakenskapsaret() {
        let m = miljo().await;
        m.konto(1460).await;
        m.konto(2330).await;
        let rader = [(1460, 10_000), (2330, -10_000)];
        let ar25 = m.bokfor(2025, &rader).await;
        let ar26 = m.bokfor(2026, &rader).await;
        let (g, n) = (hamta(&m, &ar25).await, hamta(&m, &ar26).await);
        assert_eq!((g.fragor.len(), n.fragor.len()), (3, 8));
        rad(&g.tillgangar, "Färdiga varor och handelsvaror");
        rad(&g.ek_och_skulder, "Checkräkningskredit");
        // Jämförelsetalen ställs upp som årets
        assert_eq!(rad(&n.tillgangar, "Handelsvaror").foregaende_kr, Some(10_000));
        assert_eq!(rad(&n.ek_och_skulder, "Kontokredit").kronor, Some(20_000));
    }

    #[tokio::test]
    async fn arsredovisningen_nekas_tills_allt_finns() {
        let m = miljo().await;
        m.konto(1010).await;
        let ar = m.bokfor(2026, &[(1930, 100_000), (3004, -100_000), (7010, 10_000), (1930, -10_000)]).await;
        let k2 = hamta(&m, &ar).await;
        assert_eq!((k2.har_lonekostnader, k2.medelantal_anstallda), (true, None));
        for ord in ["Svara på alla frågor", "säte", "verksamhet", "medelantal_anstallda"] {
            assert!(k2.fel.iter().any(|f| f.contains(ord)), "{ord}: {:?}", k2.fel);
        }
        sate(&m).await;
        let mut u = K2Uppgifter { medelantal_anstallda: Some(2), ..ifyllt() };
        assert_eq!(k2_ab::spara(&m.db, &m.ctx, ar.id, &u).await.unwrap().fel, Vec::<String>::new());

        u.hinder.insert("krypto".into(), true);
        let k2 = k2_ab::spara(&m.db, &m.ctx, ar.id, &u).await.unwrap();
        assert!(k2.fel.len() == 1 && k2.fel[0].contains("får inte använda K2"), "{:?}", k2.fel);
        u.hinder.insert("krypto".into(), false);

        // Utdelningen måste rymmas i fritt eget kapital och motiveras
        u.utdelning_kr = 90_001;
        assert_eq!(k2_ab::spara(&m.db, &m.ctx, ar.id, &u).await.unwrap().fel.len(), 2);
        u.utdelning_kr = 40_000;
        u.yttrande_utdelning = "Utdelningen är försvarlig.".into();
        let k2 = k2_ab::spara(&m.db, &m.ctx, ar.id, &u).await.unwrap();
        assert_eq!((k2.fel.len(), k2.disposition.balanseras_kr), (0, 50_000));
        assert_eq!(stammoprotokoll(&m.db, &m.ar(ar.id).await).await.unwrap().utdelning_kr, 40_000);

        // Ett konto utan post i K2 stoppar
        m.bokfor(2026, &[(1010, 5_000), (1930, -5_000)]).await;
        let k2 = hamta(&m, &ar).await;
        assert!(k2.fel.len() == 1 && k2.fel[0].contains("Konto 1010"), "{:?}", k2.fel);

        for fel in [
            K2Uppgifter { utdelning_kr: -1, ..ifyllt() },
            K2Uppgifter { hinder: [("nej".to_string(), false)].into(), ..ifyllt() },
            K2Uppgifter { nyttjandeperioder: [("kassa_bank".to_string(), "5 år".to_string())].into(), ..ifyllt() },
            K2Uppgifter { datum: "1 mars".into(), ..ifyllt() },
        ] {
            assert!(k2_ab::spara(&m.db, &m.ctx, ar.id, &fel).await.is_err());
        }
    }

    #[tokio::test]
    async fn upprattas_och_lases_nar_den_ar_undertecknad() {
        let m = miljo().await;
        sate(&m).await;
        let ar = m.bokfor(2024, &[(1910, 50_000), (3004, -50_000), (7010, 10_000), (1910, -10_000)]).await;
        let store_dir = tempfile::tempdir().unwrap();
        let store = grundbok_core::FileStore::new(store_dir.path()).unwrap();
        bokslut::arsavslut(&m.db, &m.ctx, ar.id).await.unwrap();
        // Uppgifterna går att spara när året är avslutat
        k2_ab::spara(&m.db, &m.ctx, ar.id, &ifyllt()).await.unwrap();
        let ar = m.ar(ar.id).await;
        let fel = uppratta_med_anstallda(&m.db, &store, &m.ctx, &ar, None, None).await.unwrap_err().to_string();
        assert!(fel.contains("medelantal_anstallda"), "{fel}");
        let sparat = uppratta_med_anstallda(&m.db, &store, &m.ctx, &ar, None, Some(2)).await.unwrap();
        let las = |s: &grundbok_core::arsbokslut::SparatArsbokslut| store.read_verified(&s.pdf, Some(&s.pdf_sha256)).unwrap();
        let fore = las(&sparat);
        assert!(!String::from_utf8_lossy(&fore).contains("UTKAST"));
        // En ändring efteråt rör inte den som redan är upprättad
        k2_ab::spara(&m.db, &m.ctx, ar.id, &K2Uppgifter { handelser: "Nytt kontor.".into(), ..ifyllt() }).await.unwrap();
        assert_eq!(las(&sparat), fore);

        let mut tx = m.db.begin_handelse(&m.ctx, "prov").await.unwrap();
        let uid: i64 = sqlx::query_scalar("INSERT INTO underlag (foretag_id, fil, sha256, filnamn, mime, skapad_av_id) VALUES (?, 'x', 'x', 'x.pdf', 'application/pdf', ?) RETURNING id")
            .bind(m.ctx.id())
            .bind(m.ctx.actor.user_id)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        sqlx::query("UPDATE arsbokslut SET undertecknat_id = ? WHERE id = ?").bind(uid).bind(sparat.id).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        assert!(k2_ab::spara(&m.db, &m.ctx, ar.id, &ifyllt()).await.is_err());
    }

    #[tokio::test]
    async fn flerarsoversikt_med_ar_fore_grundbok() {
        let m = miljo().await;
        let ar23 = m.bokfor(2023, &[(1930, 100_000), (3004, -100_000)]).await;
        let mut tx = m.db.begin_handelse(&m.ctx, "prov").await.unwrap();
        for (konto, kr) in [(1930, 25_000), (2081, -25_000)] {
            sqlx::query("INSERT INTO ingaendebalans (ar_id, konto_id, ore) VALUES (?, ?, ?)").bind(ar23.id).bind(konto).bind(kr * 100).execute(&mut *tx).await.unwrap();
        }
        tx.commit().await.unwrap();
        m.bokfor(2024, &[(1930, 120_000), (3004, -120_000)]).await;
        let ar = m.bokfor(2025, &[(1930, 110_000), (3004, -110_000)]).await;
        let k2 = hamta(&m, &ar).await;
        assert_eq!(k2.flerarsoversikt.iter().map(|r| r.nettoomsattning_kr).collect::<Vec<_>>(), [110_000, 120_000, 100_000]);
        assert!(k2.varningar.iter().any(|v| v.contains("sammanlagt fyra år")));

        let tidigare = |kr| vec![TidigareAr { ar: "2022".into(), nettoomsattning_kr: kr, resultat_efter_fin_kr: 1, soliditet_procent: 40.0 }];
        let k2 = k2_ab::spara(&m.db, &m.ctx, ar.id, &K2Uppgifter { tidigare_ar: tidigare(90_000), ..ifyllt() }).await.unwrap();
        assert_eq!((k2.flerarsoversikt.len(), k2.flerarsoversikt[3].ar.as_str()), (4, "2022"));
        assert!(!k2.fel.iter().any(|f| f.contains("30 %")));
        let k2 = k2_ab::spara(&m.db, &m.ctx, ar.id, &K2Uppgifter { tidigare_ar: tidigare(70_000), ..ifyllt() }).await.unwrap();
        assert!(k2.fel.iter().any(|f| f.contains("30 %")));

        // Första året har jämförelsetal ur den ingående balansen
        let forsta = hamta(&m, &ar23).await;
        assert_eq!(rad(&forsta.ek_och_skulder, "Aktiekapital").foregaende_kr, Some(25_000));
        assert!(forsta.varningar.iter().any(|v| v.contains("3 kap. 5 §")));
    }

    /// Exempel 5 a i vägledningen har 22 % skatt. Här samma räkning med 20,6 %.
    #[tokio::test]
    async fn soliditet_raknar_med_obeskattade_reserver() {
        let m = miljo().await;
        m.konto(2440).await;
        let ar = m.bokfor(2025, &[(1930, 1_000_000), (2091, -305_000), (2150, -70_000), (2440, -625_000)]).await;
        // (305 + 0,794 × 70) / 1 000
        assert_eq!(hamta(&m, &ar).await.flerarsoversikt[0].soliditet_procent, 36.1);
    }

    #[tokio::test]
    async fn forandringar_i_eget_kapital() {
        let m = miljo().await;
        for k in [2082, 2087, 2093, 2097] {
            m.konto(k).await;
        }
        m.bokfor(2024, &[(1930, 100_000), (2081, -100_000)]).await;
        let ar24 = m.bokfor(2024, &[(1930, 75_000), (3004, -75_000)]).await;
        m.bokfor(2025, &[(1930, 130_000), (2081, -100_000), (2097, -30_000)]).await;
        m.bokfor(2025, &[(1930, 5_000), (2093, -5_000)]).await;
        let ar = m.bokfor(2025, &[(5010, 15_000), (1930, -15_000)]).await;
        let k2 = hamta(&m, &ar).await;
        let rader = |k2: &K2Arsredovisning| k2.eget_kapital.rader.iter().map(|(n, b)| (n.clone(), b.clone())).collect::<Vec<_>>();
        assert_eq!(k2.eget_kapital.kolumner, ["Aktiekapital", "Fri överkursfond", "Balanserat resultat", "Årets resultat", "Totalt"]);
        let vantat = |namn: &str, b: [i64; 5]| (namn.to_string(), b.to_vec());
        // Före stämman förs resultatet över i ny räkning
        assert_eq!(
            rader(&k2),
            [
                vantat("Belopp vid årets ingång", [100_000, 0, 0, 75_000, 175_000]),
                vantat("Balanseras i ny räkning", [0, 0, 75_000, -75_000, 0]),
                vantat("Nyemission", [100_000, 30_000, 0, 0, 130_000]),
                vantat("Erhållna aktieägartillskott", [0, 0, 5_000, 0, 5_000]),
                vantat("Årets resultat", [0, 0, 0, -15_000, -15_000]),
                vantat("Belopp vid årets utgång", [200_000, 30_000, 80_000, -15_000, 295_000]),
            ]
        );
        let _ = ar24;
        ab::bokfor_vinstdisposition(&m.db, &m.ctx, NaiveDate::from_ymd_opt(2025, 6, 1).unwrap(), None, Ore(4_500_000), "", "").await.unwrap();
        let k2 = hamta(&m, &ar).await;
        assert_eq!(rader(&k2)[1..3], [vantat("Utdelning enligt stämman", [0, 0, -45_000, 0, -45_000]), vantat("Balanseras i ny räkning", [0, 0, 75_000, -75_000, 0])]);
        assert_eq!(rader(&k2).last().unwrap().1, [200_000, 30_000, 35_000, -15_000, 250_000]);
        assert_eq!((k2.disposition.till_forfogande_kr, k2.disposition.balanseras_kr), (50_000, 50_000));
    }

    #[tokio::test]
    async fn anlaggningsnoten_stammer_med_bokforingen() {
        let m = miljo().await;
        for k in [1110, 1119, 1220, 1229, 7820, 7832, 7973] {
            m.konto(k).await;
        }
        m.bokfor(2024, &[(1220, 50_000), (1930, -50_000)]).await;
        m.bokfor(2024, &[(7832, 10_000), (1229, -10_000)]).await;
        // 2025: köp för 20 000, sålt för 30 000 (avskrivet 6 000), en rättad felbokning och årets avskrivning
        m.bokfor(2025, &[(1220, 20_000), (1930, -20_000)]).await;
        m.bokfor(2025, &[(1220, -30_000), (1229, 6_000), (1930, 24_000)]).await;
        let ny = NyVerifikation {
            datum: NaiveDate::from_ymd_opt(2025, 5, 2).unwrap(),
            text: "Fel".into(),
            motpart: "Prov".into(),
            hanvisning: String::new(),
            kalla: "manuell".into(),
            rader: vec![NyRad { konto: 1220, ore: Ore(999_900) }, NyRad { konto: 1930, ore: Ore(-999_900) }],
            rattar_id: None,
            i_last_period: false,
        };
        let fel = tjanst::bokfor(&m.db, &m.ctx, &ny).await.unwrap();
        tjanst::ratta(&m.db, &m.ctx, fel.verifikation.id, Some(ny.datum), None, None).await.unwrap();
        let ar = m.bokfor(2025, &[(7832, 8_000), (1229, -8_000), (1110, 500_000), (7820, 5_000), (1119, -5_000), (1930, -500_000)]).await;

        let k2 = hamta(&m, &ar).await;
        let not = k2.noter.iter().find(|n| n.rubrik.starts_with("Inventarier")).unwrap();
        let belopp: Vec<(&str, i64)> = not.belopp.iter().map(|(n, b)| (n.as_str(), *b)).collect();
        assert_eq!(
            belopp,
            [
                ("Ingående anskaffningsvärden", 50_000),
                ("Inköp", 20_000),
                ("Försäljningar och utrangeringar", -30_000),
                ("Utgående anskaffningsvärden", 40_000),
                ("Ingående avskrivningar", -10_000),
                ("Återförda avskrivningar", 6_000),
                ("Årets avskrivningar", -8_000),
                ("Utgående avskrivningar", -12_000),
                ("Redovisat värde", 28_000),
            ]
        );
        let post = rad(&k2.tillgangar, "Inventarier, verktyg och installationer");
        assert_eq!((post.kronor, post.not), (Some(28_000), Some(not.nr)));
        // Nyttjandeperioden måste anges när den inte finns i registret
        assert_eq!(k2.saknar_nyttjandeperiod.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["byggnader", "inventarier"]);
        assert_eq!(k2.fel.iter().filter(|f| f.contains("nyttjandeperiod")).count(), 2);
        let perioder = [("byggnader".to_string(), "50 år".to_string()), ("inventarier".to_string(), "5 år".to_string())].into();
        let k2 = k2_ab::spara(&m.db, &m.ctx, ar.id, &K2Uppgifter { nyttjandeperioder: perioder, ..ifyllt() }).await.unwrap();
        assert!(!k2.fel.iter().any(|f| f.contains("nyttjandeperiod")), "{:?}", k2.fel);
        assert!(k2.noter[0].text.iter().any(|t| t.contains("byggnader och mark: 50 år")));
    }

    #[tokio::test]
    async fn langa_texter_och_forslag_fran_forra_aret() {
        let m = miljo().await;
        let ar24 = m.bokfor(2024, &[(1930, 1_000), (3004, -1_000)]).await;
        let ar25 = m.bokfor(2025, &[(1930, 1_000), (3004, -1_000)]).await;
        let kort = pdf::k2_arsredovisning_pdf(&hamta(&m, &ar24).await).unwrap();
        let u = K2Uppgifter { handelser: "En lång text om året. ".repeat(600), ..ifyllt() };
        let lang = pdf::k2_arsredovisning_pdf(&k2_ab::spara(&m.db, &m.ctx, ar24.id, &u).await.unwrap()).unwrap();
        let sidor = |p: &[u8]| String::from_utf8_lossy(p).matches("Sida ").count();
        // Årtal och kolumnrubriker finns med
        let innehall = String::from_utf8_lossy(&kort).into_owned();
        assert!(innehall.contains("(2024)") && innehall.contains("(Totalt)") && innehall.contains("(2023-12-31)") == hamta(&m, &ar24).await.foregaende_ar.is_some());
        assert!(sidor(&lang) > sidor(&kort) && String::from_utf8_lossy(&kort).contains("UTKAST"));

        let k2 = hamta(&m, &ar25).await;
        assert!(k2.uppgifter_foreslagna && k2.uppgifter.hinder.is_empty() && k2.uppgifter.handelser.is_empty());
        assert_eq!((k2.uppgifter.verksamhet, k2.uppgifter.underskrifter[0].datum.as_str()), (u.verksamhet, ""));
    }
}

#[tokio::test]
async fn sie_med_bara_saldon_har_inga_verifikationer() {
    let m = miljo().await;
    let ar24 = m.bokfor(2024, &[(1910, 25_000), (2081, -25_000), (1910, 1_000), (3004, -1_000)]).await;
    bokslut::arsavslut(&m.db, &m.ctx, ar24.id).await.unwrap();
    let ar = m.bokfor(2025, &[(1910, 2_000), (3004, -2_000)]).await;
    let fil = grundbok_core::sie::exportera_saldon_pc8(&m.db, &m.ctx, &ar).await.unwrap();
    let text = String::from_utf8_lossy(&fil).into_owned();
    // Varken verifikationer, texter eller användarnamn följer med
    let inte_konton: String = text.lines().filter(|r| !r.starts_with("#KONTO")).collect();
    for ord in ["#VER", "#TRANS", "eva", "Prov"] {
        assert!(!inte_konton.contains(ord), "{ord}");
    }
    for rad in ["#SIETYP 1", "#ORGNR 559222-3344", "#RAR -1 20240101 20241231", "#UB 0 1910 28000.00", "#UB -1 2099 -1000.00", "#IB 0 2098 -1000.00", "#RES 0 3004 -2000.00", "#RES -1 8999 1000.00"] {
        assert!(text.lines().any(|r| r == rad), "{rad} saknas i\n{text}");
    }
    // Förra årets balans ska läsas ur #UB -1, där årets resultat ligger på 2099
    assert!(text.find("#UB -1").unwrap() < text.find("#IB 0").unwrap());
}
