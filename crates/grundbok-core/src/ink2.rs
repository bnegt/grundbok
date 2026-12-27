//! Underlag till inkomstdeklaration 2 (INK2R + INK2S) för aktiebolag enligt BAS 2024.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::ab;
use crate::db::Db;
use crate::foretag::Rakenskapsar;
use crate::kontoplan;
use crate::tjanst;
use crate::types::{avrunda_kvot, Ore, Result};

const EJ_AVDRAG_AB: &[u16] = &[6072, 6980, 6982, 6992, 6993, 8423];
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
    pub beraknad_bolagsskatt_kr: i64,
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
    let mut ej_avdrag_ore: i64 = 0;
    let mut ej_skatt_ore: i64 = 0;
    let mut bokford_skatt_ore: i64 = 0;
    let mut res_fore_skatt_ore: i64 = 0;

    for (k, v) in &ror {
        if *k < 3000 || *k >= 8990 {
            continue;
        }
        if *k == kontoplan::BOLAGSSKATT {
            bokford_skatt_ore += v.raw();
        } else {
            res_fore_skatt_ore += -v.raw();
        }
        if EJ_AVDRAG_AB.contains(k) && v.raw() > 0 {
            ej_avdrag_ore += v.raw();
        }
        if EJ_SKATTEPLIKTIGA_AB.contains(k) && v.raw() < 0 {
            ej_skatt_ore += -v.raw();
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
    let ej_avdragsgilla_kr = avrunda_kvot(i128::from(ej_avdrag_ore), 100);
    let ej_skattepliktiga_kr = avrunda_kvot(i128::from(ej_skatt_ore), 100);
    let skattemassigt_resultat_kr = res_fore_skatt_kr + ej_avdragsgilla_kr - ej_skattepliktiga_kr;
    let beraknad_skatt = ab::berakna_bolagsskatt(Ore(skattemassigt_resultat_kr * 100));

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
        beraknad_bolagsskatt_kr: beraknad_skatt.raw() / 100,
    })
}
