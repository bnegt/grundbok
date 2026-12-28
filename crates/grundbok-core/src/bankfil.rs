//! Tolkar bankfiler och inklistrad text, och visar hur de blir innan något importeras.

use std::io::Cursor;

use calamine::{Data, Reader, Xlsx};
use chrono::{Datelike, NaiveDate};
use regex::Regex;
use serde::{Deserialize, Serialize};
use zip::ZipArchive;

use crate::bank::{klassificera_rader, DubblettStatus, ImporteradRad};
use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::types::{Fel, Ore, Result};

/// Högsta tillåtna komprimerade storlek på en uppladdad Excel-fil (.xlsx).
const MAX_XLSX_BYTES: usize = 10 * 1024 * 1024;
/// Högsta tillåtna totala uppackade storlek i ett .xlsx-arkiv (skydd mot zip-bomber).
const MAX_XLSX_UPPACKAD: u64 = 50 * 1024 * 1024;
/// Högsta tillåtna antal filer inuti ett .xlsx-arkiv.
const MAX_XLSX_POSTER: usize = 200;

/// Vilken kolumn i en CSV-fil som innehåller vad, räknat från noll.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kolumner {
    pub datum: usize,
    pub text: usize,
    pub belopp: usize,
    #[serde(default)]
    pub saldo: Option<usize>,
    /// Valfri extra textkolumn (t.ex. Swedbanks `Referens`) som läggs före texten när de skiljer sig åt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub referens: Option<usize>,
}

/// En rad som kunde läsas, med sitt radnummer i filen (från ett).
#[derive(Debug, Clone)]
pub struct LastRad {
    pub rad: usize,
    pub data: ImporteradRad,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OlastRad {
    pub rad: usize,
    pub text: String,
    pub orsak: String,
}

#[derive(Debug, Clone, Default)]
pub struct Tolkning {
    pub rader: Vec<LastRad>,
    pub olasta: Vec<OlastRad>,
}

impl Tolkning {
    /// Raderna med uppgift om de ska importeras. Utan `valda` tas alla med, och då måste alla gå att läsa.
    pub fn valj(self, valda: Option<&[usize]>) -> Result<Vec<(ImporteradRad, bool)>> {
        let Some(valda) = valda else {
            if let Some(o) = self.olasta.first() {
                return Err(Fel::regel(format!("Rad {}: {}", o.rad, o.orsak)));
            }
            return Ok(self.rader.into_iter().map(|r| (r.data, true)).collect());
        };
        if valda.is_empty() {
            return Err(Fel::regel("Välj minst en rad"));
        }
        if let Some(saknas) = valda.iter().find(|v| !self.rader.iter().any(|r| r.rad == **v)) {
            return Err(Fel::regel(format!("Rad {saknas} går inte att läsa")));
        }
        Ok(self.rader.into_iter().map(|r| { let vald = valda.contains(&r.rad); (r.data, vald) }).collect())
    }
}

/// Datum som bankerna skriver dem. Format där dag och månad kan förväxlas tas inte emot.
fn tolka_datum(s: &str) -> Option<NaiveDate> {
    let s = s.trim();
    let format = match s.len() {
        8 if s.bytes().all(|b| b.is_ascii_digit()) => "%Y%m%d",
        10 if s.contains('/') => "%Y/%m/%d",
        _ => "%Y-%m-%d",
    };
    NaiveDate::parse_from_str(s, format).ok().filter(|d| (1990..2100).contains(&d.year()))
}

/// Posterna i en CSV-fil med radnumret där de börjar.
pub(crate) type Poster = Vec<(usize, csv::Result<csv::StringRecord>)>;

pub(crate) fn poster(innehall: &str, avgransare: u8) -> Poster {
    // Annars räknas radslutet i en Windows-fil till nästa post, som då får ett för lågt radnummer
    let innehall = innehall.replace("\r\n", "\n");
    let mut lasare = csv::ReaderBuilder::new()
        .delimiter(avgransare)
        .flexible(true)
        .has_headers(false)
        .from_reader(innehall.trim_start_matches('\u{feff}').as_bytes());
    let mut ut = Vec::new();
    let mut post = csv::StringRecord::new();
    loop {
        let fore = lasare.position().line() as usize;
        match lasare.read_record(&mut post) {
            Ok(false) => return ut,
            Ok(true) => ut.push((post.position().map_or(fore, |p| p.line() as usize), Ok(post.clone()))),
            Err(e) => ut.push((fore, Err(e))),
        }
    }
}

/// Slår ihop eventuell referenskolumn och textkolumn (`"12345 – Överföring via internet"`).
/// Är de lika (skiftlägesokänsligt) eller en av dem tom skrivs texten bara en gång.
fn sla_ihop_text(referens: &str, text: &str) -> String {
    let r = referens.trim();
    let t = text.trim();
    if r.is_empty() {
        t.to_string()
    } else if t.is_empty() || r.to_lowercase() == t.to_lowercase() {
        r.to_string()
    } else {
        format!("{r} – {t}")
    }
}

/// Tolkar en CSV-fil. Rader till och med `rubrikrad` hoppas över.
pub fn las_csv(innehall: &str, avgransare: u8, k: Kolumner, rubrikrad: usize) -> Tolkning {
    las_poster(poster(innehall, avgransare), char::from(avgransare), k, rubrikrad)
}

/// Tolkar en Excel-fil (.xlsx). Rader till och med `rubrikrad` hoppas över.
pub fn las_xlsx(data: &[u8], k: Kolumner, rubrikrad: usize) -> Result<Tolkning> {
    Ok(las_poster(xlsx_poster(data)?, ';', k, rubrikrad))
}

fn las_poster(alla: Poster, avgransare: char, k: Kolumner, rubrikrad: usize) -> Tolkning {
    let mut ut = Tolkning::default();
    for (rad, post) in alla.into_iter().filter(|(rad, _)| *rad > rubrikrad) {
        let post = match post {
            Ok(p) => p,
            Err(e) => {
                ut.olasta.push(OlastRad { rad, text: String::new(), orsak: e.to_string() });
                continue;
            }
        };
        let falt = |i: usize| post.get(i).unwrap_or("").trim();
        let (datum, belopp) = (falt(k.datum), falt(k.belopp));
        if datum.is_empty() && belopp.is_empty() {
            continue;
        }
        let tolkad = || -> Result<ImporteradRad> {
            let text = match k.referens {
                Some(ref_col) if ref_col != k.text => sla_ihop_text(falt(ref_col), falt(k.text)),
                _ => falt(k.text).to_string(),
            };
            Ok(ImporteradRad {
                datum: tolka_datum(datum).ok_or_else(|| Fel::regel(format!("ogiltigt datum '{datum}'")))?,
                transaktionsdatum: None,
                text,
                ore: Ore::parse_kr(belopp)?,
                saldo_ore: match k.saldo.map(falt) {
                    Some(s) if !s.is_empty() => Some(Ore::parse_kr(s)?),
                    _ => None,
                },
            })
        };
        match tolkad() {
            Ok(data) => ut.rader.push(LastRad { rad, data }),
            Err(e) => {
                let sep = avgransare.to_string();
                let text = post.iter().collect::<Vec<_>>().join(&sep);
                ut.olasta.push(OlastRad { rad, text, orsak: e.to_string() });
            }
        }
    }
    ut
}

/// Formaterar en Excel-cell till text med exakta ören för flyttal och `ÅÅÅÅ-MM-DD` för Excel-datum.
fn excel_cell(cell: &Data) -> String {
    match cell {
        Data::Empty | Data::Error(_) => String::new(),
        Data::String(s) => s.trim().to_string(),
        Data::Int(i) => i.to_string(),
        Data::Float(f) => {
            if !f.is_finite() {
                return String::new();
            }
            // Heltal (t.ex. kontonummer, referens, radnummer eller jämna belopp) utan decimaler
            if (f - f.round()).abs() < 1e-9 && f.abs() < 1e15 {
                return (f.round() as i64).to_string();
            }
            // Belopp med upp till två decimaler avrundas exakt till ören (undviker flyttalsbrus)
            let ore_f = f * 100.0;
            if (ore_f - ore_f.round()).abs() < 1e-6 && ore_f.abs() < 1e15 {
                let ore = ore_f.round() as i64;
                let tecken = if ore < 0 { "-" } else { "" };
                let abs = ore.unsigned_abs();
                return format!("{tecken}{}.{:02}", abs / 100, abs % 100);
            }
            format!("{f}")
        }
        Data::DateTime(dt) => dt
            .as_datetime()
            .map(|d| d.date().format("%Y-%m-%d").to_string())
            .unwrap_or_default(),
        Data::DateTimeIso(s) => s.get(..10).unwrap_or(s).trim().to_string(),
        Data::Bool(b) => b.to_string(),
        Data::DurationIso(s) => s.trim().to_string(),
    }
}

/// Validerar att en `.xlsx`-fil inte är en zip-bomb och läser ut första bladets icke-tomma rader som [`Poster`].
fn xlsx_poster(data: &[u8]) -> Result<Poster> {
    if data.len() > MAX_XLSX_BYTES {
        return Err(Fel::regel("Excel-filen är för stor (högst 10 MB)"));
    }
    let mut arkiv = ZipArchive::new(Cursor::new(data))
        .map_err(|_| Fel::regel("Filen är inte en giltig Excel-fil (.xlsx)"))?;
    if arkiv.len() > MAX_XLSX_POSTER {
        return Err(Fel::regel("Excel-filen innehåller för många delar och kan inte läsas in"));
    }
    let mut total_uppackad: u64 = 0;
    let mut har_workbook = false;
    for i in 0..arkiv.len() {
        let fil = arkiv
            .by_index_raw(i)
            .map_err(|_| Fel::regel("Filen är inte en giltig Excel-fil (.xlsx)"))?;
        if fil.name() == "xl/workbook.xml" {
            har_workbook = true;
        }
        total_uppackad = total_uppackad
            .checked_add(fil.size())
            .ok_or_else(|| Fel::regel("Excel-filen är för stor när den packas upp"))?;
        if total_uppackad > MAX_XLSX_UPPACKAD {
            return Err(Fel::regel("Excel-filen är för stor när den packas upp (högst 50 MB)"));
        }
    }
    if !har_workbook {
        return Err(Fel::regel("Filen är inte en giltig Excel-fil (.xlsx)"));
    }

    let mut bok: Xlsx<_> = Xlsx::new(Cursor::new(data))
        .map_err(|_| Fel::regel("Excel-filen kunde inte öppnas"))?;
    let blad = bok
        .worksheet_range_at(0)
        .ok_or_else(|| Fel::regel("Excel-filen saknar kalkylblad"))?
        .map_err(|_| Fel::regel("Kalkylbladet i Excel-filen kunde inte läsas"))?;

    let start_rad = blad.start().map_or(0, |(r, _)| r as usize);
    let mut ut = Vec::new();
    for (idx, rad) in blad.rows().enumerate() {
        let celler: Vec<String> = rad.iter().map(excel_cell).collect();
        if celler.iter().all(|c| c.is_empty()) {
            continue;
        }
        ut.push((start_rad + idx + 1, Ok(csv::StringRecord::from(celler))));
    }
    Ok(ut)
}

/// Känner igen kolumnrubriker som följer med när man kopierar en tabell från internetbanken
/// (Swedbank dubblerar ofta rubriktexten, t.ex. `"TransaktionerTransaktioner"` eller `"SaldoSaldo"`).
fn ar_klistrad_rubrik(rad: &str) -> bool {
    let s = rad.trim().to_lowercase();
    if s.is_empty() {
        return false;
    }
    let halva = if s.len().is_multiple_of(2) {
        let mitt = s.len() / 2;
        if s.is_char_boundary(mitt) && s[..mitt] == s[mitt..] {
            &s[..mitt]
        } else {
            s.as_str()
        }
    } else {
        s.as_str()
    };
    matches!(
        halva,
        "transaktioner"
            | "transaktion"
            | "transaktionsdatum"
            | "transaktionsdag"
            | "bokföringsdatum"
            | "bokföringsdag"
            | "datum"
            | "belopp"
            | "saldo"
            | "bokfört saldo"
            | "beskrivning"
            | "referens"
            | "text"
            | "meddelande"
    )
}

/// Tolkar flerradiga bankhändelser kopierade från t.ex. Swedbanks internetbank, där varje fält
/// (text, transaktionsdatum, bokföringsdatum, belopp, valfritt saldo) står på en egen rad.
/// Vid två datum används det andra (bokföringsdatum), precis som i CSV-importen.
fn las_klistrad_flerradig(text: &str) -> Tolkning {
    let belopp_re = Regex::new(r"^[-−+]?\d[\d\p{Zs}]*[,.]\d{2}$").expect("giltigt regex");
    let ar_rad_belopp = |s: &str| belopp_re.is_match(s.trim());

    let rader: Vec<(usize, &str)> = text
        .lines()
        .enumerate()
        .map(|(i, l)| (i + 1, l.trim()))
        .filter(|(_, l)| !l.is_empty())
        .collect();

    let mut ut = Tolkning::default();
    let mut i = 0usize;
    let mut sett_handelse = false;

    while i < rader.len() {
        let (rad_nr, rad_text) = rader[i];

        // Hoppa över kolumnrubriker (särskilt överst från internetbanken)
        if !sett_handelse && ar_klistrad_rubrik(rad_text) {
            i += 1;
            continue;
        }

        // En händelse börjar med en textrad (varken datum eller belopp) följt av 1–2 datum och 1–2 belopp
        if tolka_datum(rad_text).is_none() && !ar_rad_belopp(rad_text) {
            let mut j = i + 1;
            let mut datum_lista = Vec::new();
            while j < rader.len() && datum_lista.len() < 2 {
                if let Some(d) = tolka_datum(rader[j].1) {
                    datum_lista.push(d);
                    j += 1;
                } else {
                    break;
                }
            }
            if !datum_lista.is_empty() && j < rader.len() && ar_rad_belopp(rader[j].1) {
                if let Ok(ore) = Ore::parse_kr(rader[j].1) {
                    j += 1;
                    let saldo_ore = if j < rader.len() && ar_rad_belopp(rader[j].1) {
                        match Ore::parse_kr(rader[j].1) {
                            Ok(s) => {
                                j += 1;
                                Some(s)
                            }
                            Err(_) => None,
                        }
                    } else {
                        None
                    };
                    // Vid två datum är det andra bokföringsdatum (samma val som för CSV-filen),
                    // men det första sparas som transaktionsdatum så dubblettkontrollen känner igen båda.
                    let datum = *datum_lista.last().expect("minst ett datum");
                    let transaktionsdatum = (datum_lista.len() == 2 && datum_lista[0] != datum).then_some(datum_lista[0]);
                    ut.rader.push(LastRad {
                        rad: rad_nr,
                        data: ImporteradRad {
                            datum,
                            transaktionsdatum,
                            text: rad_text.to_string(),
                            ore,
                            saldo_ore,
                        },
                    });
                    sett_handelse = true;
                    i = j;
                    continue;
                }
            }
        }

        ut.olasta.push(OlastRad {
            rad: rad_nr,
            text: rad_text.to_string(),
            orsak: "Raden har inte datum, text och belopp".to_string(),
        });
        i += 1;
    }

    ut
}

/// Tolkar inklistrad text: antingen en rad per händelse (`ÅÅÅÅ-MM-DD Text Belopp [Saldo]`)
/// eller flerradiga block kopierade från internetbanken (t.ex. Swedbank).
pub fn las_klistrad(text: &str) -> Tolkning {
    // Mellanslag skiljer tusental men aldrig tabb, annars blir "Faktura 2 <tabb> 125,00" till 2 125,00
    let re = Regex::new(r"^(\d{4}-\d{2}-\d{2})\s+(.+?)\s+([-−+]?\d[\d\p{Zs}]*[,.]\d{2})(?:\s+([-−+]?\d[\d\p{Zs}]*[,.]\d{2}))?$")
        .expect("giltigt regex");
    let mut ut = Tolkning::default();
    for (i, hel) in text.lines().enumerate() {
        let (rad, hel) = (i + 1, hel.trim());
        if hel.is_empty() {
            continue;
        }
        let tolkad = || -> Result<ImporteradRad> {
            let c = re.captures(hel).ok_or_else(|| Fel::regel("Raden har inte datum, text och belopp"))?;
            Ok(ImporteradRad {
                datum: tolka_datum(&c[1]).ok_or_else(|| Fel::regel(format!("Ogiltigt datum: {}", &c[1])))?,
                transaktionsdatum: None,
                text: c[2].trim().to_string(),
                ore: Ore::parse_kr(&c[3])?,
                saldo_ore: c.get(4).map(|m| Ore::parse_kr(m.as_str())).transpose()?,
            })
        };
        match tolkad() {
            Ok(data) => ut.rader.push(LastRad { rad, data }),
            Err(e) => ut.olasta.push(OlastRad { rad, text: hel.to_string(), orsak: e.to_string() }),
        }
    }
    if ut.rader.is_empty() {
        let fler = las_klistrad_flerradig(text);
        if !fler.rader.is_empty() {
            return fler;
        }
    }
    ut
}

pub(crate) const AVGRANSARE: [u8; 4] = *b";\t,|";

/// Ett belopp med ören eller tecken, till skillnad från ett kontonummer eller en referens.
fn ar_belopp(s: &str) -> bool {
    let s = s.trim();
    s.bytes().any(|b| b.is_ascii_digit()) && Ore::parse_kr(s).is_ok()
}

fn har_datum(p: &csv::StringRecord) -> bool {
    p.iter().any(|f| tolka_datum(f).is_some())
}

/// En rad med en affärshändelse har ett datum och ett belopp.
fn ar_datarad(p: &csv::StringRecord) -> bool {
    p.len() >= 3 && har_datum(p) && p.iter().any(|f| tolka_datum(f).is_none() && ar_belopp(f))
}

fn gissa_avgransare(innehall: &str) -> u8 {
    let mut bast = (0, b';');
    for a in AVGRANSARE {
        let antal = poster(innehall, a).iter().filter(|(_, p)| p.as_ref().is_ok_and(ar_datarad)).count();
        if antal > bast.0 {
            bast = (antal, a);
        }
    }
    bast.1
}

/// Kolumnen vars rubrik passar bäst. Namnen står i den ordning de föredras.
fn med_rubrik(rubriker: &[String], namn: &[&str], duger: impl Fn(usize) -> bool) -> Option<usize> {
    let sma: Vec<String> = rubriker.iter().map(|r| r.trim().to_lowercase()).collect();
    let hitta = |passar: &dyn Fn(&str, &str) -> bool| {
        namn.iter().find_map(|n| (0..sma.len()).find(|&i| passar(&sma[i], n) && duger(i)))
    };
    hitta(&|r, n| r == n).or_else(|| hitta(&|r, n| r.contains(n)))
}

fn gissa_kolumner(rubriker: &[String], data: &[&csv::StringRecord]) -> Option<Kolumner> {
    let antal = data.iter().map(|p| p.len()).max()?;
    let alla = |i: usize, f: &dyn Fn(&str) -> bool| {
        let mut ifyllda = data.iter().filter_map(|p| p.get(i)).map(str::trim).filter(|s| !s.is_empty()).peekable();
        ifyllda.peek().is_some() && ifyllda.all(f)
    };
    let datumkolumn = |i: usize| alla(i, &|s| tolka_datum(s).is_some());
    let beloppskolumn = |i: usize| !datumkolumn(i) && alla(i, &ar_belopp);

    let datum = med_rubrik(rubriker, &["bokföringsdag", "bokföringsdatum", "bokförd", "transaktionsdatum", "transaktionsdag", "datum", "date"], datumkolumn)
        .or_else(|| (0..antal).find(|&i| datumkolumn(i)))?;
    let saldo = med_rubrik(rubriker, &["bokfört saldo", "saldo", "balance"], beloppskolumn);
    let belopp = med_rubrik(rubriker, &["belopp", "amount", "insättning/uttag"], |i| Some(i) != saldo && beloppskolumn(i))
        .or_else(|| {
            let med_oren = |s: &str| s.contains([',', '.', '-', '−']);
            (0..antal).find(|&i| Some(i) != saldo && beloppskolumn(i) && data.iter().any(|p| p.get(i).is_some_and(med_oren)))
        })?;
    let ledig = |i: usize| i != datum && i != belopp && Some(i) != saldo;
    let text = med_rubrik(rubriker, &["beskrivning", "text", "transaktion", "rubrik", "meddelande", "mottagare", "namn", "referens", "description"], |i| {
        ledig(i) && !datumkolumn(i) && !beloppskolumn(i)
    })
    .or_else(|| {
        let bokstaver = |i: usize| data.iter().filter_map(|p| p.get(i)).flat_map(str::chars).filter(|c| c.is_alphabetic()).count();
        (0..antal).filter(|&i| ledig(i)).max_by_key(|&i| (bokstaver(i), std::cmp::Reverse(i)))
    })?;
    let referens = med_rubrik(rubriker, &["referens", "ref", "reference"], |i| {
        ledig(i) && i != text && !datumkolumn(i)
    });
    Some(Kolumner { datum, text, belopp, saldo, referens })
}

/// Vad som ska förhandsgranskas. Det som utelämnas gissas.
#[derive(Debug, Clone, Default)]
pub struct Granskning<'a> {
    pub innehall: &'a str,
    pub konto: u16,
    pub avgransare: Option<u8>,
    pub rubrikrad: Option<usize>,
    pub kolumner: Option<Kolumner>,
}

/// En redan inläst bankrad som den granskade raden liknar eller matchar med annan text eller annat datum.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LiknarRad {
    pub id: i64,
    pub datum: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saldo_ore: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GranskadRad {
    /// Radnumret i filen. Används i `valda` vid importen.
    pub rad: usize,
    #[serde(flatten)]
    pub data: ImporteradRad,
    /// Raden är redan importerad.
    pub finns: bool,
    /// Befintlig rad med samma konto, datum och belopp men annan text (trolig dubblett, eller matchad via saldo).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub liknar: Option<LiknarRad>,
}

/// Hur en CSV-fil har tolkats.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Filform {
    pub avgransare: char,
    /// Raden med rubrikerna. Noll om filen saknar rubriker.
    pub rubrikrad: usize,
    pub rubriker: Vec<String>,
    /// De första raderna som de står i filen.
    pub prov: Vec<Vec<String>>,
    pub kolumner: Option<Kolumner>,
    /// `valda`, `sparade`, `gissade` eller `saknas`.
    pub kalla: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Forhandsgranskning {
    /// Saknas för inklistrad text.
    pub fil: Option<Filform>,
    pub rader: Vec<GranskadRad>,
    pub olasta: Vec<OlastRad>,
    pub varningar: Vec<String>,
    /// Om filen eller raderna verkar höra till ett annat av företagets bankkonton.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreslaget_konto: Option<u16>,
}

const MAX_SALDOVARNINGAR: usize = 5;

/// Jämför varje rads saldo med raden intill. Banken kan ha den senaste raden först eller sist.
fn saldovarningar(rader: &[LastRad]) -> Vec<String> {
    let glapp = |senaste_forst: bool| -> Vec<(usize, usize)> {
        rader
            .windows(2)
            .filter_map(|par| {
                let (a, b) = (&par[0], &par[1]);
                let (sa, sb) = (a.data.saldo_ore?.raw(), b.data.saldo_ore?.raw());
                let stammer = if senaste_forst { sa - a.data.ore.raw() == sb } else { sa + b.data.ore.raw() == sb };
                (!stammer).then_some((a.rad, b.rad))
            })
            .collect()
    };
    let (sist, forst) = (glapp(false), glapp(true));
    let glappen = if forst.len() < sist.len() { forst } else { sist };
    let jamforda = rader.windows(2).filter(|p| p.iter().all(|r| r.data.saldo_ore.is_some())).count();
    if glappen.len() > MAX_SALDOVARNINGAR || (jamforda > 2 && glappen.len() * 2 > jamforda) {
        return vec![format!("Saldona går inte ihop på {} ställen. Kontrollera kolumnerna för belopp och saldo.", glappen.len())];
    }
    glappen
        .into_iter()
        .map(|(a, b)| format!("Saldot går inte ihop mellan rad {a} och {b}. En rad kan saknas."))
        .collect()
}

/// Nyckeln i `bankmall`: rubrikerna, så att samma banks filer känns igen. Mallarna delas av alla företag, så en rad
/// med siffror sparas aldrig. Den kan vara en affärshändelse eller ett kontonummer.
fn mallnyckel(rubriker: &[String]) -> Option<String> {
    let nyckel = rubriker.iter().map(|r| r.trim().to_lowercase()).collect::<Vec<_>>().join("|");
    let bokstaver = nyckel.chars().any(char::is_alphabetic);
    (bokstaver && !nyckel.chars().any(|c| c.is_ascii_digit())).then_some(nyckel)
}

fn formen_fran_poster(alla: Poster, avgransare: char, vald_rubrikrad: Option<usize>) -> (Filform, Poster) {
    let forsta = alla.iter().position(|(_, p)| p.as_ref().is_ok_and(ar_datarad));
    let rubrikrad = match (vald_rubrikrad, forsta) {
        (Some(r), _) => r,
        // Det som står direkt före den första affärshändelsen
        (None, Some(i)) if i > 0 => alla[i - 1].0,
        (None, Some(_)) => 0,
        (None, None) => alla.first().map_or(0, |(rad, _)| *rad),
    };
    let falt = |p: &csv::StringRecord| p.iter().map(|f| f.trim().to_string()).collect::<Vec<_>>();
    let rubriker = alla
        .iter()
        .find(|(rad, _)| *rad == rubrikrad)
        .and_then(|(_, p)| p.as_ref().ok())
        .map(falt)
        .unwrap_or_default();
    let prov = alla.iter().filter(|(rad, _)| *rad > rubrikrad).filter_map(|(_, p)| p.as_ref().ok()).take(5).map(falt).collect();
    let form = Filform { avgransare, rubrikrad, rubriker, prov, kolumner: None, kalla: "saknas".into() };
    (form, alla)
}

fn formen(g: &Granskning<'_>) -> Result<(u8, Filform, Poster)> {
    let avgransare = g.avgransare.unwrap_or_else(|| gissa_avgransare(g.innehall));
    let (form, alla) = formen_fran_poster(poster(g.innehall, avgransare), char::from(avgransare), g.rubrikrad);
    Ok((avgransare, form, alla))
}

/// Avvisar uppenbara binärfiler (PDF, bilder, ZIP/Excel m.fl.) som skickats som CSV eller inklistrad text.
pub fn kontrollera_textinnehall(innehall: &str) -> Result<()> {
    let ren = innehall.trim_start_matches('\u{feff}');
    let ogiltig = || {
        Fel::regel(
            "Filen är inte en textfil (PDF, bilder och binärfiler går inte att läsa som CSV). Välj CSV eller Excel (.xlsx) när du exporterar från banken.",
        )
    };
    if ren.starts_with("%PDF-")
        || ren.starts_with("PK\x03\x04")
        || ren.starts_with("\u{00d0}\u{00cf}\x11\u{00e0}")
        || ren.starts_with("\u{0089}PNG")
        || ren.starts_with("\u{00ff}\u{00d8}\u{00ff}")
        || ren.starts_with("GIF8")
    {
        return Err(ogiltig());
    }
    let mut antal = 0usize;
    let mut kontroll = 0usize;
    for ch in ren.chars().take(8192) {
        if ch == '\0' {
            return Err(ogiltig());
        }
        antal += 1;
        if ch.is_control() && !matches!(ch, '\t' | '\n' | '\r' | '\x0c') {
            kontroll += 1;
        }
    }
    if antal > 0 && kontroll * 50 > antal {
        return Err(ogiltig());
    }
    Ok(())
}

/// Plockar ut bara siffrorna ur ett kontonummer.
fn bara_siffror(s: &str) -> String {
    s.chars().filter(char::is_ascii_digit).collect()
}

/// Jämför två kontonummer utan clearingnummer (4–5 siffror i början), mellanslag och bindestreck.
pub fn samma_kontonummer(a: &str, b: &str) -> bool {
    let mut sa = bara_siffror(a);
    let mut sb = bara_siffror(b);
    if sa.len() < 5 || sb.len() < 5 {
        return false;
    }
    if sa == sb {
        return true;
    }
    if sa.len() < sb.len() {
        std::mem::swap(&mut sa, &mut sb);
    }
    let diff = sa.len() - sb.len();
    (4..=5).contains(&diff) && sa.ends_with(&sb)
}

/// Letar efter ett kontonummer i CSV-filens kolumn `Kontonummer` eller i metadata-rader ovanför rubrikraden.
fn hitta_fil_kontonummer(alla: &Poster, rubrikrad: usize, rubriker: &[String]) -> Option<String> {
    // 1. Kolumn med rubriken "Kontonummer"
    if let Some(col) = med_rubrik(rubriker, &["kontonummer", "account number", "account"], |_| true) {
        for (rad, post) in alla {
            if *rad <= rubrikrad {
                continue;
            }
            if let Ok(p) = post {
                if let Some(v) = p.get(col).map(str::trim).filter(|s| bara_siffror(s).len() >= 5) {
                    return Some(v.to_string());
                }
            }
        }
    }
    // 2. Metadata-rad ovanför rubrikraden (t.ex. "Kontonummer: 1234567890" eller "Kontonummer;1234567890")
    for (rad, post) in alla {
        if *rad >= rubrikrad {
            break;
        }
        let Ok(p) = post else { continue };
        for (i, cell) in p.iter().enumerate() {
            let low = cell.trim().to_lowercase();
            if low.contains("kontonummer") {
                if bara_siffror(cell).len() >= 5 {
                    return Some(cell.trim().to_string());
                }
                if let Some(nasta) = p.get(i + 1).map(str::trim).filter(|s| bara_siffror(s).len() >= 5) {
                    return Some(nasta.to_string());
                }
            }
        }
    }
    None
}

/// Kontrollerar om filen eller raderna verkar höra till ett annat av företagets bankkonton.
async fn kontrollera_fel_konto(
    conn: &mut sqlx::SqliteConnection,
    foretag_id: i64,
    valt_konto: u16,
    fil_kontonr: Option<&str>,
    rader: &[LastRad],
) -> Result<Option<(u16, String)>> {
    let bankkonton: Vec<(i64, String)> = sqlx::query_as(
        "SELECT konto_id, kontonr FROM bankkonto WHERE foretag_id = ? ORDER BY konto_id",
    )
    .bind(foretag_id)
    .fetch_all(&mut *conn)
    .await?;

    // 1. Jämför kontonummer i filen mot företagets sparade bankkonton
    if let Some(nr) = fil_kontonr {
        let stammer_med_valt = bankkonton
            .iter()
            .any(|(k, knr)| *k == i64::from(valt_konto) && samma_kontonummer(nr, knr));
        if !stammer_med_valt {
            if let Some((annat, knr)) = bankkonton
                .iter()
                .find(|(k, knr)| *k != i64::from(valt_konto) && samma_kontonummer(nr, knr))
            {
                let annat_u16 = *annat as u16;
                return Ok(Some((
                    annat_u16,
                    format!(
                        "Filen verkar höra till bankkonto {annat_u16} ({knr}), inte {valt_konto}. Kontrollera kontot innan du lägger in raderna."
                    ),
                )));
            }
        }
    }

    // 2. Finns de flesta raderna redan på ett annat konto med samma belopp och saldo?
    let med_saldo: Vec<&ImporteradRad> = rader.iter().map(|r| &r.data).filter(|r| r.saldo_ore.is_some()).collect();
    if med_saldo.len() < 2 {
        return Ok(None);
    }
    let mut traffe_per_konto: std::collections::BTreeMap<u16, usize> = std::collections::BTreeMap::new();
    for r in &med_saldo {
        let saldo = r.saldo_ore.expect("har saldo").raw();
        let traffar: Vec<(i64,)> = sqlx::query_as(
            "SELECT DISTINCT i.konto_id FROM banktransaktion t JOIN bankimport i ON i.id = t.imp_id \
             WHERE i.foretag_id = ? AND i.konto_id <> ? AND t.ore = ? AND t.saldo_ore = ?",
        )
        .bind(foretag_id)
        .bind(i64::from(valt_konto))
        .bind(r.ore.raw())
        .bind(saldo)
        .fetch_all(&mut *conn)
        .await?;
        for (k,) in traffar {
            *traffe_per_konto.entry(k as u16).or_insert(0) += 1;
        }
    }
    if let Some((&annat, &antal)) = traffe_per_konto.iter().max_by_key(|(_, &n)| n) {
        if antal >= 2 && antal * 2 > med_saldo.len() {
            return Ok(Some((
                annat,
                format!(
                    "{antal} av {} rader finns redan på bankkonto {annat} med samma belopp och saldo. Kontrollera att du har valt rätt bankkonto.",
                    med_saldo.len()
                ),
            )));
        }
    }
    Ok(None)
}

/// Läser en CSV-fil och visar hur den skulle importeras. Sparar inget.
pub async fn granska_csv(db: &Db, ctx: &ForetagCtx, g: &Granskning<'_>) -> Result<Forhandsgranskning> {
    kontrollera_textinnehall(g.innehall)?;
    let (avgransare, form, alla) = formen(g)?;
    granska_poster(db, ctx, g.konto, form, alla, char::from(avgransare), g.kolumner).await
}

/// Läser en Excel-fil (.xlsx) och visar hur den skulle importeras. Sparar inget.
pub async fn granska_xlsx(
    db: &Db,
    ctx: &ForetagCtx,
    konto: u16,
    data: &[u8],
    rubrikrad: Option<usize>,
    kolumner: Option<Kolumner>,
) -> Result<Forhandsgranskning> {
    let (form, alla) = formen_fran_poster(xlsx_poster(data)?, ';', rubrikrad);
    granska_poster(db, ctx, konto, form, alla, ';', kolumner).await
}

async fn granska_poster(
    db: &Db,
    ctx: &ForetagCtx,
    konto: u16,
    mut form: Filform,
    alla: Poster,
    avgransare: char,
    valda_kolumner: Option<Kolumner>,
) -> Result<Forhandsgranskning> {
    let fil_kontonr = hitta_fil_kontonummer(&alla, form.rubrikrad, &form.rubriker);
    let sparade = match mallnyckel(&form.rubriker) {
        Some(nyckel) if valda_kolumner.is_none() => {
            let rad: Option<(String,)> = sqlx::query_as("SELECT kolumner FROM bankmall WHERE rubriker = ?")
                .bind(nyckel)
                .fetch_optional(db.pool())
                .await?;
            rad.and_then(|(k,)| serde_json::from_str::<Kolumner>(&k).ok())
        }
        _ => None,
    };
    let (kolumner, kalla) = if valda_kolumner.is_some() {
        (valda_kolumner, "valda")
    } else if sparade.is_some() {
        (sparade, "sparade")
    } else {
        let data: Vec<&csv::StringRecord> = alla
            .iter()
            .filter(|(rad, _)| *rad > form.rubrikrad)
            .filter_map(|(_, p)| p.as_ref().ok())
            .filter(|p| ar_datarad(p))
            .collect();
        let gissade = gissa_kolumner(&form.rubriker, &data);
        (gissade, if gissade.is_some() { "gissade" } else { "saknas" })
    };
    form.kolumner = kolumner;
    form.kalla = kalla.into();
    let tolkning = kolumner.map(|k| las_poster(alla, avgransare, k, form.rubrikrad)).unwrap_or_default();
    granskat(db, ctx, konto, Some(form), tolkning, fil_kontonr.as_deref()).await
}

/// Läser inklistrad text och visar hur den skulle importeras. Sparar inget.
pub async fn granska_klistrad(db: &Db, ctx: &ForetagCtx, konto: u16, text: &str) -> Result<Forhandsgranskning> {
    kontrollera_textinnehall(text)?;
    granskat(db, ctx, konto, None, las_klistrad(text), None).await
}

async fn granskat(
    db: &Db,
    ctx: &ForetagCtx,
    konto: u16,
    fil: Option<Filform>,
    t: Tolkning,
    fil_kontonr: Option<&str>,
) -> Result<Forhandsgranskning> {
    let mut varningar = saldovarningar(&t.rader);
    let mut conn = db.pool().acquire().await?;
    let mut foreslaget_konto = None;
    if let Some((annat, varning)) = kontrollera_fel_konto(&mut conn, ctx.id(), konto, fil_kontonr, &t.rader).await? {
        foreslaget_konto = Some(annat);
        varningar.insert(0, varning);
    }
    let refs: Vec<&ImporteradRad> = t.rader.iter().map(|r| &r.data).collect();
    let statusar = klassificera_rader(&mut conn, ctx.id(), konto, &refs).await?;
    let rader = t
        .rader
        .into_iter()
        .zip(statusar)
        .map(|(LastRad { rad, data }, status)| {
            let (finns, liknar) = match status {
                DubblettStatus::Ny => (false, None),
                DubblettStatus::Finns(None) => (true, None),
                DubblettStatus::Finns(Some(b)) => (true, Some(LiknarRad { id: b.id, datum: b.datum, text: b.text, saldo_ore: b.saldo_ore })),
                DubblettStatus::Liknar(b) => (false, Some(LiknarRad { id: b.id, datum: b.datum, text: b.text, saldo_ore: b.saldo_ore })),
            };
            GranskadRad { rad, data, finns, liknar }
        })
        .collect();
    Ok(Forhandsgranskning { fil, rader, olasta: t.olasta, varningar, foreslaget_konto })
}

/// Sparar kolumnvalet, så att nästa fil med samma rubriker känns igen. Gör inget om filen saknar rubriker.
pub async fn spara_kolumnval(db: &Db, ctx: &ForetagCtx, g: &Granskning<'_>, kolumner: Kolumner) -> Result<()> {
    let (_, form, _) = formen(g)?;
    spara_kolumnval_rubriker(db, ctx, &form.rubriker, kolumner).await
}

/// Sparar kolumnvalet för en Excel-fil (.xlsx).
pub async fn spara_kolumnval_xlsx(
    db: &Db,
    ctx: &ForetagCtx,
    data: &[u8],
    rubrikrad: Option<usize>,
    kolumner: Kolumner,
) -> Result<()> {
    let (form, _) = formen_fran_poster(xlsx_poster(data)?, ';', rubrikrad);
    spara_kolumnval_rubriker(db, ctx, &form.rubriker, kolumner).await
}

async fn spara_kolumnval_rubriker(db: &Db, ctx: &ForetagCtx, rubriker: &[String], kolumner: Kolumner) -> Result<()> {
    let Some(nyckel) = mallnyckel(rubriker) else { return Ok(()) };
    let json = serde_json::to_string(&kolumner)?;
    let mut tx = db.begin_handelse(ctx, "spara_kolumnval").await?;
    let andrat = sqlx::query(
        "INSERT INTO bankmall (rubriker, kolumner) VALUES (?, ?) \
         ON CONFLICT (rubriker) DO UPDATE SET kolumner = excluded.kolumner WHERE kolumner <> excluded.kolumner",
    )
    .bind(nyckel)
    .bind(json)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if andrat == 0 {
        return tx.rollback().await;
    }
    tx.commit().await
}
