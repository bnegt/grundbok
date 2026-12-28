//! Vilka användare som har tillgång till ett företag, och vad de får göra där.

use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;

use crate::auth::slumpkod;
use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::foretag::infoga_anvandare;
use crate::types::{Fel, Result};

/// Vad en användare får göra i företaget. Varje steg innehåller de tidigare.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Roll {
    /// Läsa allt.
    Las,
    /// Lämna förslag som någon annan godkänner.
    Forslag,
    /// Bokföra, fakturera och ändra.
    Skriv,
    /// Dessutom ändra företaget och vilka som har tillgång.
    Admin,
}

const RATTER: [(&str, Roll); 4] =
    [("las", Roll::Las), ("forslag", Roll::Forslag), ("skriv", Roll::Skriv), ("admin", Roll::Admin)];

impl Roll {
    pub fn ratter(self) -> Vec<&'static str> {
        RATTER.iter().filter(|(_, r)| *r <= self).map(|(n, _)| *n).collect()
    }

    /// Den högsta rollen bland rättigheterna.
    fn ur(admin: bool, ratter: &[String]) -> Option<Self> {
        if admin {
            return Some(Self::Admin);
        }
        RATTER.iter().rev().find(|(n, _)| ratter.iter().any(|r| r == n)).map(|(_, r)| *r)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Medlem {
    pub anvandare_id: i64,
    pub anvandarnamn: String,
    pub namn: String,
    /// Tomt om medlemskapet inte ger några rättigheter.
    pub roll: Option<Roll>,
}

#[derive(sqlx::FromRow)]
struct Rad {
    anvandare_id: i64,
    anvandarnamn: String,
    namn: String,
    admin: bool,
    ratter: String,
}

impl From<Rad> for Medlem {
    fn from(r: Rad) -> Self {
        let ratter: Vec<String> = serde_json::from_str(&r.ratter).unwrap_or_default();
        Self { anvandare_id: r.anvandare_id, anvandarnamn: r.anvandarnamn, namn: r.namn, roll: Roll::ur(r.admin, &ratter) }
    }
}

const VALJ: &str = "SELECT m.anvandare_id, u.anvandarnamn, u.namn, m.admin, m.ratter \
     FROM medlemskap m JOIN anvandare u ON u.id = m.anvandare_id WHERE m.foretag_id = ?";

pub async fn lista(db: &Db, foretag_id: i64) -> Result<Vec<Medlem>> {
    let rader: Vec<Rad> =
        sqlx::query_as(&format!("{VALJ} ORDER BY u.anvandarnamn")).bind(foretag_id).fetch_all(db.pool()).await?;
    Ok(rader.into_iter().map(Medlem::from).collect())
}

async fn hamta(conn: &mut SqliteConnection, foretag_id: i64, anvandare_id: i64) -> Result<Medlem> {
    let rad: Option<Rad> = sqlx::query_as(&format!("{VALJ} AND m.anvandare_id = ?"))
        .bind(foretag_id)
        .bind(anvandare_id)
        .fetch_optional(conn)
        .await?;
    rad.map(Medlem::from).ok_or_else(|| Fel::saknas("Användaren har inte tillgång till företaget"))
}

#[derive(Debug, Clone, Deserialize)]
pub struct NyMedlem {
    pub anvandarnamn: String,
    pub roll: Roll,
    /// Skapa användaren. Annars måste den redan finnas.
    #[serde(default)]
    pub ny: bool,
    #[serde(default)]
    pub namn: String,
}

/// Ger en användare tillgång till företaget. För en ny användare returneras också ett slumpat lösenord, som bara
/// finns här.
pub async fn lagg_till(db: &Db, ctx: &ForetagCtx, ny: &NyMedlem) -> Result<(Medlem, Option<String>)> {
    let namn = ny.anvandarnamn.trim();
    let losenord = ny.ny.then(slumpkod);
    let mut tx = db.begin_handelse(ctx, "lagg_till_anvandare").await?;
    let id = match &losenord {
        Some(l) => infoga_anvandare(&mut tx, namn, &ny.namn, "", l).await?,
        None => sqlx::query_scalar("SELECT id FROM anvandare WHERE anvandarnamn = ? AND aktiv = 1")
            .bind(namn)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| Fel::regel(format!("Det finns ingen användare som heter {namn}")))?,
    };
    let (finns,): (bool,) =
        sqlx::query_as("SELECT EXISTS (SELECT 1 FROM medlemskap WHERE foretag_id = ? AND anvandare_id = ?)")
            .bind(ctx.id())
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    if finns {
        return Err(Fel::konflikt(format!("{namn} har redan tillgång till företaget")));
    }
    sqlx::query("INSERT INTO medlemskap (foretag_id, anvandare_id, admin, ratter) VALUES (?, ?, ?, ?)")
        .bind(ctx.id())
        .bind(id)
        .bind(ny.roll == Roll::Admin)
        .bind(serde_json::to_string(&ny.roll.ratter())?)
        .execute(&mut *tx)
        .await?;
    let medlem = hamta(&mut tx, ctx.id(), id).await?;
    tx.commit().await?;
    Ok((medlem, losenord))
}

/// Ändrar vad användaren får göra. API-nycklar som ger mer än så återkallas.
pub async fn andra(db: &Db, ctx: &ForetagCtx, anvandare_id: i64, roll: Roll) -> Result<Medlem> {
    let mut tx = db.begin_handelse(ctx, "andra_anvandares_tillgang").await?;
    hamta(&mut tx, ctx.id(), anvandare_id).await?;
    sqlx::query("UPDATE medlemskap SET admin = ?, ratter = ? WHERE foretag_id = ? AND anvandare_id = ?")
        .bind(roll == Roll::Admin)
        .bind(serde_json::to_string(&roll.ratter())?)
        .bind(ctx.id())
        .bind(anvandare_id)
        .execute(&mut *tx)
        .await?;
    krav_pa_administrator(&mut tx, ctx.id()).await?;
    aterkalla_nycklar(&mut tx, ctx.id(), anvandare_id, Some(roll)).await?;
    let medlem = hamta(&mut tx, ctx.id(), anvandare_id).await?;
    tx.commit().await?;
    Ok(medlem)
}

/// Tar bort användarens tillgång till företaget och återkallar dess API-nycklar här. Användaren finns kvar, eftersom
/// verifikationer och loggen hänvisar till den.
pub async fn ta_bort(db: &Db, ctx: &ForetagCtx, anvandare_id: i64) -> Result<()> {
    let mut tx = db.begin_handelse(ctx, "ta_bort_anvandares_tillgang").await?;
    hamta(&mut tx, ctx.id(), anvandare_id).await?;
    sqlx::query("DELETE FROM medlemskap WHERE foretag_id = ? AND anvandare_id = ?")
        .bind(ctx.id())
        .bind(anvandare_id)
        .execute(&mut *tx)
        .await?;
    krav_pa_administrator(&mut tx, ctx.id()).await?;
    aterkalla_nycklar(&mut tx, ctx.id(), anvandare_id, None).await?;
    tx.commit().await
}

async fn krav_pa_administrator(conn: &mut SqliteConnection, foretag_id: i64) -> Result<()> {
    let (finns,): (bool,) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM medlemskap m JOIN anvandare u ON u.id = m.anvandare_id \
         WHERE m.foretag_id = ? AND m.admin = 1 AND u.aktiv = 1)",
    )
    .bind(foretag_id)
    .fetch_one(conn)
    .await?;
    if finns { Ok(()) } else { Err(Fel::regel("Företaget måste ha minst en administratör. Gör någon annan till det först.")) }
}

/// Återkallar användarens nycklar som ger mer än rollen, eller alla utan roll.
async fn aterkalla_nycklar(conn: &mut SqliteConnection, foretag_id: i64, anvandare_id: i64, roll: Option<Roll>) -> Result<()> {
    let nycklar: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, ratter FROM api_nyckel WHERE foretag_id = ? AND anvandare_id = ? AND aktiv = 1")
            .bind(foretag_id)
            .bind(anvandare_id)
            .fetch_all(&mut *conn)
            .await?;
    for (id, ratter) in nycklar {
        let ratter: Vec<String> = serde_json::from_str(&ratter).unwrap_or_default();
        if roll.is_none() || Roll::ur(false, &ratter) > roll {
            sqlx::query("UPDATE api_nyckel SET aktiv = 0 WHERE id = ?").bind(id).execute(&mut *conn).await?;
        }
    }
    Ok(())
}
