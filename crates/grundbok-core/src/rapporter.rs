//! Finansiella rapporter: resultaträkning, balansräkning, huvudbok, momsrapport och översikt.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::db::Db;
use crate::foretag::{alla_konton, Rakenskapsar};
use crate::tjanst;
use crate::types::{Ore, Result};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RapportRad {
    pub konto: u16,
    pub namn: String,
    pub ore: Ore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResultatRapport {
    pub ar: String,
    pub intakter: Vec<RapportRad>,
    pub kostnader: Vec<RapportRad>,
    pub summa_intakter: Ore,
    pub summa_kostnader: Ore,
    /// Vinst är positivt i rapporten (intäkter minus kostnader).
    pub resultat: Ore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BalansRapport {
    pub ar: String,
    pub tillgangar: Vec<RapportRad>,
    pub eget_kapital_och_skulder: Vec<RapportRad>,
    pub summa_tillgangar: Ore,
    pub summa_ek_skulder: Ore,
    pub beraknat_resultat: Ore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HuvudbokPost {
    pub verifikation_id: i64,
    pub nr: String,
    pub datum: String,
    pub text: String,
    pub motpart: String,
    pub ore: Ore,
    pub saldo: Ore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HuvudbokKonto {
    pub konto: u16,
    pub namn: String,
    pub ingaende: Ore,
    pub utgaende: Ore,
    pub poster: Vec<HuvudbokPost>,
}

/// Resultaträkning för ett räkenskapsår (exkl. årsavslutningsverifikation).
pub async fn resultatrapport(db: &Db, ar: &Rakenskapsar) -> Result<ResultatRapport> {
    let konton = alla_konton(db, ar.foretag_id).await?;
    let ror = tjanst::rorelser(db, ar.id, None, None, true).await?;

    let mut intakter = Vec::new();
    let mut kostnader = Vec::new();
    for (k, ore) in ror {
        if k < 3000 {
            continue;
        }
        let namn = konton.get(&k).map(|c| c.namn.clone()).unwrap_or_default();
        if k < 4000 || (8300..=8399).contains(&k) {
            // Intäkter är kredit (negativa) i bokföringen → visa som positiva i rapporten
            intakter.push(RapportRad { konto: k, namn, ore: -ore });
        } else {
            kostnader.push(RapportRad { konto: k, namn, ore });
        }
    }
    let summa_intakter: Ore = intakter.iter().map(|r| r.ore).sum();
    let summa_kostnader: Ore = kostnader.iter().map(|r| r.ore).sum();
    Ok(ResultatRapport {
        ar: ar.etikett(),
        intakter,
        kostnader,
        summa_intakter,
        summa_kostnader,
        resultat: summa_intakter - summa_kostnader,
    })
}

/// Balansräkning per slutet av räkenskapsåret.
pub async fn balansrapport(db: &Db, ar: &Rakenskapsar) -> Result<BalansRapport> {
    let konton = alla_konton(db, ar.foretag_id).await?;
    let ub = tjanst::utgaende(db, ar).await?;
    let res = tjanst::resultat(db, ar.id).await?;

    let mut tillgangar = Vec::new();
    let mut ek_skulder = Vec::new();
    for (k, ore) in ub {
        let namn = konton.get(&k).map(|c| c.namn.clone()).unwrap_or_default();
        if k < 2000 {
            tillgangar.push(RapportRad { konto: k, namn, ore });
        } else {
            ek_skulder.push(RapportRad { konto: k, namn, ore: -ore });
        }
    }
    let summa_tillgangar: Ore = tillgangar.iter().map(|r| r.ore).sum();
    let summa_ek_skulder: Ore = ek_skulder.iter().map(|r| r.ore).sum();
    Ok(BalansRapport {
        ar: ar.etikett(),
        tillgangar,
        eget_kapital_och_skulder: ek_skulder,
        summa_tillgangar,
        summa_ek_skulder,
        beraknat_resultat: -res,
    })
}

/// Huvudbok för ett räkenskapsår (valfritt filtrerat på ett specifikt konto).
pub async fn huvudbok(
    db: &Db,
    ar: &Rakenskapsar,
    konto_filter: Option<u16>,
) -> Result<Vec<HuvudbokKonto>> {
    let konton = alla_konton(db, ar.foretag_id).await?;
    let ib = tjanst::ingaende(db, ar).await?;

    type HuvudbokSqlRow = (i64, String, i64, String, String, String, i64, i64);
    type HuvudbokEntry = (i64, String, String, String, String, Ore);
    let rows: Vec<HuvudbokSqlRow> = if let Some(k) = konto_filter {
        sqlx::query_as(
            "SELECT v.id, v.serie, v.nummer, v.datum, v.text, v.motpart, r.konto_id, r.ore \
             FROM verifikationrad r \
             JOIN verifikation v ON v.id = r.verifikation_id \
             WHERE v.ar_id = ? AND r.konto_id = ? \
             ORDER BY v.datum, v.nummer, r.id",
        )
        .bind(ar.id)
        .bind(i64::from(k))
        .fetch_all(db.pool())
        .await?
    } else {
        sqlx::query_as(
            "SELECT v.id, v.serie, v.nummer, v.datum, v.text, v.motpart, r.konto_id, r.ore \
             FROM verifikationrad r \
             JOIN verifikation v ON v.id = r.verifikation_id \
             WHERE v.ar_id = ? \
             ORDER BY r.konto_id, v.datum, v.nummer, r.id",
        )
        .bind(ar.id)
        .fetch_all(db.pool())
        .await?
    };

    let mut per_konto: BTreeMap<u16, Vec<HuvudbokEntry>> = BTreeMap::new();
    let etikett = ar.etikett();
    for (vid, serie, nummer, datum, text, motpart, konto_id, ore) in rows {
        per_konto.entry(konto_id as u16).or_default().push((
            vid,
            format!("{etikett}-{serie}{nummer}"),
            datum,
            text,
            motpart,
            Ore(ore),
        ));
    }

    // Ta med konton som har ingående balans även utan rörelser
    for &k in ib.keys() {
        if konto_filter.is_none_or(|f| f == k) {
            per_konto.entry(k).or_default();
        }
    }

    let mut ut = Vec::new();
    for (k, rader) in per_konto {
        let ingaende = *ib.get(&k).unwrap_or(&Ore::ZERO);
        let mut saldo = ingaende;
        let mut poster = Vec::with_capacity(rader.len());
        for (vid, nr, datum, text, motpart, ore) in rader {
            saldo += ore;
            poster.push(HuvudbokPost {
                verifikation_id: vid,
                nr,
                datum,
                text,
                motpart,
                ore,
                saldo,
            });
        }
        ut.push(HuvudbokKonto {
            konto: k,
            namn: konton.get(&k).map(|c| c.namn.clone()).unwrap_or_default(),
            ingaende,
            utgaende: saldo,
            poster,
        });
    }
    Ok(ut)
}

/// Momsrapport för godtyckligt datumintervall.
pub async fn momsrapport(
    db: &Db,
    foretag_id: i64,
    fran: NaiveDate,
    tom: NaiveDate,
) -> Result<BTreeMap<String, i64>> {
    tjanst::momsrutor(db, foretag_id, fran, tom).await
}
