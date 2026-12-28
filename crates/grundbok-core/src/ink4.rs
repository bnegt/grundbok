//! Underlag till inkomstdeklaration 4 för handelsbolag: INK4R, INK4S och INK4DU/N3A-fördelning (BAS 2024).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::db::Db;
use crate::delagare;
use crate::foretag::{alla_konton, Delagare, Rakenskapsar};
use crate::tjanst;
use crate::types::{avrunda_kvot, Ore, Result};

struct Ink4RadDef {
    ruta: &'static str,
    namn: &'static str,
    intervall: &'static [(u16, u16)],
    tecken: i64,
}

const BALANS: &[Ink4RadDef] = &[
    Ink4RadDef { ruta: "2.1", namn: "Koncessioner, patent, licenser, varumärken, hyresrätter, goodwill", intervall: &[(1000, 1099)], tecken: 1 },
    Ink4RadDef { ruta: "2.2", namn: "Förskott avseende immateriella anläggningstillgångar", intervall: &[(1088, 1088)], tecken: 1 },
    Ink4RadDef { ruta: "2.3", namn: "Byggnader och mark", intervall: &[(1100, 1199)], tecken: 1 },
    Ink4RadDef { ruta: "2.4", namn: "Maskiner, inventarier och övriga materiella anläggningstillgångar", intervall: &[(1200, 1299)], tecken: 1 },
    Ink4RadDef { ruta: "2.5", namn: "Förbättringsutgifter på annans fastighet", intervall: &[(1120, 1129)], tecken: 1 },
    Ink4RadDef { ruta: "2.6", namn: "Pågående nyanläggningar och förskott", intervall: &[(1180, 1189), (1280, 1289)], tecken: 1 },
    Ink4RadDef { ruta: "2.11", namn: "Varulager", intervall: &[(1400, 1499)], tecken: 1 },
    Ink4RadDef { ruta: "2.14", namn: "Kundfordringar", intervall: &[(1500, 1599)], tecken: 1 },
    Ink4RadDef { ruta: "2.15", namn: "Övriga fordringar", intervall: &[(1560, 1579), (1600, 1699)], tecken: 1 },
    Ink4RadDef { ruta: "2.16", namn: "Förutbetalda kostnader och upplupna intäkter", intervall: &[(1700, 1799)], tecken: 1 },
    Ink4RadDef { ruta: "2.17", namn: "Kortfristiga placeringar", intervall: &[(1800, 1899)], tecken: 1 },
    Ink4RadDef { ruta: "2.18", namn: "Kassa och bank", intervall: &[(1900, 1999)], tecken: 1 },
];

const SKULDER: &[Ink4RadDef] = &[
    Ink4RadDef { ruta: "2.24", namn: "Ackumulerade överavskrivningar", intervall: &[(2150, 2159)], tecken: -1 },
    Ink4RadDef { ruta: "2.25", namn: "Övriga obeskattade reserver", intervall: &[(2100, 2199)], tecken: -1 },
    Ink4RadDef { ruta: "2.28", namn: "Övriga avsättningar", intervall: &[(2200, 2299)], tecken: -1 },
    Ink4RadDef { ruta: "2.30", namn: "Övriga långfristiga skulder", intervall: &[(2300, 2399)], tecken: -1 },
    Ink4RadDef { ruta: "2.33", namn: "Leverantörsskulder", intervall: &[(2440, 2449)], tecken: -1 },
    Ink4RadDef { ruta: "2.34", namn: "Skatteskulder", intervall: &[(2500, 2599)], tecken: -1 },
    Ink4RadDef { ruta: "2.35", namn: "Övriga skulder", intervall: &[(2400, 2899)], tecken: -1 },
    Ink4RadDef { ruta: "2.36", namn: "Upplupna kostnader och förutbetalda intäkter", intervall: &[(2900, 2999)], tecken: -1 },
];

const RESULTAT: &[Ink4RadDef] = &[
    Ink4RadDef { ruta: "3.1", namn: "Nettoomsättning", intervall: &[(3000, 3799), (3970, 3970)], tecken: -1 },
    Ink4RadDef { ruta: "3.4", namn: "Övriga rörelseintäkter", intervall: &[(3900, 3999)], tecken: -1 },
    Ink4RadDef { ruta: "3.5", namn: "Råvaror och förnödenheter", intervall: &[(4000, 4929)], tecken: 1 },
    Ink4RadDef { ruta: "3.7", namn: "Övriga externa kostnader", intervall: &[(5000, 6999)], tecken: 1 },
    Ink4RadDef { ruta: "3.8", namn: "Personalkostnader", intervall: &[(7000, 7699)], tecken: 1 },
    Ink4RadDef { ruta: "3.9", namn: "Av- och nedskrivningar av anläggningstillgångar", intervall: &[(7700, 7899)], tecken: 1 },
    Ink4RadDef { ruta: "3.10", namn: "Övriga rörelsekostnader", intervall: &[(7740, 7749), (7790, 7799), (7900, 7999)], tecken: 1 },
    Ink4RadDef { ruta: "3.14", namn: "Övriga ränteintäkter och liknande", intervall: &[(8300, 8399)], tecken: -1 },
    Ink4RadDef { ruta: "3.16", namn: "Räntekostnader och liknande", intervall: &[(8400, 8499)], tecken: 1 },
    Ink4RadDef { ruta: "3.17", namn: "Bokslutsdispositioner", intervall: &[(8800, 8899)], tecken: -1 },
];

const EJ_AVDRAG_KONTON: &[u16] = &[6072, 6980, 6982, 6992, 8423];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ink4Post {
    pub ruta: String,
    pub namn: String,
    pub kronor: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ink4Delagare {
    pub plats: u8,
    pub namn: String,
    pub slag: String,
    pub roll: String,
    pub insats_ore: Ore,
    pub andel_t: i64,
    pub andel_n: i64,
    pub skattemassigt_resultat_kr: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ink4Underlag {
    pub ar: String,
    pub tillgangar: Vec<Ink4Post>,
    pub skulder: Vec<Ink4Post>,
    pub resultat: Vec<Ink4Post>,
    pub bokfort_resultat_kr: i64,
    pub ej_avdragsgilla_kr: i64,
    pub skattemassigt_resultat_kr: i64,
    pub delagare: Vec<Ink4Delagare>,
}

fn hitta_ruta(konto: u16, tabeller: &[&[Ink4RadDef]]) -> Option<(&'static str, &'static str, i64)> {
    let mut bast: Option<(u16, &'static str, &'static str, i64)> = None;
    for tab in tabeller {
        for def in *tab {
            for &(a, b) in def.intervall {
                if konto >= a && konto <= b {
                    let bredd = b - a;
                    if bast.is_none_or(|(bw, _, _, _)| bredd < bw) {
                        bast = Some((bredd, def.ruta, def.namn, def.tecken));
                    }
                }
            }
        }
    }
    bast.map(|(_, r, n, t)| (r, n, t))
}

/// Beräknar INK4R, INK4S-förslag (ej avdragsgilla kostnader) och delägarfördelning (INK4DU/N3A/N3B).
pub async fn berakna(db: &Db, ar: &Rakenskapsar) -> Result<Ink4Underlag> {
    let _konton = alla_konton(db, ar.foretag_id).await?;
    let ub = tjanst::utgaende(db, ar).await?;
    let ror = tjanst::rorelser(db, ar.id, None, None, true).await?;

    let mut per_ruta: BTreeMap<&'static str, (&'static str, i64, i64)> = BTreeMap::new();
    for (k, v) in &ub {
        if *k < 3000 && !(2010..=2049).contains(k) {
            if let Some((r, n, t)) = hitta_ruta(*k, &[BALANS, SKULDER]) {
                let entry = per_ruta.entry(r).or_insert((n, t, 0));
                entry.2 += v.raw();
            }
        }
    }
    let mut ej_avdrag_ore: i64 = 0;
    for (k, v) in &ror {
        if (3000..8990).contains(k) {
            if EJ_AVDRAG_KONTON.contains(k) && v.raw() > 0 {
                ej_avdrag_ore += v.raw();
            }
            if let Some((r, n, t)) = hitta_ruta(*k, &[RESULTAT]) {
                let entry = per_ruta.entry(r).or_insert((n, t, 0));
                entry.2 += v.raw();
            }
        }
    }

    let samla = |tab: &[Ink4RadDef]| -> Vec<Ink4Post> {
        tab.iter()
            .filter_map(|d| {
                let &(namn, tecken, ore) = per_ruta.get(d.ruta)?;
                let kr = avrunda_kvot(i128::from(ore * tecken), 100);
                if kr == 0 {
                    None
                } else {
                    Some(Ink4Post {
                        ruta: d.ruta.to_string(),
                        namn: namn.to_string(),
                        kronor: kr,
                    })
                }
            })
            .collect()
    };

    let bokfort = tjanst::resultat(db, ar.id).await?;
    let bokf_res_ore = -bokfort.raw();
    let bokfort_resultat_kr = avrunda_kvot(i128::from(bokf_res_ore), 100);
    let ej_avdragsgilla_kr = avrunda_kvot(i128::from(ej_avdrag_ore), 100);
    let skatt_res_kr = bokfort_resultat_kr + ej_avdragsgilla_kr;

    let del_rows: Vec<Delagare> =
        sqlx::query_as("SELECT * FROM delagare WHERE foretag_id = ? ORDER BY plats")
            .bind(ar.foretag_id)
            .fetch_all(db.pool())
            .await?;
    let delar = delagare::arets_delar(db, ar, &del_rows, bokfort).await?;
    let ford = delagare::dela_som_resultatet(&del_rows, &delar, bokfort, Ore(skatt_res_kr * 100));
    let delagare = del_rows
        .into_iter()
        .map(|d| {
            let kr = ford
                .get(&(d.plats as u8))
                .map_or(0, |o| avrunda_kvot(i128::from(o.raw()), 100));
            Ink4Delagare {
                plats: d.plats as u8,
                namn: d.namn,
                slag: d.slag,
                roll: d.roll,
                insats_ore: Ore(d.insats_ore),
                andel_t: d.andel_t,
                andel_n: d.andel_n,
                skattemassigt_resultat_kr: kr,
            }
        })
        .collect();

    Ok(Ink4Underlag {
        ar: ar.etikett(),
        tillgangar: samla(BALANS),
        skulder: samla(SKULDER),
        resultat: samla(RESULTAT),
        bokfort_resultat_kr,
        ej_avdragsgilla_kr,
        skattemassigt_resultat_kr: skatt_res_kr,
        delagare,
    })
}
