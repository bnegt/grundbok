//! Årsavslut, delägarfördelning (HB) och versionshanterad systemdokumentation (BFL).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqliteConnection};

use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::filstore::FileStore;
use crate::foretag::{hamta_foretag, Delagare, Foretag, Rakenskapsar};
use crate::kontoplan;
use crate::reskontra;
use crate::tjanst::{self, NyRad, NyVerifikation, VerifikationMedRader, INTERN};
use crate::types::{avrunda_kvot, idag, Bolagsform, Fel, Ore, Result};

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

async fn arsavslut_hinder_fran(
    conn: &mut SqliteConnection,
    foretag: &Foretag,
    ar: &Rakenskapsar,
) -> Result<Vec<String>> {
    let mut hinder = Vec::new();
    let ar_slut = ar.slut_date()?;

    // 1. Pågående år får inte stängas före bokslutsdagen
    if ar_slut > idag() {
        hinder.push(format!(
            "Räkenskapsåret {} är inte slut ännu (slutar {}).",
            ar.etikett(),
            ar.slut
        ));
    }

    // 2. Tidigare räkenskapsår måste vara stängda först
    let tidigare: Option<Rakenskapsar> = sqlx::query_as(
        "SELECT * FROM rakenskapsar WHERE foretag_id = ? AND start < ? AND stangt = 0 ORDER BY start LIMIT 1",
    )
    .bind(foretag.id)
    .bind(&ar.start)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(tid) = tidigare {
        hinder.push(format!(
            "Tidigare räkenskapsår {} måste avslutas först.",
            tid.etikett()
        ));
    }

    // 3. Oredovisad moms på momskonton (2610–2649) för momsregistrerade företag
    if foretag.momsregistrerad {
        let oredovisad: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT r.konto_id, SUM(r.ore) as s \
             FROM verifikationrad r \
             JOIN verifikation v ON v.id = r.verifikation_id \
             WHERE v.ar_id = ? AND r.konto_id BETWEEN 2610 AND 2649 \
             GROUP BY r.konto_id HAVING s <> 0",
        )
        .bind(ar.id)
        .fetch_all(&mut *conn)
        .await?;
        if !oredovisad.is_empty() {
            hinder.push(format!(
                "Det finns oredovisad moms på momskonton (2610–2649) för {}. Bokför momsredovisningen först.",
                ar.etikett()
            ));
        }
    }

    // 4. Obokförda bankrader under räkenskapsåret
    let (obokforda_bank,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM banktransaktion t \
         JOIN bankimport i ON i.id = t.imp_id \
         WHERE i.foretag_id = ? AND t.status = 'ny' AND t.datum >= ? AND t.datum <= ?",
    )
    .bind(foretag.id)
    .bind(&ar.start)
    .bind(&ar.slut)
    .fetch_one(&mut *conn)
    .await?;
    if obokforda_bank > 0 {
        hinder.push(format!(
            "Det finns {obokforda_bank} obokförda bankrader under {}.",
            ar.etikett()
        ));
    }

    // 5. Obokförda underlag/kvitton under räkenskapsåret
    let (obokforda_underlag,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM underlag \
         WHERE foretag_id = ? AND status IN ('ny', 'klar') \
           AND (datum IS NULL OR (datum >= ? AND datum <= ?))",
    )
    .bind(foretag.id)
    .bind(&ar.start)
    .bind(&ar.slut)
    .fetch_one(&mut *conn)
    .await?;
    if obokforda_underlag > 0 {
        hinder.push(format!(
            "Det finns {obokforda_underlag} obokförda underlag/kvitton under {}.",
            ar.etikett()
        ));
    }

    // 6. Aktiva inventarier utan bokförd avskrivning för året
    let (aktiva_inv,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM inventarie \
         WHERE foretag_id = ? AND avgang = '' AND anskaffad <= ?",
    )
    .bind(foretag.id)
    .bind(&ar.slut)
    .fetch_one(&mut *conn)
    .await?;
    if aktiva_inv > 0 {
        let (har_avskr,): (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM verifikation WHERE ar_id = ? AND kalla = 'avskrivning'",
        )
        .bind(ar.id)
        .fetch_one(&mut *conn)
        .await?;
        if har_avskr == 0 {
            hinder.push(format!(
                "Det finns aktiva inventarier men ingen avskrivning är bokförd för {}.",
                ar.etikett()
            ));
        }
    }

    // 7. Bankavstämning per bokslutsdagen för använda bankkonton (1920–1949)
    let bankkonton: Vec<(i64,)> = sqlx::query_as(
        "SELECT DISTINCT r.konto_id FROM verifikationrad r \
         JOIN verifikation v ON v.id = r.verifikation_id \
         WHERE v.ar_id = ? AND r.konto_id BETWEEN 1920 AND 1949 \
         ORDER BY r.konto_id",
    )
    .bind(ar.id)
    .fetch_all(&mut *conn)
    .await?;
    for (konto_id,) in bankkonton {
        let avst: Option<(i64, i64, String)> = sqlx::query_as(
            "SELECT bank_ore, bokfort_ore, forklaring FROM avstamning \
             WHERE foretag_id = ? AND ar_id = ? AND konto_id = ? AND datum = ? \
             ORDER BY id DESC LIMIT 1",
        )
        .bind(foretag.id)
        .bind(ar.id)
        .bind(konto_id)
        .bind(&ar.slut)
        .fetch_optional(&mut *conn)
        .await?;
        match avst {
            None => {
                hinder.push(format!(
                    "Bankavstämning per bokslutsdagen ({}) saknas för konto {konto_id}.",
                    ar.slut
                ));
            }
            Some((bank_ore, bokfort_ore, forklaring))
                if bank_ore != bokfort_ore && forklaring.trim().is_empty() =>
            {
                hinder.push(format!(
                    "Bankavstämningen för konto {konto_id} per {} har en oförklarad avvikelse.",
                    ar.slut
                ));
            }
            _ => {}
        }
    }

    Ok(hinder)
}

/// Kontrollerar vad som hindrar årsavslut för ett räkenskapsår (används både av `arsavslut()` och API:t).
pub async fn arsavslut_hinder(db: &Db, foretag_id: i64, ar_id: i64) -> Result<Vec<String>> {
    let foretag = hamta_foretag(db, foretag_id).await?;
    let ar: Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ? AND foretag_id = ?")
            .bind(ar_id)
            .bind(foretag_id)
            .fetch_optional(db.pool())
            .await?
            .ok_or_else(|| Fel::saknas("Räkenskapsåret finns inte"))?;
    let mut conn = db.pool().acquire().await?;
    let mut hinder = arsavslut_hinder_fran(&mut conn, &foretag, &ar).await?;
    drop(conn);

    // 8. Reskontra mot 1510 och 2440 per bokslutsdagen
    for avst in reskontra::avstamning(db, foretag_id, ar.slut_date()?).await? {
        if !avst.skillnad.is_zero() {
            hinder.push(format!(
                "Reskontran för {} (konto {}) stämmer inte med huvudboken per {} (skiljer {} kr).",
                avst.namn,
                avst.konto,
                ar.slut,
                avst.skillnad.abs().kr()
            ));
        }
    }
    Ok(hinder)
}

/// Avslutar räkenskapsåret: bokför årets resultat mot 8999 → 2019 (EF), 2019/2029... (HB) eller 2099 (AB) och stänger året.
pub async fn arsavslut(
    db: &Db,
    ctx: &ForetagCtx,
    ar_id: i64,
) -> Result<Option<VerifikationMedRader>> {
    let foretag = hamta_foretag(db, ctx.id()).await?;
    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let ar_for_reskontra: Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ? AND foretag_id = ?")
            .bind(ar_id)
            .bind(ctx.id())
            .fetch_optional(db.pool())
            .await?
            .ok_or_else(|| Fel::saknas("Räkenskapsåret finns inte"))?;
    if ar_for_reskontra.stangt {
        return Err(Fel::konflikt("Räkenskapsåret är redan avslutat"));
    }
    let reskontra_avst = reskontra::avstamning(db, ctx.id(), ar_for_reskontra.slut_date()?).await?;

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

    let mut hinder = arsavslut_hinder_fran(&mut tx, &foretag, &ar).await?;
    for avst in reskontra_avst {
        if !avst.skillnad.is_zero() {
            hinder.push(format!(
                "Reskontran för {} (konto {}) stämmer inte med huvudboken per {} (skiljer {} kr).",
                avst.namn,
                avst.konto,
                ar.slut,
                avst.skillnad.abs().kr()
            ));
        }
    }
    if !hinder.is_empty() {
        return Err(Fel::regel(format!(
            "Årsavslut kan inte genomföras: {}",
            hinder.join(" ")
        )));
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
