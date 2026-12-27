//! Offerter och följesedlar (`dokument` + `dokumentrad`). Bokförs aldrig, låses när de får nummer.

use chrono::{Duration, NaiveDate};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::faktura::{self, Faktura, Kund, NyFakturaRad};
use crate::types::{Fel, Result};

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Dokument {
    pub id: i64,
    pub foretag_id: i64,
    pub slag: String,
    pub nummer: Option<i64>,
    pub kund_id: i64,
    pub datum: Option<String>,
    pub giltig_till: Option<String>,
    pub svar: String,
    pub er_referens: String,
    pub markning: String,
    pub leveransadress: String,
    pub fraktsatt: String,
    pub kolli: String,
    pub vikt: String,
    pub meddelande: String,
    pub fran_id: Option<i64>,
    pub faktura_id: Option<i64>,
    pub kopia: Option<String>,
    pub pdf: String,
    pub skapad: String,
    pub skapad_av_id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct DokumentRad {
    pub id: i64,
    pub dokument_id: i64,
    pub extern_artikel_ref: String,
    pub article_number: String,
    pub stock_location: String,
    pub beskrivning: String,
    pub antal_tusendelar: i64,
    pub enhet: String,
    pub apris_ore: i64,
    pub momssats: i64,
}

/// Skapar och numrerar en offert eller följesedel i ett steg.
pub async fn skapa_och_numrera(
    db: &Db,
    ctx: &ForetagCtx,
    slag: &str,
    kund_id: i64,
    datum: NaiveDate,
    giltig_dagar: i64,
    rader: &[NyFakturaRad],
) -> Result<Dokument> {
    if !matches!(slag, "offert" | "foljesedel") {
        return Err(Fel::regel("Välj slag: offert eller foljesedel"));
    }
    if rader.is_empty() {
        return Err(Fel::regel("Lägg till minst en rad"));
    }
    let mut tx = db.begin_handelse(ctx, "skapa_dokument").await?;
    let kund: Kund = sqlx::query_as("SELECT * FROM kund WHERE id = ? AND foretag_id = ?")
        .bind(kund_id)
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Kunden finns inte"))?;

    let foretag: crate::foretag::Foretag = sqlx::query_as("SELECT * FROM foretag WHERE id = ?")
        .bind(ctx.id())
        .fetch_one(&mut *tx)
        .await?;

    // Säkerställ att mall finns för nummerserie
    sqlx::query("INSERT OR IGNORE INTO mall (foretag_id) VALUES (?)")
        .bind(ctx.id())
        .execute(&mut *tx)
        .await?;

    let col = if slag == "offert" { "nasta_offert" } else { "nasta_foljesedel" };
    let (nummer,): (i64,) = sqlx::query_as(&format!("SELECT {col} FROM mall WHERE foretag_id = ?"))
        .bind(ctx.id())
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query(&format!("UPDATE mall SET {col} = {col} + 1 WHERE foretag_id = ?"))
        .bind(ctx.id())
        .execute(&mut *tx)
        .await?;

    let giltig = if slag == "offert" {
        Some((datum + Duration::days(giltig_dagar)).format("%Y-%m-%d").to_string())
    } else {
        None
    };

    let res = sqlx::query(
        "INSERT INTO dokument (foretag_id, slag, nummer, kund_id, datum, giltig_till, kopia, skapad_av_id) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(ctx.id())
    .bind(slag)
    .bind(nummer)
    .bind(kund_id)
    .bind(datum.format("%Y-%m-%d").to_string())
    .bind(giltig)
    .bind(crate::faktura::parternas_uppgifter(&foretag, &kund)?.to_string())
    .bind(ctx.actor.user_id)
    .execute(&mut *tx)
    .await?;
    let did = res.last_insert_rowid();

    for r in rader {
        sqlx::query(
            "INSERT INTO dokumentrad (dokument_id, extern_artikel_ref, beskrivning, antal_tusendelar, enhet, apris_ore, momssats) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(did)
        .bind(&r.extern_artikel_ref)
        .bind(r.beskrivning.trim())
        .bind(r.antal_tusendelar)
        .bind(r.enhet.trim())
        .bind(r.apris_ore)
        .bind(i64::from(r.momssats))
        .execute(&mut *tx)
        .await?;
    }

    let dok: Dokument = sqlx::query_as("SELECT * FROM dokument WHERE id = ?")
        .bind(did)
        .fetch_one(&mut *tx)
        .await?;
    let etikett = if slag == "offert" { "Offert" } else { "Följesedel" };
    let falt = serde_json::json!({ "kund_id": kund_id, "datum": dok.datum, "rader": rader });
    Db::logga_andring(&mut tx, ctx, "Dokument", dok.id, "ny", &format!("{etikett} {nummer}"), &falt).await?;
    tx.commit().await?;
    Ok(dok)
}

/// Konverterar en offert/följesedel till ett fakturautkast och länkar dem.
pub async fn till_faktura(db: &Db, ctx: &ForetagCtx, dokument_id: i64, betalningsvillkor: i64) -> Result<Faktura> {
    let mut tx = db.begin_handelse(ctx, "gor_faktura_av_dokument").await?;
    let dok: Dokument = sqlx::query_as("SELECT * FROM dokument WHERE id = ? AND foretag_id = ?")
        .bind(dokument_id)
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Dokumentet finns inte"))?;
    let rader: Vec<DokumentRad> =
        sqlx::query_as("SELECT * FROM dokumentrad WHERE dokument_id = ? ORDER BY id")
            .bind(dok.id)
            .fetch_all(&mut *tx)
            .await?;

    let ny_rader: Vec<NyFakturaRad> = rader
        .into_iter()
        .map(|r| NyFakturaRad {
            beskrivning: r.beskrivning,
            antal_tusendelar: r.antal_tusendelar,
            enhet: r.enhet,
            apris_ore: r.apris_ore,
            momssats: r.momssats as u8,
            extern_artikel_ref: r.extern_artikel_ref,
        })
        .collect();

    let faktura = faktura::skapa_utkast_tx(&mut tx, ctx, dok.kund_id, betalningsvillkor, &ny_rader).await?;
    sqlx::query("UPDATE dokument SET faktura_id = ? WHERE id = ?")
        .bind(faktura.id)
        .bind(dok.id)
        .execute(&mut *tx)
        .await?;
    let etikett = if dok.slag == "offert" { "Offert" } else { "Följesedel" };
    let falt = serde_json::json!({ "faktura_id": [dok.faktura_id, faktura.id] });
    Db::logga_andring(&mut tx, ctx, "Dokument", dok.id, "andrad", &format!("{etikett} {}", dok.nummer.unwrap_or(0)), &falt).await?;
    tx.commit().await?;
    Ok(faktura)
}
