//! Underlag till inkomstdeklaration 2 (INK2R + INK2S) för aktiebolag. Rutorna står i [`crate::ink2_rutor`].

use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::ab;
use crate::ab_bokslut::{self, FONDKONTON};
use crate::db::Db;
use crate::foretag::Rakenskapsar;
use crate::ink2_rutor::{hitta, Kod, Ruta, EGET_KAPITAL_OCH_SKULDER, RESULTAT, TILLGANGAR};
use crate::kontoplan;
use crate::tjanst;
use crate::types::{avrunda_kvot, Ore, Result};

pub(crate) const EJ_AVDRAG_AB: &[u16] = &[6072, 6980, 6982, 6992, 6993, 8423];
/// Skatten på årets resultat. Läggs alltid tillbaka och kan inte ändras.
pub const SKATT: &str = "4.3a";
/// Underskott från tidigare år.
pub const UNDERSKOTT: &str = "4.14a";
const UPPRAKNING: &str = "4.6d";
pub(crate) const SPARRAT_UNDERSKOTT: &str = "4.14c";

/// INK2S: (punkt, text, 1 om beloppet läggs till och -1 om det dras av, Skatteverkets fältkod).
pub const JUSTERINGAR: &[(&str, &str, i64, u16)] = &[
    (SKATT, "Skatt på årets resultat", 1, 7651),
    ("4.3b", "Nedskrivning av finansiella tillgångar", 1, 7652),
    ("4.3c", "Andra bokförda kostnader som inte ska dras av", 1, 7653),
    ("4.4a", "Lämnade koncernbidrag som inte är bokförda", -1, 7751),
    ("4.4b", "Andra kostnader som ska dras av men inte är bokförda", -1, 7764),
    ("4.5a", "Ackordsvinst", -1, 7752),
    ("4.5b", "Skattefri utdelning", -1, 7753),
    ("4.5c", "Andra bokförda intäkter som inte ska tas upp", -1, 7754),
    ("4.6a", "Schablonintäkt på periodiseringsfonder", 1, 7654),
    ("4.6b", "Schablonintäkt på fondandelar", 1, 7668),
    ("4.6c", "Mottagna koncernbidrag som inte är bokförda", 1, 7655),
    (UPPRAKNING, "Uppräknat belopp vid återföring av periodiseringsfond", 1, 7673),
    ("4.6e", "Andra intäkter som ska tas upp men inte är bokförda", 1, 7665),
    ("4.7a", "Avyttring av delägarrätter: bokförd vinst", -1, 7755),
    ("4.7b", "Avyttring av delägarrätter: bokförd förlust", 1, 7656),
    ("4.7c", "Avyttring av delägarrätter: uppskov med kapitalvinst enligt blankett N4", -1, 7756),
    ("4.7d", "Avyttring av delägarrätter: återfört uppskov enligt blankett N4", 1, 7657),
    ("4.7e", "Avyttring av delägarrätter: årets kapitalvinst", 1, 7658),
    ("4.7f", "Avyttring av delägarrätter: kapitalförlust som ska dras av", -1, 7757),
    ("4.8a", "Andel i handelsbolag: bokförd intäkt eller vinst", -1, 7758),
    ("4.8b", "Andel i handelsbolag: skattemässigt överskott enligt N3B", 1, 7659),
    ("4.8c", "Andel i handelsbolag: bokförd kostnad eller förlust", 1, 7660),
    ("4.8d", "Andel i handelsbolag: skattemässigt underskott enligt N3B", -1, 7759),
    ("4.9+", "Bokförda avskrivningar på byggnader och markanläggningar", 1, 7666),
    ("4.9-", "Skattemässiga avdrag på byggnader och markanläggningar", -1, 7765),
    ("4.10+", "Avyttring av näringsfastighet och näringsbostadsrätt, läggs till", 1, 7661),
    ("4.10-", "Avyttring av näringsfastighet och näringsbostadsrätt, dras av", -1, 7760),
    ("4.11", "Skogs- eller substansminskningsavdrag (blankett N8)", -1, 7761),
    ("4.12", "Återföringar vid avyttring av fastighet", 1, 7662),
    ("4.13+", "Andra skattemässiga justeringar, läggs till", 1, 7663),
    ("4.13-", "Andra skattemässiga justeringar, dras av", -1, 7762),
    (UNDERSKOTT, "Outnyttjat underskott från tidigare år", -1, 7763),
    ("4.14b", "Minskning av underskottet: beloppsspärr, ackord, konkurs m.m.", 1, 7671),
    (SPARRAT_UNDERSKOTT, "Minskning av underskottet: koncernbidragsspärr, fusionsspärr m.m.", 1, 7672),
];

/// Statslåneräntan den 30 november året före det år då räkenskapsåret slutar, i hundradels procent (30 kap. 6 a § IL).
const STATSLANERANTA: &[(i32, i64)] =
    &[(2021, 50), (2022, 50), (2023, 194), (2024, 262), (2025, 196), (2026, 255), (2027, 288)];

pub(crate) const EJ_SKATTEPLIKTIGA_AB: &[u16] = &[8314]; // Skattefria ränteintäkter på skattekonto

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ink2Post {
    pub ruta: String,
    pub namn: String,
    /// Kostnader är plus. I rutor för både plus och minus är en kostnad minus.
    pub kronor: i64,
    /// Skatteverkets fältkod. Saknas i årsredovisningar som sparades innan koden fanns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kod: Option<u16>,
    /// Kontona i rutan
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub konton: Vec<u16>,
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

pub(crate) fn kronor(ore: i64) -> i64 {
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
        .map(|&(punkt, namn, tecken, _)| {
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

/// Summerar kontona per ruta i blankettens ordning. Konton utan ruta läggs i `utan_ruta`.
/// `varuinkop` är rutan för 4000–4799.
///
/// Rutorna avrundas så att de tillsammans blir den avrundade summan: kronan läggs på rutan som avrundats mest åt andra hållet.
pub(crate) fn summera(
    tabell: &[Ruta],
    konton: impl Iterator<Item = (u16, i64)>,
    kredit: bool,
    varuinkop: &str,
    utan_ruta: &mut Vec<(u16, i64)>,
) -> Vec<Ink2Post> {
    let tecken = if kredit { -1 } else { 1 };
    let mut ore = vec![0; tabell.len()];
    let mut per_ruta = vec![Vec::new(); tabell.len()];
    for (konto, belopp) in konton.filter(|&(_, b)| b != 0) {
        let i = if (4000..=4799).contains(&konto) {
            tabell.iter().position(|r| r.ruta == varuinkop)
        } else {
            hitta(tabell, konto, belopp)
        };
        match i {
            Some(i) => {
                ore[i] += belopp * tecken;
                per_ruta[i].push(konto);
            }
            None => utan_ruta.push((konto, belopp)),
        }
    }
    let mut kr: Vec<i64> = ore.iter().map(|&o| kronor(o)).collect();
    let mut kvar = kronor(ore.iter().sum()) - kr.iter().sum::<i64>();
    while kvar != 0 {
        let steg = kvar.signum();
        // Hellre en ruta som redan har ett belopp, så att en tom ruta inte får en krona
        let Some(i) = (0..kr.len()).filter(|&i| ore[i] != 0).max_by_key(|&i| (kr[i] != 0, (ore[i] - kr[i] * 100) * steg)) else {
            break;
        };
        kr[i] += steg;
        kvar -= steg;
    }
    tabell
        .iter()
        .zip(kr)
        .zip(per_ruta)
        .filter(|((_, kr), _)| *kr != 0)
        .map(|((r, kr), konton)| {
            let (kod, kronor) = match r.kod {
                Kod::Plus(kod) => (kod, kr),
                Kod::Minus(kod) => (kod, -kr),
                Kod::Bada(plus, minus) => (if kr > 0 { plus } else { minus }, kr),
            };
            Ink2Post { ruta: r.ruta.into(), namn: r.namn.into(), kronor, kod: Some(kod), konton }
        })
        .collect()
}

/// Beräknar INK2R, INK2S-justeringar och förslag till bolagsskatt (20,6 %) för ett aktiebolag.
pub async fn berakna(db: &Db, ar: &Rakenskapsar) -> Result<Ink2Underlag> {
    let ub = tjanst::utgaende(db, ar).await?;
    let ror = tjanst::rorelser(db, ar.id, None, None, true).await?;

    let varuinkop = crate::ink2_blankett::varuinkop(db, ar).await?;
    let mut utan_ruta = Vec::new();
    let tillgangar =
        summera(TILLGANGAR, ub.range(..2000).map(|(k, o)| (*k, o.raw())), false, "", &mut utan_ruta);
    // Innan året är avslutat ligger resultatet kvar på resultatkontona. Det hör till fritt eget kapital.
    let ej_overfort: i64 =
        tjanst::rorelser(db, ar.id, None, None, false).await?.range(3000..).map(|(_, o)| o.raw()).sum();
    let mut skulder: BTreeMap<u16, i64> = ub.range(2000..3000).map(|(k, o)| (*k, o.raw())).collect();
    *skulder.entry(kontoplan::ARETS_RESULTAT_AB).or_insert(0) += ej_overfort;
    let eget_kapital_och_skulder =
        summera(EGET_KAPITAL_OCH_SKULDER, skulder.into_iter(), true, "", &mut utan_ruta);
    let resultat = summera(RESULTAT, ror.range(3000..8990).map(|(k, o)| (*k, o.raw())), true, &varuinkop, &mut utan_ruta);

    let summa = |fran: u16, till: u16| -> i64 { ror.range(fran..till).map(|(_, o)| o.raw()).sum() };
    let bokford_skatt_kr = kronor(summa(8900, 8990));
    // Räknas från årets resultat, så att resultatet före skatt minus skatten alltid är lika med det
    let res_fore_skatt_kr = kronor(-summa(3000, 8990)) + bokford_skatt_kr;
    let mut just = justeringar(db, ar).await?;
    for (konto, ore) in &utan_ruta {
        just.varningar.push(format!(
            "Konto {konto} har {} kr men ingen ruta i INK2R. Beloppet saknas i rutorna. Lägg in det för hand eller flytta det till ett annat konto.",
            Ore(*ore).kr()
        ));
    }
    let summa_tillgangar: i64 = tillgangar.iter().map(|p| p.kronor).sum();
    let summa_skulder: i64 = eget_kapital_och_skulder.iter().map(|p| p.kronor).sum();
    if utan_ruta.is_empty() && summa_tillgangar != summa_skulder {
        just.varningar.push(format!(
            "Balansräkningen i INK2R går inte ihop: tillgångarna är {summa_tillgangar} kr, eget kapital och skulder {summa_skulder} kr."
        ));
    }
    let belopp = |punkt: &str| just.rader.iter().find(|r| r.punkt == punkt).map_or(0, |r| r.kronor);
    let ej_avdragsgilla_kr = belopp("4.3c");
    let ej_skattepliktiga_kr = belopp("4.5c");
    let skattemassigt_resultat_kr = just.summa;
    let skatteunderlag_kr = just.summa.max(0) / 10 * 10;
    let beraknad_skatt = ab::berakna_bolagsskatt(Ore(skatteunderlag_kr * 100));

    Ok(Ink2Underlag {
        ar: ar.etikett(),
        tillgangar,
        eget_kapital_och_skulder,
        resultat,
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
