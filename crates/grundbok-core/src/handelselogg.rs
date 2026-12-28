//! Läser händelseloggen, sparar försök som inte gick igenom och rensar gamla värden.

use chrono::{Days, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{FromRow, QueryBuilder, Sqlite};

use crate::angra;
use crate::ctx::{Actor, ForetagCtx};
use crate::db::{Andring, Db};
use crate::types::{Fel, Result};

/// Så många försök som inte gick igenom sparas per företag, och för okända tillsammans.
const TAK_PER_MINUT: i64 = 20;
const TAK_PER_DYGN: i64 = 500;

/// Fler ändringar än så visas inte på en händelse. En SIE-import kan ha tusentals.
const MAX_ANDRINGAR: i64 = 1000;

/// En rad i händelseloggen.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Handelse {
    pub id: i64,
    pub foretag_id: Option<i64>,
    /// Tid i UTC.
    pub tid: String,
    pub anvandare_id: Option<i64>,
    pub anvandarnamn: Option<String>,
    pub via: String,
    /// Tomt för händelser från tiden före händelseloggen, som bara har `text`.
    pub kommando: String,
    /// `ok`, `nekad` eller `fel`.
    pub status: String,
    pub orsak: String,
    /// Adressen anropet kom från. Bara för nekade anrop.
    pub kalla: String,
    pub text: String,
    /// Händelsen som den här ångrar.
    pub angrar_id: Option<i64>,
    /// Händelsen som ångrade den här.
    pub angrad_av_id: Option<i64>,
    /// Händelsen som den här är en följd av, till exempel i en modul.
    pub orsakad_av_id: Option<i64>,
}

const SELECT: &str = "SELECT h.*, u.anvandarnamn, a.id AS angrad_av_id FROM handelse h \
     LEFT JOIN anvandare u ON u.id = h.anvandare_id LEFT JOIN handelse a ON a.angrar_id = h.id WHERE ";

/// Urval ur händelseloggen. Tomma fält begränsar inte.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct HandelseFilter {
    /// Första och sista dagen (UTC).
    pub fran: Option<NaiveDate>,
    pub till: Option<NaiveDate>,
    pub anvandare_id: Option<i64>,
    pub kommando: Option<String>,
    pub status: Option<String>,
    /// Slaget av post, till exempel `Kund`. Med `objekt` blir det en viss posts historik.
    pub slag: Option<String>,
    pub objekt: Option<i64>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// En händelse med det den ändrade, och om den kan ångras.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandelseDetalj {
    #[serde(flatten)]
    pub handelse: Handelse,
    pub antal_andringar: i64,
    /// Högst 1000.
    pub andringar: Vec<Andring>,
    pub angra: Value,
}

/// Företagets händelser med den senaste först. Utan företag visas det som inte hör till något.
pub async fn lista(db: &Db, foretag_id: Option<i64>, f: &HandelseFilter) -> Result<Vec<Handelse>> {
    if f.objekt.is_some() && f.slag.is_none() {
        return Err(Fel::regel("Ange slag tillsammans med objekt"));
    }
    let mut qb: QueryBuilder<Sqlite> = QueryBuilder::new(SELECT);
    qb.push("h.foretag_id IS ").push_bind(foretag_id);
    if let Some(d) = f.fran {
        qb.push(" AND h.tid >= ").push_bind(d.to_string());
    }
    if let Some(d) = f.till.and_then(|d| d.checked_add_days(Days::new(1))) {
        qb.push(" AND h.tid < ").push_bind(d.to_string());
    }
    if let Some(id) = f.anvandare_id {
        qb.push(" AND h.anvandare_id = ").push_bind(id);
    }
    if let Some(k) = &f.kommando {
        qb.push(" AND h.kommando = ").push_bind(k);
    }
    if let Some(s) = &f.status {
        qb.push(" AND h.status = ").push_bind(s);
    }
    if let Some(slag) = &f.slag {
        qb.push(" AND h.id IN (SELECT handelse_id FROM andring WHERE slag = ").push_bind(slag);
        if let Some(id) = f.objekt {
            qb.push(" AND objekt = ").push_bind(id);
        }
        qb.push(")");
    }
    qb.push(" ORDER BY h.id DESC LIMIT ").push_bind(f.limit.unwrap_or(100).clamp(0, 1000));
    qb.push(" OFFSET ").push_bind(f.offset.unwrap_or(0).max(0));
    Ok(qb.build_query_as().fetch_all(db.pool()).await?)
}

/// En händelse med sina ändringar, och svaret på om den kan ångras.
pub async fn hamta(db: &Db, ctx: &ForetagCtx, id: i64) -> Result<HandelseDetalj> {
    let handelse: Handelse = sqlx::query_as(&format!("{SELECT} h.id = ? AND h.foretag_id = ?"))
        .bind(id)
        .bind(ctx.id())
        .fetch_optional(db.pool())
        .await?
        .ok_or_else(|| Fel::saknas(format!("Händelse {id} finns inte")))?;
    let (antal_andringar,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM andring WHERE handelse_id = ?").bind(id).fetch_one(db.pool()).await?;
    let andringar = sqlx::query_as("SELECT * FROM andring WHERE handelse_id = ? ORDER BY id LIMIT ?")
        .bind(id)
        .bind(MAX_ANDRINGAR)
        .fetch_all(db.pool())
        .await?;
    let angra = angra::angra(db, ctx, id, true).await?;
    Ok(HandelseDetalj { handelse, antal_andringar, andringar, angra })
}

/// Händelsen och det den ledde till, till exempel i en modul.
pub async fn med_foljder(db: &Db, foretag_id: i64, id: i64) -> Result<Vec<Handelse>> {
    let sql = format!("{SELECT} h.foretag_id = ?1 AND h.status = 'ok' AND (h.id = ?2 OR h.orsakad_av_id = ?2) ORDER BY h.id");
    Ok(sqlx::query_as(&sql).bind(foretag_id).bind(id).fetch_all(db.pool()).await?)
}

/// Lyckade händelser efter `id`, äldst först. `None` om `id` inte finns ännu eller om de är fler än `max`.
pub async fn efter(db: &Db, foretag_id: i64, id: i64, max: usize) -> Result<Option<Vec<Handelse>>> {
    let (sista,): (i64,) =
        sqlx::query_as("SELECT COALESCE(MAX(id), 0) FROM handelse").fetch_one(db.pool()).await?;
    if id > sista {
        return Ok(None);
    }
    let sql = format!("{SELECT} h.foretag_id = ? AND h.id > ? AND h.status = 'ok' ORDER BY h.id LIMIT ?");
    let rader: Vec<Handelse> =
        sqlx::query_as(&sql).bind(foretag_id).bind(id).bind(max as i64 + 1).fetch_all(db.pool()).await?;
    Ok((rader.len() <= max).then_some(rader))
}

/// Ett försök som inte gick igenom.
#[derive(Debug, Default)]
pub struct Forsok<'a> {
    pub foretag_id: Option<i64>,
    pub actor: Option<&'a Actor>,
    pub kommando: &'a str,
    pub kalla: &'a str,
    pub orsakad_av: Option<i64>,
}

/// Sparar ett kommando som misslyckades. Går inte det heller är det ursprungliga felet viktigare.
pub async fn misslyckades(db: &Db, forsok: Forsok<'_>, fel: &Fel) {
    let status = match fel {
        Fel::Databas(_) | Fel::Io(_) | Fel::Json(_) => "fel",
        _ => "nekad",
    };
    spara_forsok(db, forsok, status, &fel.to_string()).await;
}

/// Sparar ett anrop som nekades innan det nådde något kommando.
pub async fn nekades(db: &Db, forsok: Forsok<'_>, orsak: &str) {
    spara_forsok(db, forsok, "nekad", orsak).await;
}

async fn spara_forsok(db: &Db, forsok: Forsok<'_>, status: &str, orsak: &str) {
    if let Err(e) = prova_spara(db, &forsok, status, orsak).await {
        tracing::warn!("Kunde inte logga ett försök som inte gick igenom ({}): {e}", forsok.kommando);
    }
}

async fn prova_spara(db: &Db, f: &Forsok<'_>, status: &str, orsak: &str) -> Result<()> {
    // Räknas utan skrivlås, så att en flod av nekade anrop inte stoppar bokföringen
    let (minut, dygn): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*) FILTER (WHERE tid >= strftime('%Y-%m-%dT%H:%M', 'now')), COUNT(*) FROM handelse \
         WHERE foretag_id IS ? AND status <> 'ok' AND tid >= strftime('%Y-%m-%d', 'now')",
    )
    .bind(f.foretag_id)
    .fetch_one(db.pool())
    .await?;
    if minut > TAK_PER_MINUT || dygn > TAK_PER_DYGN {
        return Ok(());
    }
    let kort = |s: &str| s.chars().take(500).collect::<String>();
    let (status, orsak) = if dygn == TAK_PER_DYGN {
        ("nekad", format!("Taket på {TAK_PER_DYGN} per dygn är nått. Resten av dygnets nekade försök sparas inte."))
    } else if minut == TAK_PER_MINUT {
        ("nekad", format!("Taket på {TAK_PER_MINUT} per minut är nått. Resten av minutens nekade försök sparas inte."))
    } else {
        (status, kort(orsak))
    };
    let mut tx = db.begin_write().await?;
    sqlx::query(
        "INSERT INTO handelse (foretag_id, anvandare_id, via, kommando, status, orsak, kalla, orsakad_av_id) \
         VALUES (?, NULLIF(?, 0), ?, ?, ?, ?, ?, ?)",
    )
    .bind(f.foretag_id)
    .bind(f.actor.map(|a| a.user_id))
    .bind(f.actor.map_or("", |a| &a.via))
    .bind(kort(f.kommando))
    .bind(status)
    .bind(orsak)
    .bind(f.kalla)
    .bind(f.orsakad_av)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Tömmer gamla värden utanför bokföringen och tar bort gamla anrop från okända.
///
/// Bokföringens historik rörs aldrig, och databasen nekar allt annat än just det här. Ger antalet rader.
pub async fn rensa(db: &Db) -> Result<u64> {
    let foretag: Vec<(Option<i64>, i64)> = sqlx::query_as(
        "SELECT id, logg_manader FROM foretag WHERE logg_manader > 0 UNION ALL SELECT NULL, 12",
    )
    .fetch_all(db.pool())
    .await?;
    let mut totalt = 0;
    for (foretag_id, manader) in foretag {
        let grans = format!("-{manader} months");
        let mut tx = db.begin_write().await?;
        let mut antal = sqlx::query(
            "UPDATE andring SET falt = '{}', namn = '' WHERE foretag_id IS ? AND klass = 'fritt' \
             AND (falt <> '{}' OR namn <> '') AND tid < strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?)",
        )
        .bind(foretag_id)
        .bind(&grans)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if foretag_id.is_none() {
            antal += sqlx::query(
                "DELETE FROM handelse WHERE status <> 'ok' AND foretag_id IS NULL AND anvandare_id IS NULL \
                 AND tid < strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?)",
            )
            .bind(&grans)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        }
        if antal > 0 {
            sqlx::query("INSERT INTO handelse (foretag_id, via, kommando, text) VALUES (?, 'system', 'rensa_logg', ?)")
                .bind(foretag_id)
                .bind(format!("{antal} rader äldre än {manader} månader rensades"))
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        totalt += antal;
    }
    Ok(totalt)
}
