//! Kärntyper för Grundbok.
//!
//! Alla belopp är heltal i ören (`Ore(i64)`), debet är plus och kredit är minus.

use std::fmt;
use std::ops::{Add, AddAssign, Neg, Sub, SubAssign};
use std::sync::atomic::{AtomicI64, Ordering};

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use num_rational::Ratio;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Domänfel från bokföringsmotorn. Visas direkt för användaren eller som HTTP 400/409.
#[derive(Debug, Error)]
pub enum Fel {
    #[error("{0}")]
    Regel(String),

    #[error("Behörighet saknas: {0}")]
    Obehorig(String),

    #[error("Hittades inte: {0}")]
    Saknas(String),

    #[error("Konflikt: {0}")]
    Konflikt(String),

    #[error("Databasfel: {0}")]
    Databas(#[from] sqlx::Error),

    #[error("Filfel: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON-fel: {0}")]
    Json(#[from] serde_json::Error),
}

impl Fel {
    pub fn regel(msg: impl Into<String>) -> Self {
        Self::Regel(msg.into())
    }
    pub fn saknas(msg: impl Into<String>) -> Self {
        Self::Saknas(msg.into())
    }
    pub fn obehorig(msg: impl Into<String>) -> Self {
        Self::Obehorig(msg.into())
    }
    pub fn konflikt(msg: impl Into<String>) -> Self {
        Self::Konflikt(msg.into())
    }
}

pub type Result<T> = std::result::Result<T, Fel>;

/// Belopp i ören (heltal). Debet är plus, kredit är minus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize, sqlx::Type)]
#[serde(transparent)]
#[sqlx(transparent)]
pub struct Ore(pub i64);

impl Ore {
    pub const ZERO: Self = Self(0);

    pub const fn new(ore: i64) -> Self {
        Self(ore)
    }

    pub const fn raw(self) -> i64 {
        self.0
    }

    pub const fn abs(self) -> Self {
        Self(self.0.abs())
    }

    pub const fn is_zero(self) -> bool {
        self.0 == 0
    }

    /// Returnerar debetbelopp om positivt, annars None.
    pub const fn debet(self) -> Option<Self> {
        if self.0 > 0 { Some(self) } else { None }
    }

    /// Returnerar kreditbelopp (som positivt belopp) om negativt, annars None.
    pub const fn kredit(self) -> Option<Self> {
        if self.0 < 0 { Some(Self(-self.0)) } else { None }
    }

    /// Formaterar som svenskt krontal, t.ex. `"1 250,00"` eller `"-50,00"`.
    pub fn kr(self) -> String {
        let sign = if self.0 < 0 { "-" } else { "" };
        let abs = self.0.unsigned_abs();
        let whole = abs / 100;
        let frac = abs % 100;
        let s = whole.to_string();
        let mut out = String::with_capacity(s.len() + s.len() / 3 + 5);
        out.push_str(sign);
        let len = s.len();
        for (i, ch) in s.chars().enumerate() {
            if i > 0 && (len - i).is_multiple_of(3) {
                out.push('\u{00a0}');
            }
            out.push(ch);
        }
        out.push(',');
        out.push_str(&format!("{frac:02}"));
        out
    }

    /// Formaterar som decimalsträng med punkt för API/SIE, t.ex. `"1250.00"`.
    pub fn decimal_str(self) -> String {
        let sign = if self.0 < 0 { "-" } else { "" };
        let abs = self.0.unsigned_abs();
        format!("{sign}{}.{:02}", abs / 100, abs % 100)
    }

    /// Parsar en sträng i kronor (t.ex. `"1 250,50"`, `"-12.34"`, `"100"`) till `Ore`.
    pub fn parse_kr(input: &str) -> Result<Self> {
        let cleaned: String = input
            .trim()
            .replace([' ', '\u{00a0}', '\t'], "")
            .replace('−', "-")
            .replace(',', ".");
        if cleaned.is_empty() {
            return Err(Fel::regel("Ange ett belopp"));
        }
        let (neg, rest) = match cleaned.strip_prefix('-') {
            Some(r) => (true, r),
            None => (false, cleaned.strip_prefix('+').unwrap_or(&cleaned)),
        };
        if rest.is_empty() {
            return Err(Fel::regel(format!("Ogiltigt belopp: {input}")));
        }
        let mut parts = rest.split('.');
        let whole_str = parts.next().unwrap_or("");
        let frac_str = parts.next();
        if parts.next().is_some() {
            return Err(Fel::regel(format!("Ogiltigt belopp: {input}")));
        }
        let whole: i64 = if whole_str.is_empty() {
            0
        } else {
            whole_str
                .parse()
                .map_err(|_| Fel::regel(format!("Ogiltigt belopp: {input}")))?
        };
        let frac: i64 = match frac_str {
            None | Some("") => 0,
            Some(f) if f.len() == 1 => {
                f.parse::<i64>()
                    .map_err(|_| Fel::regel(format!("Ogiltigt belopp: {input}")))?
                    * 10
            }
            Some(f) if f.len() == 2 => f
                .parse::<i64>()
                .map_err(|_| Fel::regel(format!("Ogiltigt belopp: {input}")))?,
            Some(f) => {
                // Avrunda halvt uppåt vid fler än 2 decimaler
                if !f.chars().all(|c| c.is_ascii_digit()) {
                    return Err(Fel::regel(format!("Ogiltigt belopp: {input}")));
                }
                let two: i64 = f[..2].parse().unwrap();
                let third: i64 = f[2..3].parse().unwrap();
                if third >= 5 { two + 1 } else { two }
            }
        };
        let total = whole
            .checked_mul(100)
            .and_then(|w| w.checked_add(frac))
            .ok_or_else(|| Fel::regel(format!("Beloppet är för stort: {input}")))?;
        Ok(Self(if neg { -total } else { total }))
    }
}

impl fmt::Display for Ore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.kr())
    }
}

impl Add for Ore {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self(self.0 + rhs.0)
    }
}

impl AddAssign for Ore {
    fn add_assign(&mut self, rhs: Self) {
        self.0 += rhs.0;
    }
}

impl Sub for Ore {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self(self.0 - rhs.0)
    }
}

impl SubAssign for Ore {
    fn sub_assign(&mut self, rhs: Self) {
        self.0 -= rhs.0;
    }
}

impl Neg for Ore {
    type Output = Self;
    fn neg(self) -> Self {
        Self(-self.0)
    }
}

impl std::iter::Sum for Ore {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        Self(iter.map(|o| o.0).sum())
    }
}

/// Avrundar heltal (täljare / nämnare) med half-away-from-zero (svensk standard för öresavrundning).
pub fn avrunda_kvot(taljare: i128, namnare: i128) -> i64 {
    assert!(namnare > 0);
    let neg = taljare < 0;
    let abs_t = taljare.unsigned_abs();
    let abs_n = namnare.unsigned_abs();
    let q = abs_t / abs_n;
    let r = abs_t % abs_n;
    let rounded = if r * 2 >= abs_n { q + 1 } else { q };
    let val = rounded as i64;
    if neg { -val } else { val }
}

/// BAS-kontonummer (1000–9999).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct KontoNr(pub u16);

impl KontoNr {
    pub const fn new(nr: u16) -> Self {
        Self(nr)
    }
    pub const fn raw(self) -> u16 {
        self.0
    }
}

impl fmt::Display for KontoNr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Företagets primärnyckel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ForetagId(pub i64);

/// Delägarandel i handelsbolag (exakt bråktal).
pub type Andel = Ratio<i64>;

/// Bolagsform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Bolagsform {
    Enskild,
    Hb,
    Kb,
    Ab,
}

impl Bolagsform {
    /// Handels- och kommanditbolag, där delägarna har var sitt kapital
    pub fn har_delagare(self) -> bool {
        matches!(self, Self::Hb | Self::Kb)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Enskild => "enskild",
            Self::Hb => "hb",
            Self::Kb => "kb",
            Self::Ab => "ab",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "enskild" => Ok(Self::Enskild),
            "hb" => Ok(Self::Hb),
            "kb" => Ok(Self::Kb),
            "ab" => Ok(Self::Ab),
            other => Err(Fel::regel(format!("Okänd bolagsform: {other}"))),
        }
    }

    pub fn display_sv(self) -> &'static str {
        match self {
            Self::Enskild => "Enskild firma",
            Self::Hb => "Handelsbolag",
            Self::Kb => "Kommanditbolag",
            Self::Ab => "Aktiebolag",
        }
    }

    pub fn juridisk(self) -> bool {
        matches!(self, Self::Hb | Self::Kb | Self::Ab)
    }

    pub fn handels_eller_kommandit(self) -> bool {
        matches!(self, Self::Hb | Self::Kb)
    }
}

/// Bokföringsmetod.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Metod {
    Kontant,
    Faktura,
}

impl Metod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kontant => "kontant",
            Self::Faktura => "faktura",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "kontant" => Ok(Self::Kontant),
            "faktura" => Ok(Self::Faktura),
            other => Err(Fel::regel(format!("Okänd bokföringsmetod: {other}"))),
        }
    }

    pub fn display_sv(self) -> &'static str {
        match self {
            Self::Kontant => "Kontantmetoden",
            Self::Faktura => "Faktureringsmetoden",
        }
    }
}

/// Parsar datum i ISO-format `ÅÅÅÅ-MM-DD`.
pub fn till_datum(s: &str) -> Result<NaiveDate> {
    NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d")
        .map_err(|_| Fel::regel(format!("Ogiltigt datum (ange ÅÅÅÅ-MM-DD): {s}")))
}

static TEST_KLOCKA_UTC_SECS: AtomicI64 = AtomicI64::new(i64::MIN);

fn sista_sondagen(ar: i32, manad: u32) -> NaiveDate {
    let sista = NaiveDate::from_ymd_opt(ar, manad, 31).expect("mars och oktober har 31 dagar");
    let dagar_sen_sondag = sista.weekday().num_days_from_sunday();
    sista - chrono::Duration::days(i64::from(dagar_sen_sondag))
}

/// Returnerar `true` om en UTC-tidpunkt infaller under svensk sommartid (CEST, UTC+2).
/// EU-regeln: sista söndagen i mars kl. 01:00 UTC till sista söndagen i oktober kl. 01:00 UTC.
fn ar_svensk_sommartid(utc: DateTime<Utc>) -> bool {
    let ar = utc.year();
    let start = sista_sondagen(ar, 3)
        .and_hms_opt(1, 0, 0)
        .expect("giltig tid")
        .and_utc();
    let slut = sista_sondagen(ar, 10)
        .and_hms_opt(1, 0, 0)
        .expect("giltig tid")
        .and_utc();
    utc >= start && utc < slut
}

/// Konverterar en UTC-tidpunkt till svenskt lokaldatum (`Europe/Stockholm`, CET/CEST).
pub fn svenskt_datum(utc: DateTime<Utc>) -> NaiveDate {
    svensk_tid(utc).date()
}

fn svensk_tid(utc: DateTime<Utc>) -> chrono::NaiveDateTime {
    let offset_secs = if ar_svensk_sommartid(utc) { 7200 } else { 3600 };
    (utc + chrono::Duration::seconds(offset_secs)).naive_utc()
}

/// Styr klockan (i UTC) för tester. Skicka `None` för att återgå till systemklockan.
pub fn satt_test_tid(utc: Option<DateTime<Utc>>) {
    let val = utc.map_or(i64::MIN, |t| t.timestamp());
    TEST_KLOCKA_UTC_SECS.store(val, Ordering::SeqCst);
}

/// Returnerar dagens datum i svensk tid (`Europe/Stockholm`).
pub fn idag() -> NaiveDate {
    nu_i_sverige().date()
}

/// Datum och klockslag just nu i svensk tid (`Europe/Stockholm`).
pub fn nu_i_sverige() -> chrono::NaiveDateTime {
    let override_secs = TEST_KLOCKA_UTC_SECS.load(Ordering::SeqCst);
    let nu = if override_secs == i64::MIN {
        Utc::now()
    } else {
        DateTime::from_timestamp(override_secs, 0).unwrap_or_else(Utc::now)
    };
    svensk_tid(nu)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ore_parse_and_format() {
        assert_eq!(Ore::parse_kr("1 250,50").unwrap(), Ore(125050));
        assert_eq!(Ore::parse_kr("-42.5").unwrap(), Ore(-4250));
        assert_eq!(Ore::parse_kr("100").unwrap(), Ore(10000));
        assert_eq!(Ore::parse_kr("10,005").unwrap(), Ore(1001));
        assert_eq!(Ore(125050).kr(), "1\u{00a0}250,50");
        assert_eq!(Ore(-5000).decimal_str(), "-50.00");
    }

    #[test]
    fn half_away_from_zero_rounding() {
        assert_eq!(avrunda_kvot(5, 2), 3);
        assert_eq!(avrunda_kvot(-5, 2), -3);
        assert_eq!(avrunda_kvot(4, 2), 2);
    }

    #[test]
    fn svenskt_datum_hanterar_midnatt_vinter_sommar_och_arsskifte() {
        // Vintertid (CET = UTC+1): 23:30 UTC är 00:30 nästa dag i Stockholm
        let vinter = NaiveDate::from_ymd_opt(2025, 1, 15)
            .unwrap()
            .and_hms_opt(23, 30, 0)
            .unwrap()
            .and_utc();
        assert_eq!(svenskt_datum(vinter), NaiveDate::from_ymd_opt(2025, 1, 16).unwrap());

        // Nyårsafton 23:30 UTC -> 1 januari nästa år i Stockholm
        let nyar = NaiveDate::from_ymd_opt(2025, 12, 31)
            .unwrap()
            .and_hms_opt(23, 30, 0)
            .unwrap()
            .and_utc();
        assert_eq!(svenskt_datum(nyar), NaiveDate::from_ymd_opt(2026, 1, 1).unwrap());

        // Sommartid (CEST = UTC+2): 22:30 UTC är 00:30 nästa dag i Stockholm
        let sommar = NaiveDate::from_ymd_opt(2025, 7, 15)
            .unwrap()
            .and_hms_opt(22, 30, 0)
            .unwrap()
            .and_utc();
        assert_eq!(svenskt_datum(sommar), NaiveDate::from_ymd_opt(2025, 7, 16).unwrap());

        // Före sommartidsomställning (22:30 UTC i februari -> 23:30 samma dag i Stockholm)
        let fore_sommar = NaiveDate::from_ymd_opt(2025, 2, 15)
            .unwrap()
            .and_hms_opt(22, 30, 0)
            .unwrap()
            .and_utc();
        assert_eq!(svenskt_datum(fore_sommar), NaiveDate::from_ymd_opt(2025, 2, 15).unwrap());
    }
}
