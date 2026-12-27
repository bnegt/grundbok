//! Förenklat årsbokslut enligt BFNAR 2006:1 (K1), bilaga 2 (NE-bilagans rutor B1–B16, R1–R11, U1–U4).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::db::Db;
use crate::foretag::{alla_konton, Rakenskapsar};
use crate::tjanst;
use crate::types::{avrunda_kvot, Ore, Result};

const TILLGANGAR: &[&str] = &["B1", "B2", "B3", "B4", "B5", "B6", "B7", "B8", "B9"];
const SKULDER: &[&str] = &["B13", "B14", "B15", "B16"];
const INTAKTER: &[&str] = &["R1", "R2", "R3", "R4"];
const KOSTNADER: &[&str] = &["R5", "R6", "R7", "R8", "R9", "R10"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct K1KontoPost {
    pub konto: u16,
    pub namn: String,
    pub ore: Ore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForenklatArsbokslut {
    pub ar: String,
    /// Belopp i hela kronor per ruta (`B1..B16`, `R1..R11`, `tillgangar`).
    pub rutor: BTreeMap<String, i64>,
    pub konton: BTreeMap<String, Vec<K1KontoPost>>,
    pub fel: Vec<String>,
}

/// Koppling konto → K1/NE-ruta. `None` betyder att kontot inte får användas i ett förenklat årsbokslut.
pub fn ruta(konto: u16, ore: i64, momskod: &str) -> Option<&'static str> {
    let k2 = konto / 100;
    let k3 = konto / 10;
    if konto < 2000 {
        if konto == 1291 || matches!(k3, 113 | 114 | 118) {
            return Some("B3");
        }
        return Some(match k2 {
            10 => "B1",
            11 => "B2",
            12 => "B4",
            13 => "B5",
            14 => "B6",
            15 => "B7",
            19 => "B9",
            _ => "B8",
        });
    }
    if konto < 3000 {
        if k2 == 20 {
            return Some("B10");
        }
        if matches!(k2, 21 | 22) {
            return None; // Obeskattade reserver och avsättningar är inte tillåtna i K1
        }
        if k2 == 23 || matches!(k3, 241 | 248) {
            return Some("B13");
        }
        if (244..=247).contains(&k3) && k3 != 245 {
            return Some("B15");
        }
        return Some(if matches!(k2, 25..=27) { "B14" } else { "B16" });
    }
    if konto < 4000 {
        if konto == 3200 {
            return Some("R3");
        }
        return Some(if momskod == "42" || konto == 3100 || (k2 == 39 && momskod.is_empty()) {
            "R2"
        } else {
            "R1"
        });
    }
    if konto < 5000 {
        return Some("R5");
    }
    if konto < 7000 {
        return Some("R6");
    }
    if konto < 7700 {
        return Some("R7");
    }
    if konto < 7900 {
        return Some(if matches!(k3, 772 | 777 | 782 | 784) {
            "R9"
        } else if matches!(k3, 774 | 779) {
            "R8"
        } else {
            "R10"
        });
    }
    if konto < 8000 {
        return Some(if k3 == 797 { "R6" } else { "R8" });
    }
    if k3 == 885 {
        return Some("R10");
    }
    Some(if ore < 0 { "R4" } else { "R8" })
}

/// Beräknar hela det förenklade årsbokslutet (K1/NE) för ett räkenskapsår.
pub async fn berakna(db: &Db, ar: &Rakenskapsar) -> Result<ForenklatArsbokslut> {
    let alla = alla_konton(db, ar.foretag_id).await?;
    let mut saldon: BTreeMap<u16, Ore> = BTreeMap::new();
    for (k, v) in tjanst::utgaende(db, ar).await? {
        if k < 3000 {
            saldon.insert(k, v);
        }
    }
    for (k, v) in tjanst::rorelser(db, ar.id, None, None, true).await? {
        if (3000..8990).contains(&k) {
            saldon.insert(k, v);
        }
    }

    let mut konton: BTreeMap<String, Vec<K1KontoPost>> = BTreeMap::new();
    let mut fel = Vec::new();
    for (k, ore) in saldon {
        let (namn, momskod) = alla
            .get(&k)
            .map(|c| (c.namn.clone(), c.momskod.as_str()))
            .unwrap_or_else(|| (String::new(), ""));
        match ruta(k, ore.raw(), momskod) {
            None => fel.push(format!(
                "Konto {k} får inte användas i ett förenklat årsbokslut (obeskattade reserver / avsättningar)."
            )),
            Some(r) => konton
                .entry(r.to_string())
                .or_default()
                .push(K1KontoPost { konto: k, namn, ore }),
        }
    }

    // Övertrasserad bank flyttas från B9 (tillgång) till B13 (låneskuld)
    if let Some(b9) = konton.get_mut("B9") {
        let mut neg = Vec::new();
        b9.retain(|p| {
            if p.ore.raw() < 0 {
                neg.push(p.clone());
                false
            } else {
                true
            }
        });
        if !neg.is_empty() {
            konton.entry("B13".to_string()).or_default().extend(neg);
        }
    }

    // Skatte-/momsfordran (positivt saldo på B14) flyttas till B8 (övriga fordringar)
    let b14_sum: i64 = konton
        .get("B14")
        .map(|v| v.iter().map(|p| p.ore.raw()).sum())
        .unwrap_or(0);
    if b14_sum > 0 {
        if let Some(poster) = konton.remove("B14") {
            konton.entry("B8".to_string()).or_default().extend(poster);
        }
    }

    let mut rutor: BTreeMap<String, i64> = BTreeMap::new();
    for &r in TILLGANGAR
        .iter()
        .chain(SKULDER)
        .chain(INTAKTER)
        .chain(KOSTNADER)
        .chain(["B10"].iter())
    {
        let ore: i64 = konton
            .get(r)
            .map(|v| v.iter().map(|p| p.ore.raw()).sum())
            .unwrap_or(0);
        let tecken = if TILLGANGAR.contains(&r) || KOSTNADER.contains(&r) {
            ore
        } else {
            -ore
        };
        rutor.insert(r.to_string(), avrunda_kvot(i128::from(tecken), 100));
    }

    let tillgangar: i64 = TILLGANGAR.iter().map(|r| rutor[*r]).sum();
    let skulder_sum: i64 = SKULDER.iter().map(|r| rutor[*r]).sum();
    rutor.insert("tillgangar".to_string(), tillgangar);
    // B10 balanserar alltid tillgångar minus skulder efter heltalsavrundning
    rutor.insert("B10".to_string(), tillgangar - skulder_sum);

    let int_sum: i64 = INTAKTER.iter().map(|r| rutor[*r]).sum();
    let kost_sum: i64 = KOSTNADER.iter().map(|r| rutor[*r]).sum();
    rutor.insert("R11".to_string(), int_sum - kost_sum);

    konton.retain(|_, v| !v.is_empty());

    Ok(ForenklatArsbokslut {
        ar: ar.etikett(),
        rutor,
        konton,
        fel,
    })
}
