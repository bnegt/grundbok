//! Finansiella rapporter: resultaträkning, balansräkning, huvudbok, momsrapport och översikt.

use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate};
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
    /// Beloppet förra räkenskapsåret. Finns bara i en rapport med jämförelse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foregaende: Option<Ore>,
}

/// Året som en rapport jämförs med.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Jamforelsear {
    pub id: i64,
    pub ar: String,
    pub start: String,
    pub slut: String,
    /// Åren är inte lika långa, så beloppen går inte att jämföra rakt av
    pub annan_langd: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResultatJamforelse {
    #[serde(flatten)]
    pub ar: Jamforelsear,
    pub summa_intakter: Ore,
    pub summa_kostnader: Ore,
    pub resultat: Ore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BalansJamforelse {
    #[serde(flatten)]
    pub ar: Jamforelsear,
    pub summa_tillgangar: Ore,
    pub summa_ek_skulder: Ore,
    pub beraknat_resultat: Ore,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foregaende: Option<ResultatJamforelse>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BalansRapport {
    pub ar: String,
    pub tillgangar: Vec<RapportRad>,
    pub eget_kapital_och_skulder: Vec<RapportRad>,
    pub summa_tillgangar: Ore,
    pub summa_ek_skulder: Ore,
    pub beraknat_resultat: Ore,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foregaende: Option<BalansJamforelse>,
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

/// En bokföringsrad i grundboken.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrundbokRad {
    pub konto: u16,
    pub namn: String,
    pub ore: Ore,
}

/// En verifikation i registreringsordning (5 kap. 1 § BFL).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrundbokPost {
    pub verifikation_id: i64,
    pub nr: String,
    pub datum: String,
    pub skapad: String,
    pub text: String,
    pub motpart: String,
    pub hanvisning: String,
    pub kalla: String,
    pub rattar_id: Option<i64>,
    pub omslutning: Ore,
    pub rader: Vec<GrundbokRad>,
}

/// Grundbok i registreringsordning för ett räkenskapsår (5 kap. 1 § BFL).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrundbokRapport {
    pub ar: String,
    pub start: String,
    pub slut: String,
    pub antal: usize,
    pub summa_debet: Ore,
    pub summa_kredit: Ore,
    pub poster: Vec<GrundbokPost>,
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
            intakter.push(RapportRad { konto: k, namn, ore: -ore, foregaende: None });
        } else {
            kostnader.push(RapportRad { konto: k, namn, ore, foregaende: None });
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
        foregaende: None,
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
            tillgangar.push(RapportRad { konto: k, namn, ore, foregaende: None });
        } else {
            ek_skulder.push(RapportRad { konto: k, namn, ore: -ore, foregaende: None });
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
        foregaende: None,
    })
}

/// Längden i hela månader och dagar, så att ett skottår är lika långt som ett vanligt år.
fn langd(ar: &Rakenskapsar) -> Result<(i32, i64)> {
    let (start, efter) = (ar.start_date()?, ar.slut_date()? + chrono::Duration::days(1));
    let manader = (efter.year() - start.year()) * 12 + efter.month() as i32 - start.month() as i32;
    Ok((manader, i64::from(efter.day()) - i64::from(start.day())))
}

fn jamforelsear(ar: &Rakenskapsar, fore: &Rakenskapsar) -> Result<Jamforelsear> {
    Ok(Jamforelsear {
        id: fore.id,
        ar: fore.etikett(),
        start: fore.start.clone(),
        slut: fore.slut.clone(),
        annan_langd: langd(ar)? != langd(fore)?,
    })
}

/// Lägger förra årets belopp på raderna. Konton som bara finns förra året får en egen rad med noll i år.
fn jamfor(rader: &mut Vec<RapportRad>, fore: Vec<RapportRad>) {
    let mut fore: BTreeMap<u16, RapportRad> = fore.into_iter().map(|r| (r.konto, r)).collect();
    for r in rader.iter_mut() {
        r.foregaende = Some(fore.remove(&r.konto).map_or(Ore::ZERO, |f| f.ore));
    }
    rader.extend(fore.into_values().map(|f| RapportRad { ore: Ore::ZERO, foregaende: Some(f.ore), ..f }));
    rader.sort_by_key(|r| r.konto);
}

/// Resultaträkning med förra räkenskapsåret bredvid. Finns inget tidigare år är den som [`resultatrapport`].
pub async fn resultatrapport_jamford(db: &Db, ar: &Rakenskapsar) -> Result<ResultatRapport> {
    let mut r = resultatrapport(db, ar).await?;
    if let Some(fore) = tjanst::foregaende_ar(db, ar).await? {
        let f = resultatrapport(db, &fore).await?;
        jamfor(&mut r.intakter, f.intakter);
        jamfor(&mut r.kostnader, f.kostnader);
        r.foregaende = Some(ResultatJamforelse {
            ar: jamforelsear(ar, &fore)?,
            summa_intakter: f.summa_intakter,
            summa_kostnader: f.summa_kostnader,
            resultat: f.resultat,
        });
    }
    Ok(r)
}

/// Balansräkning med förra räkenskapsåret bredvid. Finns inget tidigare år är den som [`balansrapport`].
pub async fn balansrapport_jamford(db: &Db, ar: &Rakenskapsar) -> Result<BalansRapport> {
    let mut b = balansrapport(db, ar).await?;
    if let Some(fore) = tjanst::foregaende_ar(db, ar).await? {
        let f = balansrapport(db, &fore).await?;
        jamfor(&mut b.tillgangar, f.tillgangar);
        jamfor(&mut b.eget_kapital_och_skulder, f.eget_kapital_och_skulder);
        b.foregaende = Some(BalansJamforelse {
            ar: jamforelsear(ar, &fore)?,
            summa_tillgangar: f.summa_tillgangar,
            summa_ek_skulder: f.summa_ek_skulder,
            beraknat_resultat: f.beraknat_resultat,
        });
    }
    Ok(b)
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

/// Grundbok i registreringsordning (5 kap. 1 § BFL) med alla verifikationer, sammanställningsdatum, rader och summor.
pub async fn grundbok(db: &Db, ar: &Rakenskapsar) -> Result<GrundbokRapport> {
    let konton = alla_konton(db, ar.foretag_id).await?;
    let etikett = ar.etikett();

    #[allow(clippy::type_complexity)]
    let verar: Vec<(i64, String, i64, String, String, String, String, String, String, Option<i64>)> = sqlx::query_as(
        "SELECT id, serie, nummer, datum, skapad, text, motpart, hanvisning, kalla, rattar_id \
         FROM verifikation WHERE ar_id = ? ORDER BY serie, nummer, id",
    )
    .bind(ar.id)
    .fetch_all(db.pool())
    .await?;

    let alla_rader: Vec<(i64, i64, i64)> = sqlx::query_as(
        "SELECT r.verifikation_id, r.konto_id, r.ore FROM verifikationrad r \
         JOIN verifikation v ON v.id = r.verifikation_id \
         WHERE v.ar_id = ? ORDER BY r.verifikation_id, r.id",
    )
    .bind(ar.id)
    .fetch_all(db.pool())
    .await?;

    let mut rader_per_ver: BTreeMap<i64, Vec<GrundbokRad>> = BTreeMap::new();
    for (vid, konto_id, ore) in alla_rader {
        let konto = konto_id as u16;
        let namn = konton.get(&konto).map(|c| c.namn.clone()).unwrap_or_default();
        rader_per_ver.entry(vid).or_default().push(GrundbokRad { konto, namn, ore: Ore(ore) });
    }

    let mut summa_debet = Ore::ZERO;
    let mut summa_kredit = Ore::ZERO;
    let mut poster = Vec::with_capacity(verar.len());
    for (id, serie, nummer, datum, skapad, text, motpart, hanvisning, kalla, rattar_id) in verar {
        let rader = rader_per_ver.remove(&id).unwrap_or_default();
        let debet: Ore = rader.iter().filter(|r| r.ore.raw() > 0).map(|r| r.ore).sum();
        let kredit: Ore = rader.iter().filter(|r| r.ore.raw() < 0).map(|r| -r.ore).sum();
        summa_debet += debet;
        summa_kredit += kredit;
        poster.push(GrundbokPost {
            verifikation_id: id,
            nr: format!("{etikett}-{serie}{nummer}"),
            datum,
            skapad,
            text,
            motpart,
            hanvisning,
            kalla,
            rattar_id,
            omslutning: debet,
            rader,
        });
    }

    Ok(GrundbokRapport {
        ar: etikett,
        start: ar.start.clone(),
        slut: ar.slut.clone(),
        antal: poster.len(),
        summa_debet,
        summa_kredit,
        poster,
    })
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
