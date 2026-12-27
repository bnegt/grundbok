//! Förslag från Claude eller externa system (Princip #6: Claude föreslår, en person godkänner).

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::tjanst::{self, NyVerifikation, VerifikationMedRader};
use crate::types::{Fel, Result};

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Forslag {
    pub id: i64,
    pub foretag_id: i64,
    pub slag: String,
    pub objekt: Option<i64>,
    pub data: String,
    pub motivering: String,
    pub varning: String,
    pub resultat: String,
    pub fore: Option<String>,
    pub status: String,
    pub skapad: String,
    pub skapad_av_id: i64,
    pub via: String,
    pub nyckel: Option<i64>,
    pub avgjord: Option<String>,
    pub avgjord_av_id: Option<i64>,
    pub svar: String,
    pub verifikation_id: Option<i64>,
}

/// Lämnar ett förslag på en ny verifikation. Provkörs direkt innan det sparas.
pub async fn foresla_ny_verifikation(
    db: &Db,
    ctx: &ForetagCtx,
    indata: &NyVerifikation,
    motivering: &str,
) -> Result<Forslag> {
    if motivering.trim().is_empty() {
        return Err(Fel::regel("Ange en motivering för förslaget"));
    }
    let prov = tjanst::provkor(db, ctx, indata).await?;
    let data_json = serde_json::to_string(indata)?;
    let res_json = serde_json::to_string(&prov)?;

    let mut tx = db.begin_handelse(ctx, "foresla_verifikation").await?;
    let r = sqlx::query(
        "INSERT INTO forslag (foretag_id, slag, data, motivering, resultat, status, skapad_av_id, via) \
         VALUES (?, 'ny', ?, ?, ?, 'vantar', ?, ?)",
    )
    .bind(ctx.id())
    .bind(&data_json)
    .bind(motivering.trim())
    .bind(&res_json)
    .bind(ctx.actor.user_id)
    .bind(&ctx.actor.via)
    .execute(&mut *tx)
    .await?;
    let f: Forslag = sqlx::query_as("SELECT * FROM forslag WHERE id = ?")
        .bind(r.last_insert_rowid())
        .fetch_one(&mut *tx)
        .await?;
    let falt = serde_json::json!({ "motivering": f.motivering, "datum": indata.datum, "rader": indata.rader });
    Db::logga_andring(&mut tx, ctx, "Forslag", f.id, "ny", &indata.text, &falt).await?;
    tx.commit().await?;
    Ok(f)
}

/// Godkänner ett väntande förslag och bokför verifikationen.
pub async fn godkann(
    db: &Db,
    ctx: &ForetagCtx,
    forslag_id: i64,
    svar: &str,
) -> Result<VerifikationMedRader> {
    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "godkann_forslag").await?;

    let f: Forslag = sqlx::query_as("SELECT * FROM forslag WHERE id = ? AND foretag_id = ?")
        .bind(forslag_id)
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Förslaget finns inte"))?;
    if f.status != "vantar" {
        return Err(Fel::konflikt("Förslaget är redan avgjort"));
    }
    if f.slag != "ny" {
        return Err(Fel::regel(format!("Förslagstyp '{}' hanteras separat", f.slag)));
    }
    let indata: NyVerifikation = serde_json::from_str(&f.data)?;
    let ver = tjanst::bokfor_tx(&mut tx, &konton, ctx, &indata).await?;

    sqlx::query(
        "UPDATE forslag SET status = 'godkant', avgjord = ?, avgjord_av_id = ?, svar = ?, verifikation_id = ? \
         WHERE id = ?",
    )
    .bind(Utc::now().to_rfc3339())
    .bind(ctx.actor.user_id)
    .bind(svar.trim())
    .bind(ver.verifikation.id)
    .bind(f.id)
    .execute(&mut *tx)
    .await?;

    let falt = serde_json::json!({ "status": ["vantar", "godkant"], "svar": svar.trim(), "verifikation": ver.nr });
    Db::logga_andring(&mut tx, ctx, "Forslag", f.id, "andrad", &indata.text, &falt).await?;
    tx.commit().await?;
    Ok(ver)
}

/// Avslår ett väntande förslag.
pub async fn avsla(db: &Db, ctx: &ForetagCtx, forslag_id: i64, svar: &str) -> Result<()> {
    let mut tx = db.begin_handelse(ctx, "avsla_forslag").await?;
    let res = sqlx::query(
        "UPDATE forslag SET status = 'avslaget', avgjord = ?, avgjord_av_id = ?, svar = ? \
         WHERE id = ? AND foretag_id = ? AND status = 'vantar'",
    )
    .bind(Utc::now().to_rfc3339())
    .bind(ctx.actor.user_id)
    .bind(svar.trim())
    .bind(forslag_id)
    .bind(ctx.id())
    .execute(&mut *tx)
    .await?;
    if res.rows_affected() == 0 {
        return Err(Fel::saknas("Väntande förslag hittades inte"));
    }
    let falt = serde_json::json!({ "status": ["vantar", "avslaget"], "svar": svar.trim() });
    Db::logga_andring(&mut tx, ctx, "Forslag", forslag_id, "andrad", "Förslag avslaget", &falt).await?;
    tx.commit().await?;
    Ok(())
}
