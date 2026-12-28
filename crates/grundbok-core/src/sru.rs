//! Inkomstdeklarationens bilagor som SRU-filer till Skatteverkets filöverföring: `INFO.SRU` och `BLANKETTER.SRU`.
//!
//! Källa för formatet: "Teknisk information om filöverföring", läst 2026-12-28,
//! <https://skatteverket.se/foretag/inkomstdeklaration/forredovisningsbyraer/tekniskinformationomfiloverforing.4.13948c0e18e810bfa0cca8.html>.
//! Fältkoderna i NE, INK2, INK2R, INK2S, INK4R, INK4S och INK4DU är jämförda med fältnamnstabellerna för
//! 2022P4, 2023P4, 2024P4, 2025P4 och 2026P4 på samma sida. Bara ruta 1.16 skiljer, se [`GAVA`].

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::arsbokslut;
use crate::db::Db;
use crate::foretag::{hamta_foretag, Foretag, Rakenskapsar};
use crate::ink2_blankett::{self, BlankettRad};
use crate::ink4;
use crate::types::{idag, Bolagsform, Fel, Result};

/// Räkenskapsår som slutar från och med det första och till och med det sista datumet har kontrollerade fältkoder.
/// En utgåva gäller tills nästa kommer, så 2026P4 täcker även 2027P1–P3. Kontrollera Skatteverkets nya tabeller
/// innan gränsen flyttas.
const FORSTA_SLUT: (i32, u32, u32) = (2022, 9, 1);
const SISTA_SLUT: (i32, u32, u32) = (2027, 8, 31);
/// Ruta 1.16, underlag för skattereduktion för gåva, finns från och med 2026P4.
const GAVA: u16 = 1581;

/// Fältkoder i INK2 och INK4 som bara tar emot plus, `Numeriskt_B` i Skatteverkets tabeller. Övriga belopp får ha minus.
#[rustfmt::skip]
const BARA_PLUS: &[u16] = &[
    80, 84, 86, 93, 95, 96, 97, 98, 1581, 7104, 7114, 7132,
    7133, 7153, 7154, 7155, 7156, 7312, 7313, 7420, 7427, 7450, 7525, 7537,
    7550, 7641, 7642, 7650, 7654, 7656, 7657, 7658, 7659, 7660, 7661, 7663,
    7666, 7670, 7750, 7755, 7756, 7757, 7758, 7759, 7760, 7761, 7762, 7763,
    7765, 7770, 8023, 8026, 8028, 8101, 8102, 8103, 8104, 8105,
];

/// Rutorna i NE som räknas fram i det förenklade årsbokslutet, med fältkod.
const NE: &[(&str, u16)] = &[
    ("B1", 7200),
    ("B2", 7210),
    ("B3", 7211),
    ("B4", 7212),
    ("B5", 7213),
    ("B6", 7240),
    ("B7", 7250),
    ("B8", 7260),
    ("B9", 7280),
    ("B10", 7300),
    ("B13", 7380),
    ("B14", 7381),
    ("B15", 7382),
    ("B16", 7383),
    ("R1", 7400),
    ("R2", 7401),
    ("R3", 7402),
    ("R4", 7403),
    ("R5", 7500),
    ("R6", 7501),
    ("R7", 7502),
    ("R8", 7503),
    ("R9", 7504),
    ("R10", 7505),
    ("R11", 7440),
    // R12 är samma belopp som R11, överfört till nästa sida
    ("R11", 7600),
];

/// Ett blankettblock i `BLANKETTER.SRU`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Blankettblock {
    /// Till exempel `INK2R-2026P4`
    pub typ: String,
    /// Fältkod och värde
    pub uppgifter: Vec<(u16, String)>,
}

/// Vad som hamnar i filerna, och vad användaren själv måste göra.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SruUnderlag {
    pub ar: String,
    /// Skatteverkets beskattningsperiod, till exempel `2026P4`
    pub period: String,
    pub blanketter: Vec<Blankettblock>,
    /// Det som inte finns med i filerna och fylls i hos Skatteverket om det gäller företaget
    pub saknas: Vec<String>,
    pub varningar: Vec<String>,
    /// Måste åtgärdas innan filerna går att ladda ner
    pub hinder: Vec<String>,
}

/// Beskattningsperioden avgörs av när räkenskapsåret slutar.
fn period(slut: NaiveDate) -> Result<String> {
    let dag = |(y, m, d)| NaiveDate::from_ymd_opt(y, m, d).unwrap_or(slut);
    if slut < dag(FORSTA_SLUT) || slut > dag(SISTA_SLUT) {
        return Err(Fel::regel(format!(
            "SRU-filer stöds för räkenskapsår som slutar {} till {}. Året slutar {slut}, och Skatteverkets fältkoder för det är inte inlagda.",
            dag(FORSTA_SLUT),
            dag(SISTA_SLUT)
        )));
    }
    let p = match slut.month() {
        1..=4 => 1,
        5..=6 => 2,
        7..=8 => 3,
        _ => 4,
    };
    Ok(format!("{}P{p}", slut.year()))
}

/// Tolv siffror utan skiljetecken. Organisationsnummer får 16 framför sig. Ett personnummer med tio siffror får
/// århundradet av att `-` betyder yngre än 100 år och `+` betyder 100 år eller äldre.
fn tolvsiffrigt(nr: &str, person: bool, dag: NaiveDate) -> Option<String> {
    let siffror: String = nr.chars().filter(char::is_ascii_digit).collect();
    if nr.chars().any(|c| !c.is_ascii_digit() && !matches!(c, '-' | '+' | ' ')) {
        return None;
    }
    let hela = match (siffror.len(), person) {
        (12, true) if siffror.starts_with("19") || siffror.starts_with("20") => siffror,
        (12, false) if siffror.starts_with("16") => siffror,
        (10, false) => format!("16{siffror}"),
        (10, true) => {
            let fodd = |sekel: i32| -> Option<NaiveDate> {
                let del = |a: usize, b: usize| siffror[a..b].parse::<u32>().ok();
                // Samordningsnummer har 60 lagt till dagen
                let d = del(4, 6)?;
                NaiveDate::from_ymd_opt(sekel * 100 + del(0, 2)? as i32, del(2, 4)?, if d > 60 { d - 60 } else { d })
            };
            let sekel = if fodd(20).is_some_and(|f| f <= dag) { 20 } else { 19 };
            format!("{}{siffror}", if nr.contains('+') { sekel - 1 } else { sekel })
        }
        _ => return None,
    };
    kontrollsiffra_stammer(&hela[2..]).then_some(hela)
}

/// Luhn-kontroll av tio siffror.
fn kontrollsiffra_stammer(tio: &str) -> bool {
    let summa: u32 = tio
        .bytes()
        .enumerate()
        .map(|(i, b)| u32::from(b - b'0') * if i % 2 == 0 { 2 } else { 1 })
        .map(|n| n / 10 + n % 10)
        .sum();
    summa.is_multiple_of(10)
}

/// Text som får stå i filen: en rad, utan `#` och bara tecken som finns i ISO 8859-1.
fn text(s: &str, langd: usize) -> String {
    let s: String = s
        .chars()
        .map(|c| match c {
            '–' | '—' | '−' => '-',
            '’' | '‘' => '\'',
            '”' | '“' => '"',
            '#' => ' ',
            c if c.is_control() || u32::from(c) > 0xff || (0x80..0xa0).contains(&u32::from(c)) => ' ',
            c => c,
        })
        .collect();
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(langd).collect::<String>().trim_end().to_string()
}

fn latin1(rader: &[String]) -> Vec<u8> {
    rader.iter().flat_map(|r| r.chars().chain("\r\n".chars())).map(|c| u8::try_from(u32::from(c)).unwrap_or(b' ')).collect()
}

fn postnummer(f: &Foretag) -> String {
    f.postnr.chars().filter(char::is_ascii_digit).collect()
}

/// Samlar ett block. Tomma rutor utelämnas, och ett minus nekas där Skatteverket bara tar emot plus.
struct Byggare<'a> {
    ar: &'a Rakenskapsar,
    period: &'a str,
    hinder: Vec<String>,
}

impl Byggare<'_> {
    fn block(&self, namn: &str) -> Blankettblock {
        let datum = |s: &str| s.replace('-', "");
        Blankettblock {
            typ: format!("{namn}-{}", self.period),
            uppgifter: vec![(7011, datum(&self.ar.start)), (7012, datum(&self.ar.slut))],
        }
    }

    fn belopp(&mut self, b: &mut Blankettblock, ruta: &str, kod: u16, kronor: i64) {
        if kronor == 0 {
            return;
        }
        if kronor < 0 && BARA_PLUS.contains(&kod) {
            self.hinder.push(format!("Ruta {ruta} är {kronor} kr, men Skatteverket tar inte emot ett minus där. Kontrollera bokföringen."));
            return;
        }
        b.uppgifter.push((kod, kronor.to_string()));
    }

    fn rader(&mut self, b: &mut Blankettblock, rader: &[BlankettRad]) {
        for r in rader {
            self.belopp(b, &r.ruta, r.kod, r.kronor.unwrap_or(0));
        }
    }
}

/// Räknar fram blanketterna och vad som saknas. Går även innan året är avslutat, men då finns ett hinder.
pub async fn underlag(db: &Db, ar: &Rakenskapsar) -> Result<SruUnderlag> {
    let f = hamta_foretag(db, ar.foretag_id).await?;
    let slut = ar.slut_date()?;
    let period = period(slut)?;
    let mut b = Byggare { ar, period: &period, hinder: Vec::new() };
    let mut saknas: Vec<String> = Vec::new();
    let mut blanketter = Vec::new();
    if !ar.stangt {
        b.hinder.push("Avsluta räkenskapsåret först. Innan dess kan siffrorna ändras.".into());
    }
    if tolvsiffrigt(&f.orgnr, f.bolagsform() == Bolagsform::Enskild, idag()).is_none() {
        b.hinder.push(if f.bolagsform() == Bolagsform::Enskild {
            "Ange ditt personnummer under Företaget. Det som står där saknas eller är fel.".into()
        } else {
            "Ange organisationsnumret under Företaget. Det som står där saknas eller är fel.".into()
        });
    }
    if text(&f.namn, 250).is_empty() || postnummer(&f).len() != 5 || text(&f.ort, 250).is_empty() {
        b.hinder.push("Fyll i postnummer och ort under Företaget. Skatteverket kräver dem i filen.".into());
    }

    let varningar = match f.bolagsform() {
        Bolagsform::Enskild => {
            let k1 = arsbokslut::berakna(db, ar).await?;
            b.hinder.extend(k1.fel);
            let mut ne = b.block("NE");
            let verksamhet = text(&f.verksamhet, 80);
            if verksamhet.is_empty() {
                saknas.push("Verksamhetens art".into());
            } else {
                ne.uppgifter.push((7020, verksamhet));
            }
            for &(ruta, kod) in NE {
                b.belopp(&mut ne, ruta, kod, k1.rutor.get(ruta).copied().unwrap_or(0));
            }
            blanketter.push(ne);
            saknas.extend(
                [
                    "R13–R48: skattemässiga justeringar, räntefördelning, periodiserings- och expansionsfond, egenavgifter och till sist över- eller underskottet",
                    "Bilkostnader, värdeminskningsavdrag och kapitalunderlag under Övriga uppgifter",
                    "Om en uppdragstagare har hjälpt till med årsbokslutet",
                    "Inkomstdeklaration 1. Filen innehåller bara bilagan NE",
                ]
                .map(String::from),
            );
            k1.varningar
        }
        Bolagsform::Ab => {
            let ink = ink2_blankett::berakna(db, ar).await?;
            let mut varningar = ink.varningar;
            let mut huvud = b.block("INK2");
            let har_gava = slut >= NaiveDate::from_ymd_opt(2026, 9, 1).unwrap_or(slut);
            let (med, utan): (Vec<_>, Vec<_>) = ink.huvudblankett.into_iter().partition(|r| r.kod != GAVA || har_gava);
            b.rader(&mut huvud, &med);
            if utan.iter().any(|r| r.kronor.is_some_and(|k| k != 0)) {
                varningar.push("Ruta 1.16 finns inte på blanketten för det här året och följer inte med i filen.".into());
            }
            if ink.ovriga_upplysningar {
                huvud.uppgifter.push((90, "X".into()));
                saknas.push("Skrivelsen med övriga upplysningar. Filen talar bara om att den finns".into());
            }
            let mut r = b.block("INK2R");
            for del in [&ink.tillgangar, &ink.eget_kapital_och_skulder, &ink.resultat] {
                b.rader(&mut r, del);
            }
            let mut s = b.block("INK2S");
            b.rader(&mut s, &ink.justeringar);
            b.rader(&mut s, &ink.ovriga_uppgifter);
            for q in &ink.fragor {
                match q.svar.as_deref() {
                    Some("ja") => s.uppgifter.push((q.kod_ja, "X".into())),
                    Some("nej") => s.uppgifter.push((q.kod_nej, "X".into())),
                    _ => saknas.push(format!("Svar på frågan: {}", q.text)),
                }
            }
            saknas.extend(
                med.iter()
                    .chain(&ink.ovriga_uppgifter)
                    .filter(|r| r.kalla == ink2_blankett::Kalla::Hand && r.kronor.is_none())
                    .map(|r| format!("{} {}", r.ruta, r.namn)),
            );
            blanketter.extend([huvud, r, s]);
            varningar
        }
        Bolagsform::Hb | Bolagsform::Kb => {
            let ink = ink4::berakna(db, ar).await?;
            let mut r = b.block("INK4R");
            for p in ink.tillgangar.iter().chain(&ink.eget_kapital).chain(&ink.skulder).chain(&ink.resultat) {
                match p.kod {
                    Some(kod) => b.belopp(&mut r, &p.ruta, kod, tryckt(kod, p.kronor)),
                    None => b.hinder.push(format!("Ruta {} saknar fältkod", p.ruta)),
                }
            }
            let mut s = b.block("INK4S");
            for j in &ink.justeringar {
                b.belopp(&mut s, &j.ruta, j.kod, j.kronor);
            }
            blanketter.extend([r, s]);
            let nummer: Vec<(i64, String)> = sqlx::query_as("SELECT plats, nr FROM delagare WHERE foretag_id = ?")
                .bind(ar.foretag_id)
                .fetch_all(db.pool())
                .await?;
            if ink.delagare.is_empty() {
                b.hinder.push("Lägg in delägarna under Företaget. Deklarationen behöver en uppgift för var och en.".into());
            }
            for d in &ink.delagare {
                let nr = nummer.iter().find(|(p, _)| *p == i64::from(d.plats)).map_or("", |(_, nr)| nr);
                let Some(nr) = tolvsiffrigt(nr, d.slag == "person", idag()) else {
                    b.hinder.push(format!("Ange person- eller organisationsnummer för delägaren {}.", d.namn));
                    continue;
                };
                // Varje delägare ska ha ett eget block
                let mut du = b.block("INK4DU");
                du.uppgifter.push((8100, nr));
                b.belopp(&mut du, "Delägarens överskott", 8101, d.skattemassigt_resultat_kr.max(0));
                b.belopp(&mut du, "Delägarens underskott", 8102, (-d.skattemassigt_resultat_kr).max(0));
                b.belopp(&mut du, "Delägarens tillskott", 8103, d.tillskott_kr);
                b.belopp(&mut du, "Delägarens uttag", 8104, d.uttag_kr);
                blanketter.push(du);
            }
            saknas.extend(
                [
                    "Första sidan av Inkomstdeklaration 4. Skatteverket tar inte emot den som fil",
                    "INK4S 4.4–4.11: justeringar som inte syns i bokföringen, till exempel sålda fastigheter och värdepapper. De ändrar också över- eller underskottet och delägarnas belopp",
                    "INK4S 4.14–4.16: värdeminskningsavdrag och pensionskostnader",
                    "Frågorna om uppdragstagare och revision",
                    "Delägarnas andel av avdrag på arbetsgivaravgifter",
                ]
                .map(String::from),
            );
            ink.varningar
        }
    };
    let hinder = b.hinder;
    Ok(SruUnderlag { ar: ar.etikett(), period, blanketter, saknas, varningar, hinder })
}

/// INK4R visar rutor med både plus och minus med tecken. Har minus en egen fältkod skrivs beloppet utan minus.
fn tryckt(kod: u16, kronor: i64) -> i64 {
    use crate::ink2_rutor::Kod;
    let egen_minuskod = crate::ink4_rutor::RESULTAT.iter().any(|r| matches!(r.kod, Kod::Bada(_, minus) if minus == kod));
    if egen_minuskod { -kronor } else { kronor }
}

/// `INFO.SRU` och `BLANKETTER.SRU`, i den ordningen. Nekas så länge underlaget har hinder.
pub async fn filer(db: &Db, ar: &Rakenskapsar, nu: chrono::NaiveDateTime) -> Result<(Vec<u8>, Vec<u8>)> {
    let u = underlag(db, ar).await?;
    if !u.hinder.is_empty() {
        return Err(Fel::regel(u.hinder.join(" ")));
    }
    let f = hamta_foretag(db, ar.foretag_id).await?;
    let nr = tolvsiffrigt(&f.orgnr, f.bolagsform() == Bolagsform::Enskild, nu.date())
        .ok_or_else(|| Fel::regel("Organisationsnumret är fel"))?;
    let namn = text(&f.namn, 250);
    let tid = nu.format("%Y%m%d %H%M%S");

    let mut info = vec![
        "#DATABESKRIVNING_START".to_string(),
        "#PRODUKT SRU".into(),
        format!("#SKAPAD {tid}"),
        format!("#PROGRAM Grundbok {}", env!("CARGO_PKG_VERSION")),
        "#FILNAMN BLANKETTER.SRU".into(),
        "#DATABESKRIVNING_SLUT".into(),
        "#MEDIELEV_START".into(),
        format!("#ORGNR {nr}"),
        format!("#NAMN {namn}"),
    ];
    // En post utan värde ska utelämnas
    for (post, varde) in [
        ("ADRESS", text(&f.adress, 250)),
        ("POSTNR", postnummer(&f)),
        ("POSTORT", text(&f.ort, 250)),
        ("EMAIL", text(&f.epost, 250)),
    ] {
        if !varde.is_empty() {
            info.push(format!("#{post} {varde}"));
        }
    }
    info.push("#MEDIELEV_SLUT".into());

    let mut ut = Vec::new();
    for b in &u.blanketter {
        ut.push(format!("#BLANKETT {}", b.typ));
        ut.push(format!("#IDENTITET {nr} {tid}"));
        ut.push(format!("#NAMN {namn}"));
        ut.extend(b.uppgifter.iter().map(|(kod, varde)| format!("#UPPGIFT {kod} {varde}")));
        ut.push("#BLANKETTSLUT".into());
    }
    ut.push("#FIL_SLUT".into());
    Ok((latin1(&info), latin1(&ut)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn perioden_foljer_arets_slut() {
        for (slut, ratt) in [
            ("2022-12-31", "2022P4"),
            ("2026-01-31", "2026P1"),
            ("2026-04-30", "2026P1"),
            ("2026-05-31", "2026P2"),
            ("2026-06-30", "2026P2"),
            ("2026-08-31", "2026P3"),
            ("2026-09-30", "2026P4"),
            ("2027-08-31", "2027P3"),
        ] {
            assert_eq!(period(d(slut)).unwrap(), ratt);
        }
        for slut in ["2022-08-31", "2027-09-30"] {
            assert!(period(d(slut)).unwrap_err().to_string().contains("inte inlagda"));
        }
    }

    #[test]
    fn minus_foljer_skatteverkets_datatyp() {
        let ar = Rakenskapsar {
            id: 1,
            foretag_id: 1,
            start: "2025-01-01".into(),
            slut: "2025-12-31".into(),
            nasta_vernr: 1,
            last_till: None,
            stangt: true,
            utan_avskrivning: false,
            arkiv_hamtat: None,
            metod: "faktura".into(),
            uppgifter: "{}".into(),
        };
        let mut b = Byggare { ar: &ar, period: "2025P4", hinder: Vec::new() };
        let mut s = b.block("INK2S");
        b.belopp(&mut s, "4.3a", 7651, -5);
        assert_eq!(s.uppgifter.last().unwrap(), &(7651, "-5".to_string()));
        assert!(b.hinder.is_empty());
        b.belopp(&mut s, "4.1", 7650, -5);
        assert_eq!(b.hinder.len(), 1);
        assert_eq!(s.uppgifter.len(), 3, "rutan ska inte komma med");
    }

    #[test]
    fn nummer_far_sekel() {
        let idag = d("2026-12-28");
        let t = |nr: &str, person| tolvsiffrigt(nr, person, idag);
        // Skatteverkets exempel
        assert_eq!(t("556000-0100", false).as_deref(), Some("165560000100"));
        assert_eq!(t("556000-0175", false).as_deref(), Some("165560000175"));
        assert_eq!(t("165560000175", false).as_deref(), Some("165560000175"));
        assert_eq!(t("811218-9876", true).as_deref(), Some("198112189876"));
        assert_eq!(t("19811218-9876", true).as_deref(), Some("198112189876"));
        assert_eq!(t("811278-9873", true).as_deref(), Some("198112789873"), "samordningsnummer");
        assert_eq!(t("811218+9876", true).as_deref(), Some("188112189876"));
        for fel in ["", "556000-0176", "5560000", "abc"] {
            assert_eq!(t(fel, false), None, "{fel}");
        }
    }

    #[test]
    fn text_blir_en_rad_i_latin1() {
        assert_eq!(text("Å#rligt \n Bröd – 日本 €", 250), "Å rligt Bröd -");
        assert_eq!(latin1(&["Åäö".into()]), [0xc5, 0xe4, 0xf6, b'\r', b'\n']);
    }
}
