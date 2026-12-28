//! Årsredovisningen som iXBRL-fil, med påhittade bolag.
//!
//! Med `GRUNDBOK_IXBRL_UT=<mapp>` sparas filerna, så att `tools/ixbrl/validera.sh` kan köra dem mot taxonomin.

use chrono::NaiveDate;
use grundbok_core::foretag::{self, NyttForetag, Rakenskapsar};
use grundbok_core::ixbrl::{self, Intyg};
use grundbok_core::k2_ab::{self, K2Arsredovisning, K2Uppgifter, Slag, TidigareAr, Underskrift};
use grundbok_core::tjanst::{self, NyRad, NyVerifikation};
use grundbok_core::{ab, bokslut, Actor, Bolagsform, Db, ForetagCtx, Metod, Ore};

struct Miljo {
    db: Db,
    ctx: ForetagCtx,
}

async fn miljo(namn: &str, manad: u8) -> Miljo {
    let db = Db::connect_memory().await.unwrap();
    let uid = foretag::skapa_anvandare(&db, "eva", "Eva Test", "eva@example.se", "hemligt123").await.unwrap();
    let nytt = NyttForetag {
        namn: namn.into(),
        orgnr: "559222-3344".into(),
        form: Bolagsform::Ab,
        metod: Metod::Faktura,
        momsregistrerad: false,
        momsperiod: None,
        ar_borjar: Some(manad),
    };
    let f = foretag::skapa_foretag(&db, uid, nytt).await.unwrap();
    let m = Miljo { ctx: ForetagCtx::new(f.id, Actor::new(uid, "eva", "test")), db };
    m.sql("UPDATE foretag SET sate = 'Umeå'").await;
    m
}

impl Miljo {
    async fn sql(&self, fraga: &'static str) {
        let mut tx = self.db.begin_handelse(&self.ctx, "prov").await.unwrap();
        sqlx::query(fraga).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn bokfor(&self, ar: i32, rader: &[(u16, i64)]) -> Rakenskapsar {
        for (konto, _) in rader {
            sqlx::query("INSERT OR IGNORE INTO konto (nummer, namn, egen) VALUES (?, 'Prov', 0)").bind(konto).execute(self.db.pool()).await.unwrap();
        }
        let ny = NyVerifikation {
            datum: NaiveDate::from_ymd_opt(ar, 5, 2).unwrap(),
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

    async fn ar(&self, id: i64) -> Rakenskapsar {
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?").bind(id).fetch_one(self.db.pool()).await.unwrap()
    }

    async fn stang(&self, ar: &Rakenskapsar) {
        let mut tx = self.db.begin_handelse(&self.ctx, "prov").await.unwrap();
        sqlx::query("UPDATE rakenskapsar SET stangt = 1 WHERE id = ?").bind(ar.id).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn stamma(&self, dag: &str, utdelning: i64) {
        ab::bokfor_vinstdisposition(&self.db, &self.ctx, dag.parse().unwrap(), None, Ore(utdelning * 100), "Eva Test", "").await.unwrap();
    }

    async fn fil(&self, ar: &Rakenskapsar, i: &Intyg) -> grundbok_core::Result<String> {
        ixbrl::fil(&self.db, &self.ar(ar.id).await, i).await.map(|b| String::from_utf8(b).unwrap())
    }
}

fn uppgifter() -> K2Uppgifter {
    let fragor = ["storre", "publikt", "koncern", "filial", "aktieersattning", "konvertibler", "krypto", "byggnader_skatt"];
    K2Uppgifter {
        hinder: fragor.iter().map(|f| (f.to_string(), false)).collect(),
        verksamhet: "Bolaget säljer påhittade tjänster.".into(),
        omsattning_kommentar: "Fler kunder.".into(),
        ort: "Umeå".into(),
        underskrifter: vec![Underskrift { namn: "Eva Test".into(), roll: "Styrelseledamot".into(), datum: "2026-03-01".into() }],
        ..K2Uppgifter::default()
    }
}

fn intyg() -> Intyg {
    Intyg { tilltalsnamn: "Eva".into(), efternamn: "Test".into(), roll: "Styrelseledamot".into(), utan_revisor: true, underskriftsdatum: vec![] }
}

fn spara(namn: &str, fil: &str) {
    if let Ok(mapp) = std::env::var("GRUNDBOK_IXBRL_UT") {
        std::fs::write(std::path::Path::new(&mapp).join(namn), fil).unwrap();
    }
}

/// Alla belopp med begreppet i perioden, som de läses av en maskin.
fn fakta(fil: &str, begrepp: &str, ctx: &str) -> Vec<i64> {
    fil.split("<ix:nonFraction ")
        .skip(1)
        .filter(|f| f.contains(&format!(":{begrepp}\" contextRef=\"{ctx}\"")))
        .map(|f| {
            let (attribut, rest) = f.split_once('>').unwrap();
            let tal: i64 = rest.split('<').next().unwrap().replace('\u{a0}', "").parse().unwrap();
            if attribut.contains("sign=\"-\"") { -tal } else { tal }
        })
        .collect()
}

fn tusental(kr: i64) -> String {
    let s = kr.abs().to_string();
    let grupper: Vec<&str> = s.as_bytes().rchunks(3).rev().map(|g| std::str::from_utf8(g).unwrap()).collect();
    format!("{}{}", if kr < 0 { "-" } else { "" }, grupper.join(" "))
}

/// Texten som den syns, utan märkning.
fn synligt(fil: &str) -> String {
    let kropp = fil.split_once("</ix:header></div>").unwrap().1;
    kropp.split('<').map(|d| d.split_once('>').map_or(d, |(_, t)| t)).collect::<String>().replace('\u{a0}', " ")
}

async fn rikt_bolag() -> (Miljo, Rakenskapsar, K2Arsredovisning) {
    let m = miljo("Prov & Söner <script>alert(1)</script> AB", 1).await;
    m.bokfor(2024, &[(1910, 100_000), (2081, -100_000)]).await;
    m.bokfor(2024, &[(1220, 50_000), (1910, -50_000)]).await;
    m.bokfor(2024, &[(7832, 10_000), (1229, -10_000)]).await;
    m.bokfor(2024, &[(1910, 200_000), (3004, -200_000)]).await;
    m.bokfor(2025, &[(1910, 400_000), (3004, -400_000)]).await;
    m.bokfor(2025, &[(1910, 80_000), (2081, -50_000), (2097, -30_000)]).await;
    m.bokfor(2025, &[(1910, 5_000), (2093, -5_000)]).await;
    m.bokfor(2025, &[(1220, 20_000), (1910, -20_000)]).await;
    m.bokfor(2025, &[(1220, -30_000), (1229, 6_000), (1910, 24_000)]).await;
    m.bokfor(2025, &[(7832, 8_000), (1229, -8_000), (1110, 500_000), (7820, 5_000), (1119, -5_000), (2350, -500_000)]).await;
    m.bokfor(2025, &[(7010, 90_000), (8410, 7_000), (1910, -97_000)]).await;
    m.stamma("2025-06-01", 45_000).await;
    let ar = m.bokfor(2025, &[(8910, 40_000), (2510, -40_000), (8811, 25_000), (2125, -25_000)]).await;
    let u = K2Uppgifter {
        handelser: "Nytt kontor.\n<img src=x onerror=alert(1)> & mer".into(),
        utdelning_kr: 20_000,
        yttrande_utdelning: "Utdelningen är försvarlig.".into(),
        medelantal_anstallda: Some(2),
        nyttjandeperioder: [("byggnader".to_string(), "50 år".to_string()), ("inventarier".to_string(), "5 år".to_string())].into(),
        skulder_over_fem_ar_kr: Some(300_000),
        sakerheter: "Fastighetsinteckning 500 000 kr.".into(),
        eventualforpliktelser: "Inga.".into(),
        exceptionella_poster: "Inga.".into(),
        lan_till_ledningen: "Inga.".into(),
        handelser_efter: "Inga.".into(),
        ovriga_noter: "Inga.".into(),
        egna_aktier: "Inga.".into(),
        tidigare_ar: vec![TidigareAr { ar: "2023".into(), nettoomsattning_kr: 150_000, resultat_efter_fin_kr: -4_000, soliditet_procent: -12.5 }],
        ..uppgifter()
    };
    k2_ab::spara(&m.db, &m.ctx, ar.id, &u).await.unwrap();
    m.stang(&ar).await;
    m.stamma("2026-04-15", 20_000).await;
    let k2 = k2_ab::berakna(&m.db, &m.ar(ar.id).await).await.unwrap();
    (m, ar, k2)
}

#[tokio::test]
async fn beloppen_ar_desamma_som_i_arsredovisningen() {
    let (m, ar, k2) = rikt_bolag().await;
    let fil = m.fil(&ar, &intyg()).await.unwrap();
    spara("rikt.xhtml", &fil);

    // Varje rad står som i årsredovisningen
    let text = synligt(&fil);
    for r in k2.resultat.iter().chain(&k2.tillgangar).chain(&k2.ek_och_skulder).filter(|r| matches!(r.slag, Slag::Post | Slag::Summa)) {
        let tal = |kr: Option<i64>| kr.map(tusental).unwrap_or_default();
        let rad = format!("{}{}{}{}", r.namn, r.not.map(|n| n.to_string()).unwrap_or_default(), tal(r.kronor), tal(r.foregaende_kr));
        assert!(text.contains(&rad), "{rad} saknas");
    }
    for (begrepp, ctx, varde) in [
        ("Nettoomsattning", "period0", 400_000),
        ("Nettoomsattning", "period2", 150_000),
        ("ResultatEfterFinansiellaPoster", "period2", -4_000),
        // Kostnader är plus i filen
        ("Personalkostnader", "period0", 90_000),
        ("SkattAretsResultat", "period0", 40_000),
        ("ForandringPeriodiseringsfond", "period0", -25_000),
        ("AretsResultat", "period0", k2.arets_resultat_kr),
        ("Tillgangar", "balans0", k2.summa_tillgangar_kr),
        ("EgetKapitalSkulder", "balans0", k2.summa_ek_skulder_kr),
        ("ForandringEgetKapitalTotaltUtdelning", "period0", 45_000),
        ("ForslagDispositionUtdelning", "balans0", 20_000),
        ("InventarierVerktygInstallationerForandringAnskaffningsvardenForsaljningarUtrangeringar", "period0", 30_000),
        ("InventarierVerktygInstallationerAvskrivningar", "balans0", 12_000),
        ("InventarierVerktygInstallationer", "balans0", 28_000),
        ("MedelantaletAnstallda", "period0", 2),
    ] {
        let alla = fakta(&fil, begrepp, ctx);
        assert!(!alla.is_empty() && alla.iter().all(|v| *v == varde), "{begrepp} {ctx}: {alla:?}, ska vara {varde}");
    }
    assert!(text.contains("-45 000") && text.contains("Årsstämman beslöt att godkänna styrelsens förslag till vinstdisposition."));
    assert!(text.contains("2026-04-15"));
}

/// Reglerna 5001–5015 i Bolagsverkets kontroll.
#[tokio::test]
async fn filen_foljer_bolagsverkets_regler() {
    let (m, ar, _) = rikt_bolag().await;
    let fil = m.fil(&ar, &intyg()).await.unwrap();
    // Bara taggarna: användarens text får innehålla vad som helst
    let gemener: String = fil.split('<').skip(1).map(|d| format!("<{}>", d.split('>').next().unwrap().to_lowercase())).collect();
    for otillatet in ["<script", "<img", "<link ", "<iframe", "<embed", "<object", "<form", "<svg", "formaction", " cite=", " src=", "href=\"http", "url(", "@import"] {
        let lankar = gemener.replace("xlink:href=\"http", "");
        assert!(!lankar.contains(otillatet), "{otillatet} finns i filen");
    }
    assert!(fil.contains("Prov &amp; Söner &lt;script&gt;alert(1)&lt;/script&gt; AB"));
    assert!(fil.contains("<title>559222-3344 ") && fil.contains("<meta name=\"programvara\" content=\"Grundbok\"/>") && fil.contains("<meta name=\"programversion\""));
    assert!(fil.len() < 5_000_000 && fil.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
}

#[tokio::test]
async fn enkelt_bolag_med_forlust_och_brutet_ar() {
    let m = miljo("Första Året AB", 7).await;
    m.bokfor(2026, &[(1910, 25_000), (2081, -25_000)]).await;
    let ar = m.bokfor(2026, &[(5010, 30_000), (1910, -30_000)]).await;
    assert_eq!((ar.start.as_str(), ar.slut.as_str()), ("2025-07-01", "2026-06-30"));
    let u = K2Uppgifter { omsattning_kommentar: String::new(), ..uppgifter() };
    k2_ab::spara(&m.db, &m.ctx, ar.id, &K2Uppgifter { underskrifter: vec![Underskrift { datum: "2026-09-01".into(), ..u.underskrifter[0].clone() }], ..u }).await.unwrap();
    bokslut::arsavslut(&m.db, &m.ctx, ar.id).await.unwrap();
    m.stamma("2026-12-01", 0).await;
    let fil = m.fil(&ar, &intyg()).await.unwrap();
    spara("forlust.xhtml", &fil);
    assert_eq!(fakta(&fil, "AretsResultat", "period0"), [-30_000]);
    assert!(synligt(&fil).contains("godkänna styrelsens förslag till behandling av ansamlad förlust."));
    // Inga jämförelsetal utan ett föregående år
    assert!(!fil.contains("contextRef=\"period1\"") && !fil.contains("id=\"period1\""));
}

#[tokio::test]
async fn stamman_kan_besluta_annat_an_styrelsen_foreslog() {
    let (m, ar, _) = rikt_bolag().await;
    m.sql("UPDATE rakenskapsar SET uppgifter = json_set(uppgifter, '$.disposition.utdelning_kr', 10000)").await;
    let fil = m.fil(&ar, &intyg()).await.unwrap();
    spara("annat_beslut.xhtml", &fil);
    let text = synligt(&fil);
    assert!(text.contains("beslöt att inte godkänna styrelsens förslag") && text.contains("dela ut 20 000 kr"));
}

#[tokio::test]
async fn nekas_med_alla_skal() {
    let m = miljo("Nekas AB", 1).await;
    let ar = m.bokfor(2025, &[(1910, 50_000), (3004, -50_000)]).await;
    let fel = m.fil(&ar, &Intyg::default()).await.unwrap_err().to_string();
    for skal in ["Avsluta räkenskapsåret", "inte har revisor", "årsstämmans beslut", "vilka som har skrivit under", "för- och efternamn", "Rollen", "frågor om bolaget får använda K2"] {
        assert!(fel.contains(skal), "{skal} saknas i: {fel}");
    }
    // Datumet kan komma från intyget
    let u = K2Uppgifter { underskrifter: vec![Underskrift { namn: "Eva Test".into(), roll: "Styrelseledamot".into(), datum: String::new() }], ..uppgifter() };
    k2_ab::spara(&m.db, &m.ctx, ar.id, &u).await.unwrap();
    bokslut::arsavslut(&m.db, &m.ctx, ar.id).await.unwrap();
    m.stamma("2026-04-15", 0).await;
    assert!(m.fil(&ar, &intyg()).await.unwrap_err().to_string().contains("vilken dag Eva Test"));
    assert!(m.fil(&ar, &Intyg { underskriftsdatum: vec!["2026-03-01".into()], ..intyg() }).await.is_ok());

    // Åren har egna begrepp hos Bolagsverket
    let nytt = m.bokfor(2026, &[(1910, 1_000), (3004, -1_000)]).await;
    assert!(m.fil(&nytt, &intyg()).await.unwrap_err().to_string().contains("2025-12-31"));
}
