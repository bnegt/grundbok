//! K2-årsredovisning för aktiebolag enligt BFNAR 2016:10 (ÅRL).
//!
//! Producerar komplett strukturerat underlag (och PDF via `pdf::k2_arsredovisning_pdf`) med:
//! - Förvaltningsberättelse, flerårsöversikt och förändring av eget kapital
//! - Resultaträkning och balansräkning med jämförelseår
//! - Noter (redovisningsprinciper K2, anläggningstillgångar) och fastställelseintyg

use serde::{Deserialize, Serialize};

use crate::db::Db;
use crate::foretag::{hamta_foretag, Rakenskapsar};
use crate::ink2::{self, Ink2Post};
use crate::tjanst;
use crate::types::{avrunda_kvot, Bolagsform, Fel, Result};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlerarsRad {
    pub ar: String,
    pub nettoomsattning_kr: i64,
    pub resultat_efter_fin_kr: i64,
    pub balansomslutning_kr: i64,
    pub soliditet_procent: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EgetKapitalOversikt {
    pub bundet_ek_kr: i64,
    pub fritt_ek_kr: i64,
    pub arets_resultat_kr: i64,
    pub summa_ek_kr: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct K2Arsredovisning {
    pub foretag_namn: String,
    pub orgnr: String,
    pub sate: String,
    pub i_likvidation: bool,
    pub verksamhet: String,
    pub ar: String,
    pub start: String,
    pub slut: String,
    pub foregaende_ar: Option<String>,
    pub flerarsoversikt: Vec<FlerarsRad>,
    pub eget_kapital: EgetKapitalOversikt,
    pub resultat: Vec<Ink2Post>,
    pub resultat_foregaende: Vec<Ink2Post>,
    pub tillgangar: Vec<Ink2Post>,
    pub tillgangar_foregaende: Vec<Ink2Post>,
    pub ek_och_skulder: Vec<Ink2Post>,
    pub ek_och_skulder_foregaende: Vec<Ink2Post>,
    pub summa_tillgangar_kr: i64,
    pub summa_ek_skulder_kr: i64,
    pub arets_resultat_kr: i64,
    #[serde(default)]
    pub medelantal_anstallda: Option<u32>,
    #[serde(default)]
    pub har_lonekostnader: bool,
    pub noter: Vec<String>,
}

async fn berakna_flerarsrad(db: &Db, ar: &Rakenskapsar) -> Result<FlerarsRad> {
    let ub = tjanst::utgaende(db, ar).await?;
    let ror = tjanst::rorelser(db, ar.id, None, None, true).await?;

    let oms_ore: i64 = ror
        .iter()
        .filter(|(&k, _)| (3000..=3799).contains(&k))
        .map(|(_, v)| -v.raw())
        .sum();
    let res_fin_ore: i64 = ror
        .iter()
        .filter(|(&k, _)| (3000..=8499).contains(&k))
        .map(|(_, v)| -v.raw())
        .sum();
    let tillg_ore: i64 = ub
        .iter()
        .filter(|(&k, _)| k < 2000)
        .map(|(_, v)| v.raw())
        .sum();
    let ek_ore: i64 = ub
        .iter()
        .filter(|(&k, _)| (2000..=2099).contains(&k))
        .map(|(_, v)| -v.raw())
        .sum();
    let obesk_ore: i64 = ub
        .iter()
        .filter(|(&k, _)| (2100..=2199).contains(&k))
        .map(|(_, v)| -v.raw())
        .sum();

    // Justerat eget kapital = EK + 79,4 % av obeskattade reserver
    let just_ek = ek_ore as f64 + (obesk_ore as f64) * 0.794;
    let soliditet = if tillg_ore > 0 {
        ((just_ek / tillg_ore as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    };

    Ok(FlerarsRad {
        ar: ar.etikett(),
        nettoomsattning_kr: avrunda_kvot(i128::from(oms_ore), 100),
        resultat_efter_fin_kr: avrunda_kvot(i128::from(res_fin_ore), 100),
        balansomslutning_kr: avrunda_kvot(i128::from(tillg_ore), 100),
        soliditet_procent: soliditet,
    })
}

/// Sammanställer komplett K2-årsredovisning för ett aktiebolags räkenskapsår.
pub async fn berakna(db: &Db, ar: &Rakenskapsar) -> Result<K2Arsredovisning> {
    berakna_med_anstallda(db, ar, None).await
}

/// Sammanställer K2-årsredovisning för ett aktiebolag med angivet medelantal anställda (ÅRL 5 kap. 20 §).
/// Utelämnas antalet sätts det automatiskt till 0 om inga löner bokförts på 7000–7399.
pub async fn berakna_med_anstallda(
    db: &Db,
    ar: &Rakenskapsar,
    medelantal_anstallda: Option<u32>,
) -> Result<K2Arsredovisning> {
    let f = hamta_foretag(db, ar.foretag_id).await?;
    if f.bolagsform() != Bolagsform::Ab {
        return Err(Fel::regel("K2-årsredovisning för aktiebolag gäller bara bolagsform 'ab'"));
    }

    let ink = ink2::berakna(db, ar).await?;
    let fore = tjanst::foregaende_ar(db, ar).await?;
    let fore_ink = match &fore {
        Some(fa) => Some(ink2::berakna(db, fa).await?),
        None => None,
    };

    let mut flerars = vec![berakna_flerarsrad(db, ar).await?];
    if let Some(ref fa) = fore {
        flerars.push(berakna_flerarsrad(db, fa).await?);
    }

    let ub = tjanst::utgaende(db, ar).await?;
    let bundet_ore: i64 = ub
        .iter()
        .filter(|(&k, _)| (2080..=2089).contains(&k))
        .map(|(_, v)| -v.raw())
        .sum();
    let fritt_ore: i64 = ub
        .iter()
        .filter(|(&k, _)| (2090..=2098).contains(&k))
        .map(|(_, v)| -v.raw())
        .sum();
    let arets_res_kr = ink.bokfort_resultat_fore_skatt_kr - ink.bokford_skatt_kr;
    let bundet_kr = avrunda_kvot(i128::from(bundet_ore), 100);
    let fritt_kr = avrunda_kvot(i128::from(fritt_ore), 100);

    let summa_tillg: i64 = ink.tillgangar.iter().map(|p| p.kronor).sum();
    let summa_ek_skuld: i64 = ink.eget_kapital_och_skulder.iter().map(|p| p.kronor).sum();

    let ror = tjanst::rorelser(db, ar.id, None, None, true).await?;
    let har_lonekostnader = ror.iter().any(|(&k, v)| (7000..=7399).contains(&k) && !v.is_zero());
    let anstallda = match medelantal_anstallda {
        Some(n) => Some(n),
        None if !har_lonekostnader => Some(0),
        None => None,
    };
    let not3 = match anstallda {
        Some(0) => "Not 3 Anställda: Bolaget har inte haft några anställda under räkenskapsåret (medelantalet anställda: 0).".to_string(),
        Some(n) => format!("Not 3 Anställda: Medelantalet anställda har under räkenskapsåret uppgått till {n}."),
        None => "Not 3 Anställda: Medelantalet anställda ska anges (lönekostnader har bokförts under året).".to_string(),
    };

    let noter = vec![
        "Not 1 Redovisningsprinciper: Årsredovisningen är upprättad i enlighet med årsredovisningslagen och BFNAR 2016:10 Årsredovisning i mindre företag (K2).".to_string(),
        "Not 2 Materiella anläggningstillgångar: Skrivs av systematiskt över bedömd nyttjandeperiod. Skillnad mellan planenlig och skattemässig avskrivning redovisas som överavskrivning.".to_string(),
        not3,
    ];

    Ok(K2Arsredovisning {
        foretag_namn: f.namn,
        orgnr: f.orgnr,
        sate: f.sate,
        i_likvidation: f.i_likvidation,
        verksamhet: f.verksamhet,
        ar: ar.etikett(),
        start: ar.start.clone(),
        slut: ar.slut.clone(),
        foregaende_ar: fore.map(|a| a.etikett()),
        flerarsoversikt: flerars,
        eget_kapital: EgetKapitalOversikt {
            bundet_ek_kr: bundet_kr,
            fritt_ek_kr: fritt_kr,
            arets_resultat_kr: arets_res_kr,
            summa_ek_kr: bundet_kr + fritt_kr + arets_res_kr,
        },
        resultat: ink.resultat,
        resultat_foregaende: fore_ink.as_ref().map_or_else(Vec::new, |i| i.resultat.clone()),
        tillgangar: ink.tillgangar,
        tillgangar_foregaende: fore_ink.as_ref().map_or_else(Vec::new, |i| i.tillgangar.clone()),
        ek_och_skulder: ink.eget_kapital_och_skulder,
        ek_och_skulder_foregaende: fore_ink
            .as_ref()
            .map_or_else(Vec::new, |i| i.eget_kapital_och_skulder.clone()),
        summa_tillgangar_kr: summa_tillg,
        summa_ek_skulder_kr: summa_ek_skuld,
        arets_resultat_kr: arets_res_kr,
        medelantal_anstallda: anstallda,
        har_lonekostnader,
        noter,
    })
}
