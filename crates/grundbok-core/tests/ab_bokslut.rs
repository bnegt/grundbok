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
    for ar in 2019..=2025 {
        aren.push(m.bokfor(ar, &vinst).await);
    }
    let (ar19, ar24, ar25) = (&aren[0], &aren[5], &aren[6]);
    ab::bokfor_periodiseringsfond(&m.db, &m.ctx, ar19, Ore(1_000_000)).await.unwrap();
    ab::bokfor_periodiseringsfond(&m.db, &m.ctx, ar24, Ore(500_000)).await.unwrap();

    let fonder = |ar| ab_bokslut::periodiseringsfonder(&m.db, ar);
    assert!(fonder(ar24).await.unwrap().iter().all(|f| !f.maste_aterforas));
    let f: Vec<_> = fonder(ar25).await.unwrap().into_iter().map(|f| (f.konto, f.avsatt_ar, f.belopp.raw() / 100, f.maste_aterforas)).collect();
    assert_eq!(f, [(2129, Some(2019), 10_000, true), (2124, Some(2024), 5_000, false)]);
    let hinder = bokslut::arsavslut_hinder(&m.db, m.ctx.id(), ar25.id).await.unwrap().join(" ");
    assert!(hinder.contains("Periodiseringsfonden från 2019"), "{hinder}");

    // Schablonintäkt på 15 000 kr med 1,96 %
    assert_eq!(rad(&m.ink2(ar25).await, "4.6a").kronor, 294);

    let aterfor = |kr: i64, konto| ab::aterfor_periodiseringsfond(&m.db, &m.ctx, ar25, Ore(kr * 100), konto);
    assert!(aterfor(5_001, Some(2124)).await.is_err());
    aterfor(1_000, Some(2124)).await.unwrap();
    // Utan konto tas den äldsta först
    let v = aterfor(11_000, None).await.unwrap();
    let rader: Vec<_> = v.rader.iter().map(|r| (r.konto_id, r.ore / 100)).collect();
    assert_eq!(rader, [(2129, 10_000), (2124, 1_000), (8819, -11_000)]);
    assert!(aterfor(3_001, None).await.is_err());
    assert_eq!(m.saldo(ar25, 2124).await, -3_000);
    // Fonden från 2019 räknas upp med 4 %, den från 2024 inte
    let u = m.ink2(ar25).await;
    assert_eq!((rad(&u, "4.6d").kronor, u.varningar.len()), (400, 0));
    let hinder = bokslut::arsavslut_hinder(&m.db, m.ctx.id(), ar25.id).await.unwrap().join(" ");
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
    tjanst::ratta(&m.db, &m.ctx, v.verifikation.id, None, None, None).await.unwrap();
    assert_eq!(protokoll().await.datum, None);
}

#[tokio::test]
async fn k2_not3_medelantal_anstallda() {
    let m = miljo().await;
    let ar = m.bokfor(2024, &[(1910, 50_000_000), (3004, -50_000_000)]).await;
    // Utan lönekostnader: medelantalet blir 0 utan schablonformulering
    let k2 = grundbok_core::k2_ab::berakna(&m.db, &ar).await.unwrap();
    assert_eq!((k2.har_lonekostnader, k2.medelantal_anstallda), (false, Some(0)));
    assert!(k2.noter[2].contains("0") && !k2.noter[2].contains("om inte annat"), "{}", k2.noter[2]);

    // Med bokförda lönekostnader (7010): måste anges vid upprättande av årsredovisning
    m.bokfor(2024, &[(7010, 10_000_000), (1910, -10_000_000)]).await;
    let k2_lon = grundbok_core::k2_ab::berakna(&m.db, &ar).await.unwrap();
    assert_eq!((k2_lon.har_lonekostnader, k2_lon.medelantal_anstallda), (true, None));

    bokslut::arsavslut(&m.db, &m.ctx, ar.id).await.unwrap();
    let ar = m.ar(ar.id).await;
    let dir = tempfile::tempdir().unwrap();
    let store = grundbok_core::FileStore::new(dir.path()).unwrap();
    let fel = grundbok_core::arsbokslut::uppratta_med_anstallda(&m.db, &store, &m.ctx, &ar, None, None)
        .await
        .unwrap_err()
        .to_string();
    assert!(fel.contains("medelantal_anstallda"), "{fel}");

    let sparat = grundbok_core::arsbokslut::uppratta_med_anstallda(&m.db, &store, &m.ctx, &ar, None, Some(2))
        .await
        .unwrap();
    let pdf = String::from_utf8_lossy(&store.read_verified(&sparat.pdf, Some(&sparat.pdf_sha256)).unwrap()).into_owned();
    assert!(pdf.contains("uppg\\345tt till 2") || pdf.contains("uppgått till 2") || pdf.contains("till 2"), "{pdf}");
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
