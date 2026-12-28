//! Underlag till inkomstdeklaration 4 för handels- och kommanditbolag: INK4R, INK4S och INK4DU.
//!
//! Rutorna i INK4R står i [`crate::ink4_rutor`]. INK4S och INK4DU följer Skatteverkets blanketter 2026P4 (SKV 2004, utgåva 33).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::db::Db;
use crate::delagare;
use crate::foretag::{Delagare, Rakenskapsar};
use crate::ink2::{kronor, summera, Ink2Post, EJ_AVDRAG_AB, EJ_SKATTEPLIKTIGA_AB};
use crate::ink4_rutor::{KAPITAL_OCH_SKULDER, RESULTAT, TILLGANGAR};
use crate::tjanst;
use crate::types::{Ore, Result};

/// En ruta i INK4R, med fältkod och kontona bakom.
pub type Ink4Post = Ink2Post;

/// En ruta i INK4S. Beloppen är utan minus, `tecken` visar om de läggs till eller dras av.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ink4Justering {
    pub ruta: String,
    pub namn: String,
    pub kod: u16,
    pub tecken: i64,
    pub kronor: i64,
    pub konton: Vec<u16>,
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
    /// Över- eller underskott (fältkod 8101 och 8102)
    pub skattemassigt_resultat_kr: i64,
    /// Fältkod 8103
    pub tillskott_kr: i64,
    /// Fältkod 8104
    pub uttag_kr: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ink4Underlag {
    pub ar: String,
    pub tillgangar: Vec<Ink4Post>,
    /// Ruta 2.19–2.23
    pub eget_kapital: Vec<Ink4Post>,
    pub skulder: Vec<Ink4Post>,
    /// Ruta 3.1–3.19
    pub resultat: Vec<Ink4Post>,
    /// INK4S 4.1–4.13, bara det som går att räkna ur bokföringen
    pub justeringar: Vec<Ink4Justering>,
    pub bokfort_resultat_kr: i64,
    pub ej_avdragsgilla_kr: i64,
    pub ej_skattepliktiga_kr: i64,
    pub skattemassigt_resultat_kr: i64,
    pub delagare: Vec<Ink4Delagare>,
    /// Belopp som saknas i rutorna eller behöver kontrolleras
    pub varningar: Vec<String>,
}

fn post(ruta: &str, namn: &str, kod: u16, kronor: i64, konton: Vec<u16>) -> Ink4Post {
    Ink4Post { ruta: ruta.into(), namn: namn.into(), kronor, kod: Some(kod), konton }
}

/// Kapitalet i ruta 2.19–2.23. `utgaende_kr` är avrundat ihop med skulderna så att balansräkningen går ihop.
/// Öresskillnaden hamnar i nettouttaget.
fn kapitalrutor(ingaende_kr: i64, resultat_kr: i64, utgaende_kr: i64, konton: Vec<u16>) -> Vec<Ink4Post> {
    let (ruta, namn, kod) = arets_resultat(resultat_kr, ["2.21", "2.22"], [7312, 7313]);
    vec![
        post("2.19", "Ingående kapital", 7310, ingaende_kr, vec![]),
        post("2.20", "Delägarens nettouttag/nettotillskott", 7311, utgaende_kr - ingaende_kr - resultat_kr, vec![]),
        post(ruta, namn, kod, resultat_kr.abs(), vec![]),
        post("2.23", "Utgående kapital", 7314, utgaende_kr, konton),
    ]
    .into_iter()
    .filter(|p| p.kronor != 0)
    .collect()
}

/// Rutan för vinst eller för förlust.
fn arets_resultat(kr: i64, rutor: [&'static str; 2], koder: [u16; 2]) -> (&'static str, &'static str, u16) {
    if kr >= 0 {
        (rutor[0], "Årets resultat, vinst", koder[0])
    } else {
        (rutor[1], "Årets resultat, förlust", koder[1])
    }
}

/// Beräknar INK4R, det i INK4S som syns i bokföringen, och delägarnas uppgifter i INK4DU.
pub async fn berakna(db: &Db, ar: &Rakenskapsar) -> Result<Ink4Underlag> {
    let ib = tjanst::ingaende(db, ar).await?;
    let ub = tjanst::utgaende(db, ar).await?;
    let ror = tjanst::rorelser(db, ar.id, None, None, true).await?;
    let alla_rorelser = tjanst::rorelser(db, ar.id, None, None, false).await?;
    let bokfort = tjanst::resultat(db, ar.id).await?;
    let bokfort_resultat_kr = kronor(-bokfort.raw());

    let mut utan_ruta = Vec::new();
    let tillgangar = summera(TILLGANGAR, ub.range(..2000).map(|(k, o)| (*k, o.raw())), false, "", &mut utan_ruta);
    // Innan året är avslutat ligger resultatet kvar på resultatkontona. Det hör till det utgående kapitalet.
    let ej_overfort: i64 = alla_rorelser.range(3000..).map(|(_, o)| o.raw()).sum();
    let mut kapital_och_skulder: BTreeMap<u16, i64> = ub.range(2000..3000).map(|(k, o)| (*k, o.raw())).collect();
    *kapital_och_skulder.entry(2019).or_insert(0) += ej_overfort;
    let mut skulder = summera(KAPITAL_OCH_SKULDER, kapital_och_skulder.into_iter(), true, "", &mut utan_ruta);
    let summa_skulder: i64 = skulder.iter().map(|p| p.kronor).sum();
    let har_kapitalruta = |k: &u16| KAPITAL_OCH_SKULDER[0].konton.iter().any(|&(a, b)| (a..=b).contains(k));
    let ingaende: i64 = ib.iter().filter(|(k, _)| har_kapitalruta(k)).map(|(_, o)| -o.raw()).sum();
    let (utgaende_kr, konton) = match skulder.iter().position(|p| p.ruta == "2.23") {
        Some(i) => {
            let p = skulder.remove(i);
            (p.kronor, p.konton)
        }
        None => (0, vec![]),
    };
    let eget_kapital = kapitalrutor(kronor(ingaende), bokfort_resultat_kr, utgaende_kr, konton);
    let mut resultat = summera(RESULTAT, ror.range(3000..8990).map(|(k, o)| (*k, o.raw())), true, "3.6", &mut utan_ruta);
    if bokfort_resultat_kr != 0 {
        let (ruta, namn, kod) = arets_resultat(bokfort_resultat_kr, ["3.18", "3.19"], [7450, 7550]);
        resultat.push(post(ruta, namn, kod, bokfort_resultat_kr.abs(), vec![]));
    }

    let mut varningar: Vec<String> = utan_ruta
        .iter()
        .map(|(konto, ore)| {
            format!(
                "Konto {konto} har {} kr men ingen ruta i INK4R. Beloppet saknas i rutorna. Lägg in det för hand eller flytta det till ett annat konto.",
                Ore(*ore).kr()
            )
        })
        .collect();
    let summa_tillgangar: i64 = tillgangar.iter().map(|p| p.kronor).sum();
    if utan_ruta.is_empty() && summa_tillgangar != summa_skulder {
        varningar.push(format!(
            "Balansräkningen i INK4R går inte ihop: tillgångarna är {summa_tillgangar} kr, eget kapital och skulder {summa_skulder} kr."
        ));
    }

    // Kontona med belopp åt rätt håll. `tecken` är 1 för kostnader och -1 för intäkter.
    let traffar = |konton: &mut dyn Iterator<Item = u16>, tecken: i64| -> (i64, Vec<u16>) {
        let med: Vec<(u16, i64)> =
            konton.filter_map(|k| ror.get(&k).map(|o| (k, o.raw() * tecken))).filter(|(_, o)| *o > 0).collect();
        (kronor(med.iter().map(|(_, o)| o).sum()), med.into_iter().map(|(k, _)| k).collect())
    };
    let nedskrivningar = RESULTAT.iter().filter(|r| r.ruta == "3.15").flat_map(|r| r.konton).flat_map(|&(a, b)| a..=b);
    let (nedskrivet_kr, nedskrivna) = traffar(&mut nedskrivningar.into_iter(), 1);
    let (ej_avdragsgilla_kr, ej_avdrag) = traffar(&mut EJ_AVDRAG_AB.iter().copied(), 1);
    let (ej_skattepliktiga_kr, ej_skatt) = traffar(&mut EJ_SKATTEPLIKTIGA_AB.iter().copied(), -1);
    let skattemassigt_resultat_kr = bokfort_resultat_kr + nedskrivet_kr + ej_avdragsgilla_kr - ej_skattepliktiga_kr;
    let (ruta, namn, kod) = arets_resultat(bokfort_resultat_kr, ["4.1", "4.2"], [7650, 7750]);
    let slut = if skattemassigt_resultat_kr >= 0 { ("4.12", "Överskott", 7670) } else { ("4.13", "Underskott", 7770) };
    let rad = |(ruta, namn, kod): (&str, &str, u16), tecken: i64, kronor: i64, konton: Vec<u16>| Ink4Justering {
        ruta: ruta.into(),
        namn: namn.into(),
        kod,
        tecken,
        kronor,
        konton,
    };
    let justeringar = [
        rad((ruta, namn, kod), if bokfort_resultat_kr < 0 { -1 } else { 1 }, bokfort_resultat_kr.abs(), vec![]),
        rad(("4.3a", "Nedskrivning av finansiella tillgångar", 7652), 1, nedskrivet_kr, nedskrivna),
        rad(("4.3b", "Andra bokförda kostnader som inte ska dras av", 7653), 1, ej_avdragsgilla_kr, ej_avdrag),
        rad(("4.5b", "Andra bokförda intäkter som inte ska tas upp", 7754), -1, ej_skattepliktiga_kr, ej_skatt),
        rad(slut, if skattemassigt_resultat_kr < 0 { -1 } else { 1 }, skattemassigt_resultat_kr.abs(), vec![]),
    ]
    .into_iter()
    .filter(|j| j.kronor != 0)
    .collect();

    let del_rows: Vec<Delagare> = sqlx::query_as("SELECT * FROM delagare WHERE foretag_id = ? ORDER BY plats")
        .bind(ar.foretag_id)
        .fetch_all(db.pool())
        .await?;
    let delar = delagare::arets_delar(db, ar, &del_rows, bokfort).await?;
    let ford = delagare::dela_som_resultatet(&del_rows, &delar, bokfort, Ore(skattemassigt_resultat_kr * 100));
    let hela = hela_kronor(&ford);
    let delagare = del_rows
        .into_iter()
        .map(|d| {
            let plats = d.plats as u8;
            let summa = |konton: &[u16]| -> i64 {
                konton.iter().filter_map(|n| alla_rorelser.get(&(2000 + 10 * u16::from(plats) + n))).map(|o| o.raw()).sum()
            };
            Ink4Delagare {
                plats,
                namn: d.namn,
                slag: d.slag,
                roll: d.roll,
                insats_ore: Ore(d.insats_ore),
                andel_t: d.andel_t,
                andel_n: d.andel_n,
                skattemassigt_resultat_kr: hela.get(&plats).copied().unwrap_or(0),
                // Samma konton som i `delagare::kapital`
                tillskott_kr: kronor(-summa(&[0, 6, 7, 8])),
                uttag_kr: kronor(summa(&[1, 2, 3, 4, 5])),
            }
        })
        .collect();

    Ok(Ink4Underlag {
        ar: ar.etikett(),
        tillgangar,
        eget_kapital,
        skulder,
        resultat,
        justeringar,
        bokfort_resultat_kr,
        ej_avdragsgilla_kr,
        ej_skattepliktiga_kr,
        skattemassigt_resultat_kr,
        delagare,
        varningar,
    })
}

/// Avrundar delarna till hela kronor som tillsammans blir summan. Kronan läggs där avrundningen var störst.
fn hela_kronor(delar: &BTreeMap<u8, Ore>) -> BTreeMap<u8, i64> {
    let mut kr: BTreeMap<u8, i64> = delar.iter().map(|(p, o)| (*p, kronor(o.raw()))).collect();
    let mut kvar = kronor(delar.values().map(|o| o.raw()).sum()) - kr.values().sum::<i64>();
    while kvar != 0 {
        let steg = kvar.signum();
        let Some(plats) = delar.iter().max_by_key(|(p, o)| (o.raw() - kr[p] * 100) * steg).map(|(p, _)| *p) else { break };
        *kr.entry(plats).or_default() += steg;
        kvar -= steg;
    }
    kr
}
