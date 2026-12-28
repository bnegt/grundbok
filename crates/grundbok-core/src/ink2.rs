//! Underlag till inkomstdeklaration 2 (INK2R + INK2S) för aktiebolag enligt BAS 2024.

use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::ab;
use crate::ab_bokslut::{self, FONDKONTON};
use crate::db::Db;
use crate::foretag::Rakenskapsar;
use crate::tjanst;
use crate::types::{avrunda_kvot, Ore, Result};

const EJ_AVDRAG_AB: &[u16] = &[6072, 6980, 6982, 6992, 6993, 8423];
/// Skatten på årets resultat. Läggs alltid tillbaka och kan inte ändras.
pub const SKATT: &str = "4.3a";
/// Underskott från tidigare år.
pub const UNDERSKOTT: &str = "4.14a";
const UPPRAKNING: &str = "4.6d";

/// INK2S: (punkt, text, 1 om beloppet läggs till och -1 om det dras av).
pub const JUSTERINGAR: &[(&str, &str, i64)] = &[
    (SKATT, "Skatt på årets resultat", 1),
    ("4.3b", "Nedskrivning av finansiella tillgångar", 1),
    ("4.3c", "Andra bokförda kostnader som inte ska dras av", 1),
    ("4.4a", "Lämnade koncernbidrag som inte är bokförda", -1),
    ("4.4b", "Andra kostnader som ska dras av men inte är bokförda", -1),
    ("4.5a", "Ackordsvinst", -1),
    ("4.5b", "Skattefri utdelning", -1),
    ("4.5c", "Andra bokförda intäkter som inte ska tas upp", -1),
    ("4.6a", "Schablonintäkt på periodiseringsfonder", 1),
    ("4.6b", "Schablonintäkt på fondandelar", 1),
    (UPPRAKNING, "Andra intäkter som ska tas upp men inte är bokförda", 1),
    ("4.9+", "Bokförda avskrivningar på byggnader och markanläggningar", 1),
    ("4.9-", "Skattemässiga avdrag på byggnader och markanläggningar", -1),
    (UNDERSKOTT, "Outnyttjat underskott från tidigare år", -1),
];

/// Statslåneräntan den 30 november året före det år då räkenskapsåret slutar, i hundradels procent (30 kap. 6 a § IL).
const STATSLANERANTA: &[(i32, i64)] =
    &[(2021, 50), (2022, 50), (2023, 194), (2024, 262), (2025, 196), (2026, 255), (2027, 288)];

const EJ_SKATTEPLIKTIGA_AB: &[u16] = &[8314]; // Skattefria ränteintäkter på skattekonto

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ink2Post {
    pub ruta: String,
    pub namn: String,
    pub kronor: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ink2Underlag {
    pub ar: String,
    pub tillgangar: Vec<Ink2Post>,
    pub eget_kapital_och_skulder: Vec<Ink2Post>,
    pub resultat: Vec<Ink2Post>,
    pub bokfort_resultat_fore_skatt_kr: i64,
    pub bokford_skatt_kr: i64,
    pub ej_avdragsgilla_kr: i64,
    pub ej_skattepliktiga_kr: i64,
    pub skattemassigt_resultat_kr: i64,
    /// Överskottet avrundat nedåt till helt tiotal kronor (1 kap. 7 § IL)
    pub skatteunderlag_kr: i64,
    pub beraknad_bolagsskatt_kr: i64,
    pub justeringar: Vec<Skattejustering>,
    /// Underskott som får dras av nästa år
    pub underskott_kvar_kr: i64,
    /// Belopp som programmet inte säkert kan räkna ut
    pub varningar: Vec<String>,
}

/// En rad i INK2S. Beloppen är utan minus, `tecken` visar om de läggs till eller dras av.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skattejustering {
    pub punkt: String,
    pub namn: String,
    pub tecken: i64,
    pub kronor: i64,
    /// Beloppet enligt bokföringen
    pub beraknat_kr: i64,
    pub varfor: String,
    /// Beloppet är sparat för hand
    pub sparat: bool,
}

struct Arsjustering {
    rader: Vec<Skattejustering>,
    /// Skattemässigt resultat. Minus är ett underskott.
    summa: i64,
    varningar: Vec<String>,
}

fn kronor(ore: i64) -> i64 {
    avrunda_kvot(i128::from(ore), 100)
}

fn manader(ar: &Rakenskapsar) -> Result<i64> {
    let (start, slut) = (ar.start_date()?, ar.slut_date()?);
    Ok(i64::from((slut.year() - start.year()) * 12 + slut.month() as i32 - start.month() as i32 + 1))
}

/// Hur många procent av fonden som tas upp vid återföringen. Skattesatsen var högre för år som började
/// 2019 och 2020. `None` för äldre år.
fn aterforingsprocent(avsatt_start: NaiveDate, ar_start: NaiveDate) -> Option<i64> {
    let sankt = NaiveDate::from_ymd_opt(2021, 1, 1)?;
    if avsatt_start < NaiveDate::from_ymd_opt(2019, 1, 1)? {
        None
    } else if avsatt_start < sankt && ar_start >= sankt {
        Some(104)
    } else {
        Some(100)
    }
}

/// Uppräkningen av återförda fonder i kronor, varför, och kontona som inte går att räkna.
async fn upprakning(db: &Db, ar: &Rakenskapsar) -> Result<(i64, String, Vec<String>)> {
    let (mut summa, mut varfor, mut okanda) = (0, Vec::new(), Vec::new());
    let slutar = ab_bokslut::slutar(ar)?;
    let (ar_borjar,): (i64,) =
        sqlx::query_as("SELECT ar_borjar FROM foretag WHERE id = ?").bind(ar.foretag_id).fetch_one(db.pool()).await?;
    for (konto, ore) in ab::aterfort(db, ar.id).await? {
        if ore.raw() <= 0 {
            continue;
        }
        let procent = match ab_bokslut::avsatt_ar(konto, slutar - 1) {
            None => None,
            Some(avsatt) => {
                let kanda: Vec<(NaiveDate,)> =
                    sqlx::query_as("SELECT start FROM rakenskapsar WHERE foretag_id = ? AND substr(slut, 1, 4) = ?")
                        .bind(ar.foretag_id)
                        .bind(avsatt.to_string())
                        .fetch_all(db.pool())
                        .await?;
                let arsskiftet = NaiveDate::from_ymd_opt(avsatt, 1, 1);
                // Ett brutet år kan ha börjat året innan. Det spelar bara roll om procenten skiljer sig.
                let tidigast = if ar_borjar == 1 { arsskiftet } else { NaiveDate::from_ymd_opt(avsatt - 1, 2, 1) };
                let (forsta, sista) = match kanda.as_slice() {
                    [(start,)] => (Some(*start), Some(*start)),
                    _ => (tidigast, arsskiftet),
                };
                let ar_start = ar.start_date()?;
                let procent = |d: Option<NaiveDate>| d.and_then(|d| aterforingsprocent(d, ar_start));
                procent(forsta).filter(|_| procent(forsta) == procent(sista))
            }
        };
        match procent {
            None => okanda.push(konto.to_string()),
            Some(p) if p > 100 => {
                summa += avrunda_kvot(i128::from(ore.raw()) * i128::from(p - 100), 10_000);
                varfor.push(format!("{konto} återförs med {p} %"));
            }
            Some(_) => {}
        }
    }
    Ok((summa, varfor.join(", "), okanda))
}

async fn arets_justeringar(db: &Db, ar: &Rakenskapsar, underskott_fore: i64) -> Result<Arsjustering> {
    let ror = tjanst::rorelser(db, ar.id, None, None, true).await?;
    let summa = |intervall: &[(u16, u16)]| -> i64 {
        intervall.iter().flat_map(|&(a, b)| ror.range(a..=b)).map(|(_, o)| o.raw()).sum()
    };
    let mut varningar = Vec::new();
    let mut forslag: BTreeMap<&str, (i64, String)> = BTreeMap::new();

    let skatt = summa(&[(8900, 8989)]);
    forslag.insert(SKATT, (kronor(skatt.max(0)), "Bokförd skatt".into()));
    let finansiellt = summa(&[(8070, 8089), (8170, 8189), (8270, 8289), (8370, 8389)]);
    forslag.insert("4.3b", (kronor(finansiellt.max(0)), "Bokförda nedskrivningar".into()));

    let konton = |lista: &[u16], tecken: i64| -> (i64, String) {
        let traffar: Vec<(u16, i64)> = lista
            .iter()
            .filter_map(|k| ror.get(k).map(|o| (*k, o.raw() * tecken)))
            .filter(|(_, o)| *o > 0)
            .collect();
        let namn: Vec<String> = traffar.iter().map(|(k, _)| k.to_string()).collect();
        (traffar.iter().map(|(_, o)| o).sum(), format!("Bokfört på {}", namn.join(", ")))
    };
    let (ej_avdrag, varfor) = konton(EJ_AVDRAG_AB, 1);
    forslag.insert("4.3c", (kronor(ej_avdrag), varfor));
    let (ej_skatt, varfor) = konton(EJ_SKATTEPLIKTIGA_AB, -1);
    let varfor = if skatt < 0 { "Skattefri ränta och återbetald skatt".into() } else { varfor };
    forslag.insert("4.5c", (kronor(ej_skatt + (-skatt).max(0)), varfor));

    // Fonder vid årets ingång ger en schablonintäkt (30 kap. 6 a § IL)
    let fonder: i64 = -tjanst::ingaende(db, ar).await?.range(FONDKONTON).map(|(_, o)| o.raw()).sum::<i64>();
    if fonder > 0 {
        let slutar = ab_bokslut::slutar(ar)?;
        let (kant, ranta) =
            STATSLANERANTA.iter().copied().min_by_key(|(a, _)| (a - slutar).abs()).unwrap_or((slutar, 50));
        let kr = avrunda_kvot(i128::from(fonder) * i128::from(ranta) * i128::from(manader(ar)?), 12 * 10_000 * 100);
        let procent = format!("{},{:02} %", ranta / 100, ranta % 100);
        forslag.insert("4.6a", (kr, format!("{} kr × {procent}", Ore(fonder).kr())));
        if kant != slutar && !ab_bokslut::sparade_justeringar(ar).contains_key("4.6a") {
            varningar.push(format!(
                "Statslåneräntan för {slutar} är inte känd av programmet. Schablonintäkten (4.6a) är räknad med {procent}. Kontrollera den."
            ));
        }
    }
    let (upp, varfor, okanda) = upprakning(db, ar).await?;
    forslag.insert(UPPRAKNING, (upp, varfor));
    let byggnad = summa(&[(7820, 7829), (7840, 7849)]);
    forslag.insert("4.9+", (kronor(byggnad.max(0)), "Bokförda avskrivningar".into()));
    forslag.insert(UNDERSKOTT, (underskott_fore, "Underskott från förra året".into()));

    let sparade = ab_bokslut::sparade_justeringar(ar);
    if !okanda.is_empty() && !sparade.contains_key(UPPRAKNING) {
        varningar.push(format!(
            "Det går inte att avgöra om återföringen från {} ska räknas upp. Spara uppräkningen på 4.6d, eller 0 om den inte ska det.",
            okanda.join(", ")
        ));
    }
    let rader: Vec<Skattejustering> = JUSTERINGAR
        .iter()
        .map(|&(punkt, namn, tecken)| {
            let (beraknat_kr, varfor) = forslag.remove(punkt).unwrap_or_default();
            let sparat = sparade.get(punkt).copied();
            Skattejustering {
                punkt: punkt.into(),
                namn: namn.into(),
                tecken,
                kronor: sparat.unwrap_or(beraknat_kr),
                beraknat_kr,
                varfor: if beraknat_kr == 0 { String::new() } else { varfor },
                sparat: sparat.is_some(),
            }
        })
        .collect();
    let arets = kronor(-summa(&[(3000, 8989)]));
    let summa = arets + rader.iter().map(|r| r.kronor * r.tecken).sum::<i64>();
    Ok(Arsjustering { rader, summa, varningar })
}

/// Årets justeringar, med underskottet räknat genom alla tidigare år.
async fn justeringar(db: &Db, ar: &Rakenskapsar) -> Result<Arsjustering> {
    let mut kedja = vec![ar.clone()];
    while let Some(fore) = tjanst::foregaende_ar(db, &kedja[kedja.len() - 1]).await? {
        kedja.push(fore);
    }
    let mut underskott = 0;
    while let Some(a) = kedja.pop() {
        let j = arets_justeringar(db, &a, underskott).await?;
        if kedja.is_empty() {
            return Ok(j);
        }
        underskott = (-j.summa).max(0);
    }
    Err(crate::types::Fel::saknas("Räkenskapsåret finns inte"))
}

fn ink2_balans_ruta(konto: u16) -> Option<(&'static str, &'static str, i64)> {
    Some(match konto {
        1000..=1099 => ("2.1", "Immateriella anläggningstillgångar", 1),
        1100..=1199 => ("2.3", "Byggnader och mark", 1),
        1200..=1299 => ("2.4", "Maskiner, inventarier och övriga materiella anläggningstillgångar", 1),
        1300..=1399 => ("2.10", "Finansiella anläggningstillgångar", 1),
        1400..=1499 => ("2.11", "Varulager", 1),
        1500..=1599 => ("2.14", "Kundfordringar", 1),
        1600..=1699 => ("2.15", "Övriga fordringar", 1),
        1700..=1799 => ("2.16", "Förutbetalda kostnader och upplupna intäkter", 1),
        1800..=1899 => ("2.17", "Kortfristiga placeringar", 1),
        1900..=1999 => ("2.18", "Kassa och bank", 1),
        2080..=2089 => ("2.19", "Bundet eget kapital", -1),
        2090..=2099 => ("2.20", "Fritt eget kapital", -1),
        2110..=2149 => ("2.24", "Periodiseringsfonder", -1),
        2150..=2159 => ("2.25", "Ackumulerade överavskrivningar", -1),
        2200..=2299 => ("2.28", "Avsättningar", -1),
        2300..=2399 => ("2.30", "Långfristiga skulder", -1),
        2440..=2449 => ("2.33", "Leverantörsskulder", -1),
        2500..=2599 => ("2.34", "Skatteskulder", -1),
        2400..=2899 => ("2.35", "Övriga kortfristiga skulder", -1),
        2900..=2999 => ("2.36", "Upplupna kostnader och förutbetalda intäkter", -1),
        _ => return None,
    })
}

fn ink2_resultat_ruta(konto: u16) -> Option<(&'static str, &'static str, i64)> {
    Some(match konto {
        3000..=3799 => ("3.1", "Nettoomsättning", -1),
        3800..=3999 => ("3.4", "Övriga rörelseintäkter", -1),
        4000..=4999 => ("3.5", "Råvaror, förnödenheter och handelsvaror", 1),
        5000..=6999 => ("3.7", "Övriga externa kostnader", 1),
        7000..=7699 => ("3.8", "Personalkostnader", 1),
        7700..=7899 => ("3.9", "Av- och nedskrivningar", 1),
        7900..=7999 => ("3.10", "Övriga rörelsekostnader", 1),
        8300..=8399 => ("3.14", "Ränteintäkter och liknande", -1),
        8400..=8499 => ("3.16", "Räntekostnader och liknande", 1),
        8800..=8899 => ("3.17", "Bokslutsdispositioner", -1),
        8910..=8989 => ("3.25", "Skatt på årets resultat", 1),
        _ => return None,
    })
}

/// Beräknar INK2R, INK2S-justeringar och förslag till bolagsskatt (20,6 %) för ett aktiebolag.
pub async fn berakna(db: &Db, ar: &Rakenskapsar) -> Result<Ink2Underlag> {
    let ub = tjanst::utgaende(db, ar).await?;
    let ror = tjanst::rorelser(db, ar.id, None, None, true).await?;

    let mut tillg: BTreeMap<&'static str, (&'static str, i64, i64)> = BTreeMap::new();
    let mut skuld: BTreeMap<&'static str, (&'static str, i64, i64)> = BTreeMap::new();
    for (k, v) in &ub {
        if let Some((r, n, t)) = ink2_balans_ruta(*k) {
            let target = if *k < 2000 { &mut tillg } else { &mut skuld };
            let e = target.entry(r).or_insert((n, t, 0));
            e.2 += v.raw();
        }
    }

    let mut res_map: BTreeMap<&'static str, (&'static str, i64, i64)> = BTreeMap::new();
    let mut bokford_skatt_ore: i64 = 0;
    let mut res_fore_skatt_ore: i64 = 0;

    for (k, v) in &ror {
        if *k < 3000 || *k >= 8990 {
            continue;
        }
        if (8900..=8989).contains(k) {
            bokford_skatt_ore += v.raw();
        } else {
            res_fore_skatt_ore += -v.raw();
        }
        if let Some((r, n, t)) = ink2_resultat_ruta(*k) {
            let e = res_map.entry(r).or_insert((n, t, 0));
            e.2 += v.raw();
        }
    }

    let to_vec = |m: BTreeMap<&'static str, (&'static str, i64, i64)>| -> Vec<Ink2Post> {
        m.into_iter()
            .filter_map(|(r, (n, t, ore))| {
                let kr = avrunda_kvot(i128::from(ore * t), 100);
                if kr == 0 {
                    None
                } else {
                    Some(Ink2Post { ruta: r.to_string(), namn: n.to_string(), kronor: kr })
                }
            })
            .collect()
    };

    let res_fore_skatt_kr = avrunda_kvot(i128::from(res_fore_skatt_ore), 100);
    let bokford_skatt_kr = avrunda_kvot(i128::from(bokford_skatt_ore), 100);
    let just = justeringar(db, ar).await?;
    let belopp = |punkt: &str| just.rader.iter().find(|r| r.punkt == punkt).map_or(0, |r| r.kronor);
    let ej_avdragsgilla_kr = belopp("4.3c");
    let ej_skattepliktiga_kr = belopp("4.5c");
    let skattemassigt_resultat_kr = just.summa;
    let skatteunderlag_kr = just.summa.max(0) / 10 * 10;
    let beraknad_skatt = ab::berakna_bolagsskatt(Ore(skatteunderlag_kr * 100));

    Ok(Ink2Underlag {
        ar: ar.etikett(),
        tillgangar: to_vec(tillg),
        eget_kapital_och_skulder: to_vec(skuld),
        resultat: to_vec(res_map),
        bokfort_resultat_fore_skatt_kr: res_fore_skatt_kr,
        bokford_skatt_kr,
        ej_avdragsgilla_kr,
        ej_skattepliktiga_kr,
        skattemassigt_resultat_kr,
        skatteunderlag_kr,
        beraknad_bolagsskatt_kr: beraknad_skatt.raw() / 100,
        underskott_kvar_kr: (-just.summa).max(0),
        justeringar: just.rader,
        varningar: just.varningar,
    })
}
