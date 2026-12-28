//! Löpande kontroll av bokföringen: balans, nummerserie, filer, reskontra och bankavstämning.

use std::collections::BTreeSet;

use chrono::NaiveDate;
use serde::Serialize;

use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::filstore::FileStore;
use crate::foretag::{alla_konton, Rakenskapsar};
use crate::paket::{self, Filkontroll};
use crate::reskontra::{self, ReskontraAvstamning};
use crate::tjanst;
use crate::types::{Ore, Result};

/// En verifikation vars rader inte summerar till noll.
#[derive(Debug, Clone, Serialize)]
pub struct ObalanseradVerifikation {
    pub verifikation_id: i64,
    pub nr: String,
    pub summa_ore: Ore,
}

/// Saknade nummer i en nummerserie, eller en räknare som inte stämmer med verifikationerna.
#[derive(Debug, Clone, Serialize)]
pub struct Nummerfel {
    pub ar: String,
    pub serie: String,
    pub saknas: Vec<i64>,
    /// Nästa nummer enligt räkenskapsåret, om det inte är högsta nummer + 1.
    pub nasta_enligt_ar: Option<i64>,
    pub nasta_forvantat: i64,
}

/// Bokfört saldo mot saldot enligt banken för ett konto.
#[derive(Debug, Clone, Serialize)]
pub struct BankKontroll {
    pub konto: u16,
    pub namn: String,
    pub bokfort_ore: Ore,
    /// Senast kända saldo enligt bankens rader till och med datumet.
    pub bank_ore: Option<Ore>,
    pub bank_datum: Option<String>,
    pub skillnad: Option<Ore>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Bokforingskontroll {
    pub datum: String,
    pub obalanserade: Vec<ObalanseradVerifikation>,
    pub nummerfel: Vec<Nummerfel>,
    pub filer: Filkontroll,
    pub reskontra: Vec<ReskontraAvstamning>,
    pub bank: Vec<BankKontroll>,
    /// `true` om balans, nummerserie, filer och reskontra är utan anmärkning. Banksaldon visas separat.
    pub ok: bool,
}

/// Kontrollerar att varje verifikation balanserar.
pub async fn obalanserade_verifikationer(db: &Db, foretag_id: i64) -> Result<Vec<ObalanseradVerifikation>> {
    let rader: Vec<(i64, String, i64, i64, i64, String, String)> = sqlx::query_as(
        "SELECT v.id, v.serie, v.nummer, SUM(r.ore), a.id, a.start, a.slut \
         FROM verifikation v \
         JOIN rakenskapsar a ON a.id = v.ar_id \
         JOIN verifikationrad r ON r.verifikation_id = v.id \
         WHERE a.foretag_id = ? \
         GROUP BY v.id HAVING SUM(r.ore) <> 0 \
         ORDER BY v.id",
    )
    .bind(foretag_id)
    .fetch_all(db.pool())
    .await?;
    Ok(rader
        .into_iter()
        .map(|(id, serie, nummer, summa, _, start, slut)| ObalanseradVerifikation {
            verifikation_id: id,
            nr: format!("{}-{serie}{nummer}", etikett(&start, &slut)),
            summa_ore: Ore(summa),
        })
        .collect())
}

fn etikett(start: &str, slut: &str) -> String {
    let s = start.get(..4).unwrap_or(start);
    let e = slut.get(..4).unwrap_or(slut);
    if s == e { s.to_string() } else { format!("{s}/{}", e.get(2..).unwrap_or(e)) }
}

/// Kontrollerar att nummerserierna saknar luckor och att räknaren stämmer.
pub async fn nummerfel(db: &Db, foretag_id: i64) -> Result<Vec<Nummerfel>> {
    let ar_lista: Vec<Rakenskapsar> =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE foretag_id = ? ORDER BY start")
            .bind(foretag_id)
            .fetch_all(db.pool())
            .await?;
    let mut ut = Vec::new();
    for ar in ar_lista {
        let rader: Vec<(String, i64)> =
            sqlx::query_as("SELECT serie, nummer FROM verifikation WHERE ar_id = ? ORDER BY serie, nummer")
                .bind(ar.id)
                .fetch_all(db.pool())
                .await?;
        let serier: BTreeSet<String> = rader.iter().map(|(s, _)| s.clone()).collect();
        for serie in serier {
            let nummer: BTreeSet<i64> =
                rader.iter().filter(|(s, _)| *s == serie).map(|(_, n)| *n).collect();
            let hogsta = nummer.iter().next_back().copied().unwrap_or(0);
            let saknas: Vec<i64> = (1..=hogsta).filter(|n| !nummer.contains(n)).collect();
            // Räknaren `nasta_vernr` gäller serien A; andra serier har ingen egen räknare.
            let nasta = (serie == "A" && ar.nasta_vernr != hogsta + 1).then_some(ar.nasta_vernr);
            if !saknas.is_empty() || nasta.is_some() {
                ut.push(Nummerfel {
                    ar: ar.etikett(),
                    serie,
                    saknas,
                    nasta_enligt_ar: nasta,
                    nasta_forvantat: hogsta + 1,
                });
            }
        }
    }
    Ok(ut)
}

/// Bankkonton med bokfört saldo och saldot enligt bankens senaste rad till och med `dag`.
pub async fn bankavstamningar(db: &Db, foretag_id: i64, dag: NaiveDate) -> Result<Vec<BankKontroll>> {
    let dag_str = dag.format("%Y-%m-%d").to_string();
    let konton: Vec<(i64,)> = sqlx::query_as(
        "SELECT konto_id FROM bankkonto WHERE foretag_id = ? \
         UNION SELECT konto_id FROM bankimport WHERE foretag_id = ? \
         ORDER BY 1",
    )
    .bind(foretag_id)
    .bind(foretag_id)
    .fetch_all(db.pool())
    .await?;

    let ar: Option<Rakenskapsar> = sqlx::query_as(
        "SELECT * FROM rakenskapsar WHERE foretag_id = ? AND start <= ? AND slut >= ? LIMIT 1",
    )
    .bind(foretag_id)
    .bind(&dag_str)
    .bind(&dag_str)
    .fetch_optional(db.pool())
    .await?;
    let namn = alla_konton(db, foretag_id).await?;

    let mut ut = Vec::new();
    for (konto_id,) in konton {
        let konto = konto_id as u16;
        let bokfort = match ar {
            Some(ref a) => {
                let ib = tjanst::ingaende(db, a).await?.get(&konto).copied().unwrap_or(Ore::ZERO);
                let ror = tjanst::rorelser(db, a.id, None, Some(dag), false)
                    .await?
                    .get(&konto)
                    .copied()
                    .unwrap_or(Ore::ZERO);
                ib + ror
            }
            None => Ore::ZERO,
        };
        let bank: Option<(i64, String)> = sqlx::query_as(
            "SELECT t.saldo_ore, t.datum FROM banktransaktion t \
             JOIN bankimport i ON i.id = t.imp_id \
             WHERE i.foretag_id = ? AND i.konto_id = ? AND t.datum <= ? AND t.saldo_ore IS NOT NULL \
             ORDER BY t.datum DESC, t.id DESC LIMIT 1",
        )
        .bind(foretag_id)
        .bind(konto_id)
        .bind(&dag_str)
        .fetch_optional(db.pool())
        .await?;
        let (bank_ore, bank_datum) = match bank {
            Some((s, d)) => (Some(Ore(s)), Some(d)),
            None => (None, None),
        };
        ut.push(BankKontroll {
            konto,
            namn: namn.get(&konto).map(|k| k.namn.clone()).unwrap_or_default(),
            bokfort_ore: bokfort,
            bank_ore,
            bank_datum,
            skillnad: bank_ore.map(|b| b - bokfort),
        });
    }
    Ok(ut)
}

/// Samlad löpande kontroll av bokföringen per `dag`.
pub async fn kontrollera(
    db: &Db,
    store: &FileStore,
    ctx: &ForetagCtx,
    dag: NaiveDate,
) -> Result<Bokforingskontroll> {
    let obalanserade = obalanserade_verifikationer(db, ctx.id()).await?;
    let nummerfel = nummerfel(db, ctx.id()).await?;
    let filer = paket::kontrollera_filer(db, store, ctx).await?;
    let reskontra = reskontra::avstamning(db, ctx.id(), dag).await?;
    let bank = bankavstamningar(db, ctx.id(), dag).await?;
    let ok = obalanserade.is_empty()
        && nummerfel.is_empty()
        && filer.trasiga.is_empty()
        && reskontra.iter().all(|r| r.skillnad.is_zero());
    Ok(Bokforingskontroll {
        datum: dag.format("%Y-%m-%d").to_string(),
        obalanserade,
        nummerfel,
        filer,
        reskontra,
        bank,
        ok,
    })
}
