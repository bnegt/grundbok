//! Reskontra: öppna kund- och leverantörsfakturor per valfritt datum i 4 åldershinkar,
//! samt avstämning mot konto 1510 och 2440.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::db::Db;
use crate::betalning::{galler_per, LEV_BETALKONTO, LEV_REGLERAT, REGLERAT};
use crate::faktura::{fakturasummor, rader_efter_kredit, Faktura, Kund};
use crate::foretag::Rakenskapsar;
use crate::kontoplan;
use crate::tjanst;
use crate::underlag::Underlag;
use crate::types::{Ore, Result};

pub const HINKAR: &[&str] = &["Ej förfallet", "1–30 dagar", "31–60 dagar", "Över 60 dagar"];

fn hink_index(dagar: i64) -> usize {
    if dagar <= 0 {
        0
    } else if dagar <= 30 {
        1
    } else if dagar <= 60 {
        2
    } else {
        3
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReskontraPost {
    pub id: i64,
    pub motpart: String,
    pub referens: String,
    pub datum: String,
    pub forfallodatum: Option<String>,
    pub dagar_forfallen: i64,
    pub hink: usize,
    pub ore: Ore,
    pub bokfort_ore: Ore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReskontraGrupp {
    pub namn: String,
    pub hinkar: [Ore; 4],
    pub summa: Ore,
    pub poster: Vec<ReskontraPost>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReskontraRapport {
    pub slag: String,
    pub dag: NaiveDate,
    pub hinkar: [Ore; 4],
    pub summa: Ore,
    pub bokfort: Ore,
    pub grupper: Vec<ReskontraGrupp>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReskontraAvstamning {
    pub namn: String,
    pub konto: u16,
    pub bokfort_saldo: Ore,
    pub reskontra_summa: Ore,
    pub skillnad: Ore,
}

/// Hämtar öppna poster i kundreskontra (`"kund"`) eller leverantörsreskontra (`"lev"`) en given dag.
pub async fn poster(db: &Db, foretag_id: i64, slag: &str, dag: NaiveDate) -> Result<Vec<ReskontraPost>> {
    let dag_str = dag.format("%Y-%m-%d").to_string();
    let mut ut = Vec::new();

    if slag == "kund" {
        let fakturor: Vec<Faktura> = sqlx::query_as(
            "SELECT * FROM faktura WHERE foretag_id = ? AND nummer IS NOT NULL AND krediterar_id IS NULL AND datum <= ? ORDER BY datum, id",
        )
        .bind(foretag_id)
        .bind(&dag_str)
        .fetch_all(db.pool())
        .await?;

        for f in fakturor {
            let kund: Kund = sqlx::query_as("SELECT * FROM kund WHERE id = ?")
                .bind(f.kund_id)
                .fetch_one(db.pool())
                .await?;
            let rader = {
                let mut anslutning = db.pool().acquire().await?;
                rader_efter_kredit(&mut anslutning, f.id, Some(&dag_str)).await?
            };
            let total = fakturasummor(&rader).total;

            // Bokfört saldo på 1510 för den här fakturan fram till och med `dag`
            let (antal_1510, bokf_1510): (i64, Option<i64>) = sqlx::query_as(&format!(
                "SELECT COUNT(*), SUM(r.ore) FROM verifikationrad r \
                 JOIN verifikation v ON v.id = r.verifikation_id \
                 JOIN koppling k ON k.verifikation_id = v.id \
                 WHERE k.faktura_id = ? AND r.konto_id = ? AND {}",
                galler_per(3)
            ))
            .bind(f.id)
            .bind(i64::from(kontoplan::KUNDFORDRAN))
            .bind(&dag_str)
            .fetch_one(db.pool())
            .await?;
            let bokfort = Ore(bokf_1510.unwrap_or(0));

            // Betalt belopp via kopplade bank-/betalningsverifikationer fram till `dag`
            let (betalt_bank,): (Option<i64>,) = sqlx::query_as(&format!(
                "SELECT SUM(r.ore) FROM verifikationrad r \
                 JOIN verifikation v ON v.id = r.verifikation_id \
                 JOIN koppling k ON k.verifikation_id = v.id \
                 WHERE k.faktura_id = ? AND {REGLERAT} AND {}",
                galler_per(2)
            ))
            .bind(f.id)
            .bind(&dag_str)
            .fetch_one(db.pool())
            .await?;
            let betalt = Ore(betalt_bank.unwrap_or(0));
            let kvar = if antal_1510 > 0 {
                bokfort
            } else {
                total - betalt
            };

            if !kvar.is_zero() || !bokfort.is_zero() {
                let forfallo = f
                    .forfallodatum
                    .as_deref()
                    .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());
                let dagar = forfallo.map_or(0, |d| (dag - d).num_days());
                ut.push(ReskontraPost {
                    id: f.id,
                    motpart: kund.namn,
                    referens: format!("Faktura {}", f.nummer.unwrap_or(0)),
                    datum: f.datum.unwrap_or_default(),
                    forfallodatum: f.forfallodatum,
                    dagar_forfallen: dagar.max(0),
                    hink: hink_index(dagar),
                    ore: kvar,
                    bokfort_ore: bokfort,
                });
            }
        }
    } else {
        // Vid kontantmetoden finns skulden inte på 2440. Där räknas fakturor som betalades från banken efter `dag`,
        // med samma villkor som när bokslutet tar upp obetalda leverantörsfakturor.
        let underlag: Vec<Underlag> = sqlx::query_as(&format!(
            "SELECT * FROM underlag u \
             WHERE u.foretag_id = ? \
               AND ( \
                 (u.status = 'obetald' AND (u.datum IS NULL OR u.datum <= ?)) \
                 OR (u.status = 'bokford' AND u.datum <= ? AND EXISTS ( \
                   SELECT 1 FROM koppling k \
                   JOIN verifikation v ON v.id = k.verifikation_id \
                   JOIN verifikationrad r ON r.verifikation_id = v.id \
                   WHERE k.underlag_id = u.id AND k.makulerad = 0 AND v.datum > ? \
                     AND {LEV_BETALKONTO} AND r.ore < 0 \
                 )) \
                 OR EXISTS ( \
                   SELECT 1 FROM koppling k \
                   JOIN verifikation v ON v.id = k.verifikation_id \
                   JOIN verifikationrad r ON r.verifikation_id = v.id \
                   WHERE k.underlag_id = u.id AND r.konto_id = ? AND {} \
                 ) \
               ) \
             ORDER BY u.datum, u.id",
            galler_per(6)
        ))
        .bind(foretag_id)
        .bind(&dag_str)
        .bind(&dag_str)
        .bind(&dag_str)
        .bind(i64::from(kontoplan::LEVSKULD))
        .bind(&dag_str)
        .fetch_all(db.pool())
        .await?;
        for u in underlag {
            let (antal_2440, bokf_2440): (i64, Option<i64>) = sqlx::query_as(&format!(
                "SELECT COUNT(*), SUM(r.ore) FROM verifikationrad r \
                 JOIN verifikation v ON v.id = r.verifikation_id \
                 JOIN koppling k ON k.verifikation_id = v.id \
                 WHERE k.underlag_id = ? AND r.konto_id = ? AND {}",
                galler_per(3)
            ))
            .bind(u.id)
            .bind(i64::from(kontoplan::LEVSKULD))
            .bind(&dag_str)
            .fetch_one(db.pool())
            .await?;
            let bokfort = Ore(-bokf_2440.unwrap_or(0));
            let (betalt,): (Option<i64>,) = sqlx::query_as(&format!(
                "SELECT SUM(-r.ore) FROM verifikationrad r \
                 JOIN verifikation v ON v.id = r.verifikation_id \
                 JOIN koppling k ON k.verifikation_id = v.id \
                 WHERE k.underlag_id = ? AND {LEV_REGLERAT} AND {}",
                galler_per(2)
            ))
            .bind(u.id)
            .bind(&dag_str)
            .fetch_one(db.pool())
            .await?;
            let total = Ore(u.total_ore.unwrap_or(0));
            let kvar = if antal_2440 > 0 {
                bokfort
            } else {
                total - Ore(betalt.unwrap_or(0))
            };
            if !kvar.is_zero() || !bokfort.is_zero() {
                let forfallo = u
                    .forfallodatum
                    .as_deref()
                    .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());
                let dagar = forfallo.map_or(0, |d| (dag - d).num_days());
                ut.push(ReskontraPost {
                    id: u.id,
                    motpart: if u.leverantor.is_empty() { u.filnamn.clone() } else { u.leverantor },
                    referens: u.filnamn,
                    datum: u.datum.unwrap_or_default(),
                    forfallodatum: u.forfallodatum,
                    dagar_forfallen: dagar.max(0),
                    hink: hink_index(dagar),
                    ore: kvar,
                    bokfort_ore: bokfort,
                });
            }
        }
    }

    Ok(ut)
}

/// Bygger grupperad reskontrarapport med åldershinkar.
pub async fn reskontra(db: &Db, foretag_id: i64, slag: &str, dag: NaiveDate) -> Result<ReskontraRapport> {
    let alla = poster(db, foretag_id, slag, dag).await?;
    let mut per_motpart: BTreeMap<String, Vec<ReskontraPost>> = BTreeMap::new();
    let mut tot_hinkar = [Ore::ZERO; 4];
    let mut summa = Ore::ZERO;
    let mut bokfort = Ore::ZERO;

    for p in alla {
        tot_hinkar[p.hink] += p.ore;
        summa += p.ore;
        bokfort += p.bokfort_ore;
        per_motpart.entry(p.motpart.clone()).or_default().push(p);
    }

    let grupper = per_motpart
        .into_iter()
        .map(|(namn, poster)| {
            let mut h = [Ore::ZERO; 4];
            let mut s = Ore::ZERO;
            for p in &poster {
                h[p.hink] += p.ore;
                s += p.ore;
            }
            ReskontraGrupp {
                namn,
                hinkar: h,
                summa: s,
                poster,
            }
        })
        .collect();

    Ok(ReskontraRapport {
        slag: slag.to_string(),
        dag,
        hinkar: tot_hinkar,
        summa,
        bokfort,
        grupper,
    })
}

/// Stämmer av kund- och leverantörsreskontra mot huvudbokens saldon på 1510 och 2440.
pub async fn avstamning(db: &Db, foretag_id: i64, dag: NaiveDate) -> Result<Vec<ReskontraAvstamning>> {
    let dag_str = dag.format("%Y-%m-%d").to_string();
    let ar: Option<Rakenskapsar> = sqlx::query_as(
        "SELECT * FROM rakenskapsar WHERE foretag_id = ? AND start <= ? AND slut >= ? LIMIT 1",
    )
    .bind(foretag_id)
    .bind(&dag_str)
    .bind(&dag_str)
    .fetch_optional(db.pool())
    .await?;

    let mut ut = Vec::new();
    for (namn, slag, konto, tecken) in [
        ("Kundfordringar", "kund", kontoplan::KUNDFORDRAN, 1i64),
        ("Leverantörsskulder", "lev", kontoplan::LEVSKULD, -1i64),
    ] {
        let bokf_saldo = if let Some(ref a) = ar {
            let ib = *tjanst::ingaende(db, a).await?.get(&konto).unwrap_or(&Ore::ZERO);
            let ror = *tjanst::rorelser(db, a.id, None, Some(dag), false)
                .await?
                .get(&konto)
                .unwrap_or(&Ore::ZERO);
            Ore((ib + ror).raw() * tecken)
        } else {
            Ore::ZERO
        };
        let resk_sum: Ore = poster(db, foretag_id, slag, dag)
            .await?
            .into_iter()
            .map(|p| p.bokfort_ore)
            .sum();
        ut.push(ReskontraAvstamning {
            namn: namn.to_string(),
            konto,
            bokfort_saldo: bokf_saldo,
            reskontra_summa: resk_sum,
            skillnad: bokf_saldo - resk_sum,
        });
    }
    Ok(ut)
}
