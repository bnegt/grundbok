//! Utgående signerade webhooks (HMAC-SHA256) för domänhändelser som `faktura.utfardad` och `ny_faktura`.
//!
//! Gör det möjligt för externa system (t.ex. lageruttag eller push-notiser) att reagera på bokföringshändelser
//! utan att Grundbok har något beroende till dem.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::FromRow;

use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::types::{Fel, Result};

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Webhook {
    pub id: i64,
    pub foretag_id: i64,
    pub url: String,
    pub handelser: String,
    #[serde(skip_serializing)]
    pub hemlighet: String,
    pub aktiv: bool,
    pub skapad: String,
}

/// Beräknar standard RFC 2104 HMAC-SHA256 som hexsträng utan extra beroenden.
pub fn hmac_sha256_hex(secret: &[u8], payload: &[u8]) -> String {
    const BLOCK: usize = 64;
    let mut key = [0u8; BLOCK];
    if secret.len() > BLOCK {
        let mut h = Sha256::new();
        h.update(secret);
        key[..32].copy_from_slice(&h.finalize());
    } else {
        key[..secret.len()].copy_from_slice(secret);
    }

    let mut ipad = [0x36u8; BLOCK];
    let mut opad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        ipad[i] ^= key[i];
        opad[i] ^= key[i];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(payload);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    hex::encode(outer.finalize())
}

/// Bara protokoll och server. Sökväg, fråga och inloggning i adressen kan vara hemliga och ska inte loggas.
pub(crate) fn server_i_adress(url: &str) -> String {
    reqwest::Url::parse(url.trim())
        .ok()
        .and_then(|u| {
            let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
            Some(format!("{}://{}{port}", u.scheme(), u.host_str()?))
        })
        .unwrap_or_default()
}

/// Registrerar en ny webhook för ett företag.
pub async fn skapa(
    db: &Db,
    ctx: &ForetagCtx,
    url: &str,
    handelser: &[String],
    hemlighet: &str,
) -> Result<Webhook> {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(Fel::regel("Webhook-URL måste börja med http:// eller https://"));
    }
    let mut tx = db.begin_handelse(ctx, "registrera_webhook").await?;
    let res = sqlx::query(
        "INSERT INTO webhook (foretag_id, url, handelser, hemlighet, aktiv) VALUES (?, ?, ?, ?, 1)",
    )
    .bind(ctx.id())
    .bind(url.trim())
    .bind(serde_json::to_string(handelser)?)
    .bind(hemlighet)
    .execute(&mut *tx)
    .await?;
    let wh: Webhook = sqlx::query_as("SELECT * FROM webhook WHERE id = ?")
        .bind(res.last_insert_rowid())
        .fetch_one(&mut *tx)
        .await?;
    let falt = serde_json::json!({ "handelser": handelser });
    Db::logga_andring(&mut tx, ctx, "Webhook", wh.id, "ny", &server_i_adress(url), &falt).await?;
    tx.commit().await?;
    Ok(wh)
}

/// Skickar en domänhändelse till alla aktiva webhooks som prenumererar på `handelse`.
/// Fel i mottagaren loggas men stoppar aldrig bokföringen.
pub async fn skicka(db: &Db, foretag_id: i64, handelse: &str, payload: &serde_json::Value) {
    let Ok(lista) = sqlx::query_as::<_, Webhook>(
        "SELECT * FROM webhook WHERE foretag_id = ? AND aktiv = 1",
    )
    .bind(foretag_id)
    .fetch_all(db.pool())
    .await
    else {
        return;
    };

    let body = serde_json::json!({
        "handelse": handelse,
        "foretag_id": foretag_id,
        "data": payload,
    })
    .to_string();
    let client = reqwest::Client::new();

    for wh in lista {
        let pren: Vec<String> = serde_json::from_str(&wh.handelser).unwrap_or_default();
        if !pren.is_empty() && !pren.iter().any(|p| p == handelse || p == "*") {
            continue;
        }
        let sig = hmac_sha256_hex(wh.hemlighet.as_bytes(), body.as_bytes());
        let res = client
            .post(&wh.url)
            .header("Content-Type", "application/json")
            .header("X-Grundbok-Event", handelse)
            .header("X-Grundbok-Signature", format!("sha256={sig}"))
            .body(body.clone())
            .send()
            .await;
        if let Err(e) = res {
            // Adressen kan innehålla en nyckel, så bara id:t loggas
            tracing::warn!("Webhook {} misslyckades för {}: {}", wh.id, handelse, e.without_url());
        }
    }
}
