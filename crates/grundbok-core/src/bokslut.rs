//! Årsavslut, delägarfördelning (HB) och versionshanterad systemdokumentation (BFL).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::filstore::FileStore;
use crate::foretag::{hamta_foretag, Delagare, Rakenskapsar};
use crate::kontoplan;
use crate::tjanst::{self, NyRad, NyVerifikation, VerifikationMedRader, INTERN};
use crate::types::{avrunda_kvot, Bolagsform, Fel, Ore, Result};

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Dokumentation {
    pub id: i64,
    pub foretag_id: i64,
    pub version: i64,
    pub text: String,
    pub sha256: String,
    pub skapad: String,
    pub skapad_av_id: i64,
}

/// Fördelar ett belopp (t.ex. årets resultat i ett handelsbolag) mellan delägarna med öresutjämning på plats 1.
pub fn fordela_hb(delagare: &[Delagare], belopp: Ore) -> BTreeMap<u8, Ore> {
    if delagare.is_empty() {
        return BTreeMap::new();
    }
    // Gemensam nämnare: summera bråktalen andel_t / andel_n
    let mut resultat = BTreeMap::new();
    let total_t: i128 = delagare
        .iter()
        .map(|d| {
            let other_n: i128 = delagare
                .iter()
                .filter(|o| o.id != d.id)
                .map(|o| i128::from(o.andel_n))
                .product();
            i128::from(d.andel_t) * other_n
        })
        .sum();
    if total_t == 0 {
        return resultat;
    }

    let mut kvar = belopp.raw();
    for (idx, d) in delagare.iter().enumerate() {
        if idx + 1 == delagare.len() {
            resultat.insert(d.plats as u8, Ore(kvar));
        } else {
            let other_n: i128 = delagare
                .iter()
                .filter(|o| o.id != d.id)
                .map(|o| i128::from(o.andel_n))
                .product();
            let del = avrunda_kvot(
                i128::from(belopp.raw()) * i128::from(d.andel_t) * other_n,
                total_t,
            );
            kvar -= del;
            resultat.insert(d.plats as u8, Ore(del));
        }
    }
    resultat
}

/// Avslutar räkenskapsåret: bokför årets resultat mot 8999 → 2019 (EF), 2019/2029... (HB) eller 2099 (AB) och stänger året.
pub async fn arsavslut(
    db: &Db,
    ctx: &ForetagCtx,
    ar_id: i64,
) -> Result<Option<VerifikationMedRader>> {
    let foretag = hamta_foretag(db, ctx.id()).await?;
    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_write().await?;

    let ar: Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ? AND foretag_id = ?")
            .bind(ar_id)
            .bind(ctx.id())
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| Fel::saknas("Räkenskapsåret finns inte"))?;
    if ar.stangt {
        return Err(Fel::konflikt("Räkenskapsåret är redan avslutat"));
    }

    let res = tjanst::resultat_tx(&mut tx, ar.id).await?;
    let ver = if !res.is_zero() {
        // res < 0 betyder vinst i bokföringen (kredit > debet på 3000-8998).
        // För att nollställa resultaträkningen: debet 8999 (-res), kredit eget kapital (res).
        let mut rader = vec![NyRad {
            konto: kontoplan::ARETS_RESULTAT,
            ore: -res,
        }];
        match foretag.bolagsform() {
            Bolagsform::Enskild => {
                rader.push(NyRad {
                    konto: kontoplan::ARETS_RESULTAT_BALANS,
                    ore: res,
                });
            }
            Bolagsform::Ab => {
                rader.push(NyRad {
                    konto: kontoplan::ARETS_RESULTAT_AB,
                    ore: res,
                });
            }
            Bolagsform::Hb | Bolagsform::Kb => {
                let delagare: Vec<Delagare> = sqlx::query_as(
                    "SELECT * FROM delagare WHERE foretag_id = ? ORDER BY plats",
                )
                .bind(ctx.id())
                .fetch_all(&mut *tx)
                .await?;
                if delagare.is_empty() {
                    rader.push(NyRad {
                        konto: kontoplan::ARETS_RESULTAT_BALANS,
                        ore: res,
                    });
                } else {
                    for (plats, del) in fordela_hb(&delagare, res) {
                        if !del.is_zero() {
                            let k = kontoplan::delagarkonto(plats, "resultat")
                                .unwrap_or(kontoplan::ARETS_RESULTAT_BALANS);
                            rader.push(NyRad { konto: k, ore: del });
                        }
                    }
                }
            }
        }
        Some(
            tjanst::bokfor_tx(
                &mut tx,
                &konton,
                ctx,
                &NyVerifikation {
                    datum: ar.slut_date()?,
                    text: format!("Årsavslut {}", ar.etikett()),
                    motpart: INTERN.to_string(),
                    hanvisning: format!("Årsavslut {}", ar.etikett()),
                    kalla: "arsavslut".to_string(),
                    rader,
                    rattar_id: None,
                    i_last_period: true,
                },
            )
            .await?,
        )
    } else {
        None
    };

    sqlx::query("UPDATE rakenskapsar SET stangt = 1 WHERE id = ?")
        .bind(ar.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(ver)
}

/// Sparar en ny låst version av systemdokumentationen (5 kap. 11 § BFL) om texten ändrats.
pub async fn spara_dokumentation(
    db: &Db,
    ctx: &ForetagCtx,
    text: &str,
) -> Result<Dokumentation> {
    let sha = FileStore::sha256_hex(text.as_bytes());
    let senaste: Option<Dokumentation> = sqlx::query_as(
        "SELECT * FROM dokumentation WHERE foretag_id = ? ORDER BY version DESC LIMIT 1",
    )
    .bind(ctx.id())
    .fetch_optional(db.pool())
    .await?;

    if let Some(ref s) = senaste {
        if s.sha256 == sha {
            return Ok(s.clone());
        }
    }
    let version = senaste.map_or(1, |s| s.version + 1);
    let res = sqlx::query(
        "INSERT INTO dokumentation (foretag_id, version, text, sha256, skapad_av_id) \
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(ctx.id())
    .bind(version)
    .bind(text)
    .bind(&sha)
    .bind(ctx.actor.user_id)
    .execute(db.pool())
    .await?;
    let dok: Dokumentation = sqlx::query_as("SELECT * FROM dokumentation WHERE id = ?")
        .bind(res.last_insert_rowid())
        .fetch_one(db.pool())
        .await?;
    Ok(dok)
}
