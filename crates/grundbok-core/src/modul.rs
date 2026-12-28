//! Modulramverk för Grundbok: stödjer både inbyggda Rust-moduler (via `Modul`-trait)
//! och externa moduler (via HTTP + HMAC-signerade webhooks).
//!
//! Säkerhetsprincip: En modul äger bara sina egna tabeller (`mod_<namn>_*`) och måste alltid
//! gå genom `tjanst::bokfor()` för allt som rör bokföringen.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::loggning::{self, LoggTabell};
use crate::types::{Fel, Result};
use crate::webhooks;

/// Domänhändelser som Grundbok publicerar till både inbyggda och externa moduler.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "handelse", content = "data")]
pub enum DomanHandelse {
    #[serde(rename = "faktura.utfardad")]
    FakturaUtfardad {
        faktura_id: i64,
        nummer: i64,
        kredit: bool,
        rader: Vec<HandelseArtikelRad>,
    },
    #[serde(rename = "dokument.utfardat")]
    DokumentUtfardat {
        dokument_id: i64,
        slag: String,
        nummer: i64,
        rader: Vec<HandelseArtikelRad>,
    },
    #[serde(rename = "verifikation.skapad")]
    VerifikationSkapad {
        verifikation_id: i64,
        nr: String,
    },
    #[serde(rename = "ny_faktura")]
    NyFaktura {
        underlag_id: i64,
        filnamn: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandelseArtikelRad {
    pub extern_artikel_ref: String,
    pub stock_location: String,
    pub antal_tusendelar: i64,
}

impl DomanHandelse {
    pub fn namn(&self) -> &'static str {
        match self {
            Self::FakturaUtfardad { .. } => "faktura.utfardad",
            Self::DokumentUtfardat { .. } => "dokument.utfardat",
            Self::VerifikationSkapad { .. } => "verifikation.skapad",
            Self::NyFaktura { .. } => "ny_faktura",
        }
    }
}

/// Publik metadata om en aktiv modul (visas via `GET /api/v1/companies/{id}/modules` för UI-upptäckt).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModulInfo {
    pub namn: String,
    pub version: String,
    pub beskrivning: String,
    pub slag: String, // "inbyggd" eller "extern"
    pub bas_url: String,
}

/// Registrerad extern modul eller aktiverat plugin i databasen.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ExternModul {
    pub id: i64,
    pub foretag_id: i64,
    pub namn: String,
    pub version: String,
    pub beskrivning: String,
    pub bas_url: String,
    pub aktiv: bool,
    pub skapad: String,
    pub ratter: String,
    pub aktiverad_av_id: Option<i64>,
}

impl ExternModul {
    /// De godkända rättigheterna för företaget (`"las"`, `"forslag"`, `"skriv"`). Aldrig `"admin"`.
    pub fn godkanda_ratter(&self) -> Vec<String> {
        serde_json::from_str::<Vec<String>>(&self.ratter)
            .unwrap_or_default()
            .into_iter()
            .filter(|r| matches!(r.as_str(), "las" | "forslag" | "skriv"))
            .collect()
    }
}

/// Returnerar `true` om pluginets manifest begär fler rättigheter än företaget har godkänt.
pub fn kraver_nytt_godkannande(godkanda: &[String], manifest_ratter: &[String]) -> bool {
    manifest_ratter
        .iter()
        .any(|r| !godkanda.iter().any(|g| g == r))
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Trait för inbyggda Rust-moduler (t.ex. `grundbok-mod-lager`).
pub trait Modul: Send + Sync {
    fn namn(&self) -> &'static str;
    fn version(&self) -> &'static str;
    fn beskrivning(&self) -> &'static str;

    /// SQL-migreringar som skapar modulens egna tabeller (`mod_<namn>_*`).
    fn migreringar(&self) -> &'static [&'static str] {
        &[]
    }

    /// Hur modulens tabeller loggas. Alla tabeller som heter `mod_<namn>_*` måste finnas med.
    fn loggade_tabeller(&self) -> &'static [LoggTabell] {
        &[]
    }

    /// Reagerar på en domänhändelse från Grundbok.
    fn pa_handelse<'a>(
        &'a self,
        db: &'a Db,
        ctx: &'a ForetagCtx,
        handelse: &'a DomanHandelse,
    ) -> BoxFuture<'a, Result<()>>;
}

/// Register över inbyggda moduler som laddats in i servern.
#[derive(Default, Clone)]
pub struct ModulRegistry {
    moduler: Vec<Arc<dyn Modul>>,
}

impl ModulRegistry {
    pub fn new() -> Self {
        Self { moduler: Vec::new() }
    }

    pub fn registrera(&mut self, modul: Arc<dyn Modul>) {
        self.moduler.push(modul);
    }

    /// Kör samtliga inbyggda modulers SQL-migreringar (idempotent `CREATE TABLE IF NOT EXISTS`)
    /// och ser till att ändringar i modulernas tabeller loggas.
    pub async fn init_alla(&self, db: &Db) -> Result<()> {
        for m in &self.moduler {
            let mut tx = db.begin_write().await?;
            for sql in m.migreringar() {
                sqlx::raw_sql(sql).execute(&mut *tx).await?;
            }
            let prefix = format!("mod_{}_", m.namn());
            let tabeller: Vec<(String,)> =
                sqlx::query_as("SELECT name FROM sqlite_master WHERE type = 'table' AND substr(name, 1, length(?1)) = ?1")
                    .bind(&prefix)
                    .fetch_all(&mut *tx)
                    .await?;
            for (tabell,) in tabeller {
                if !m.loggade_tabeller().iter().any(|t| t.tabell == tabell) {
                    return Err(Fel::regel(format!("Modulen '{}' loggar inte tabellen {tabell}", m.namn())));
                }
            }
            loggning::installera(&mut tx, m.loggade_tabeller()).await?;
            tx.commit().await?;
        }
        Ok(())
    }

    /// Skickar en domänhändelse till alla inbyggda moduler + externa webhooks.
    pub async fn publicera(&self, db: &Db, ctx: &ForetagCtx, handelse: &DomanHandelse) {
        for m in &self.moduler {
            if let Err(e) = m.pa_handelse(db, &ctx.for_foljd(format!("modul_{}", m.namn())), handelse).await {
                tracing::error!("Modulen '{}' misslyckades på {}: {}", m.namn(), handelse.namn(), e);
            }
        }
        if let Ok(val) = serde_json::to_value(handelse) {
            webhooks::skicka(db, ctx.id(), handelse.namn(), &val).await;
        }
    }

    /// Returnerar kombinerad lista över inbyggda och registrerade externa moduler för ett företag.
    pub async fn lista_for_foretag(&self, db: &Db, foretag_id: i64) -> Result<Vec<ModulInfo>> {
        let mut ut: Vec<ModulInfo> = self
            .moduler
            .iter()
            .map(|m| ModulInfo {
                namn: m.namn().to_string(),
                version: m.version().to_string(),
                beskrivning: m.beskrivning().to_string(),
                slag: "inbyggd".to_string(),
                bas_url: format!("/api/v1/companies/{foretag_id}/modules/{}", m.namn()),
            })
            .collect();

        let externa: Vec<ExternModul> = sqlx::query_as(
            "SELECT * FROM extern_modul WHERE foretag_id = ? AND aktiv = 1 ORDER BY namn",
        )
        .bind(foretag_id)
        .fetch_all(db.pool())
        .await?;
        for e in externa {
            ut.push(ModulInfo {
                namn: e.namn,
                version: e.version,
                beskrivning: e.beskrivning,
                slag: "extern".to_string(),
                bas_url: e.bas_url,
            });
        }
        Ok(ut)
    }
}

/// Registrerar en extern modul för ett företag (t.ex. en separat tjänst i Python/Django/Node).
pub async fn registrera_extern(
    db: &Db,
    ctx: &ForetagCtx,
    namn: &str,
    version: &str,
    beskrivning: &str,
    bas_url: &str,
) -> Result<ExternModul> {
    let n = namn.trim().to_lowercase();
    if n.is_empty() || !n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) {
        return Err(Fel::regel("Ogiltigt modulnamn (använd a-z, 0-9, - eller _)"));
    }
    let mut tx = db.begin_handelse(ctx, "registrera_extern_modul").await?;
    sqlx::query(
        "INSERT INTO extern_modul (foretag_id, namn, version, beskrivning, bas_url, aktiv) \
         VALUES (?, ?, ?, ?, ?, 1) \
         ON CONFLICT(foretag_id, namn) DO UPDATE SET version = excluded.version, beskrivning = excluded.beskrivning, bas_url = excluded.bas_url, aktiv = 1",
    )
    .bind(ctx.id())
    .bind(&n)
    .bind(version.trim())
    .bind(beskrivning.trim())
    .bind(bas_url.trim())
    .execute(&mut *tx)
    .await?;

    let m: ExternModul =
        sqlx::query_as("SELECT * FROM extern_modul WHERE foretag_id = ? AND namn = ?")
            .bind(ctx.id())
            .bind(&n)
            .fetch_one(&mut *tx)
            .await?;
    tx.commit().await?;
    Ok(m)
}

fn validera_pluginnamn(namn: &str) -> Result<String> {
    let n = namn.trim().to_lowercase();
    let ok = !n.is_empty()
        && n.len() <= 40
        && n.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_'))
        && n.chars().next().is_some_and(|c| c.is_ascii_lowercase());
    if !ok {
        return Err(Fel::regel(
            "Ogiltigt pluginnamn (måste börja med a–z och bara innehålla små bokstäver, siffror, - och _)",
        ));
    }
    Ok(n)
}

/// Aktiverar ett plugin för ett företag och sparar de godkända rättigheterna i `extern_modul`.
pub async fn aktivera_plugin(
    db: &Db,
    ctx: &ForetagCtx,
    namn: &str,
    version: &str,
    titel: &str,
    ratter: &[String],
) -> Result<ExternModul> {
    let n = validera_pluginnamn(namn)?;
    let v = version.trim();
    if v.is_empty() {
        return Err(Fel::regel("Version krävs för att aktivera ett plugin"));
    }
    let mut ren_ratter: Vec<String> = Vec::new();
    for r in ratter {
        if r == "admin" {
            return Err(Fel::regel("Ett plugin får aldrig ges rättigheten admin"));
        }
        if !matches!(r.as_str(), "las" | "forslag" | "skriv") {
            return Err(Fel::regel(format!("Okänd pluginrättighet: {r}")));
        }
        if !ren_ratter.iter().any(|x| x == r) {
            ren_ratter.push(r.clone());
        }
    }
    let ratter_json = serde_json::to_string(&ren_ratter)?;
    let aktiverad_av = (ctx.actor.user_id > 0).then_some(ctx.actor.user_id);
    let bas_url = format!("/plugin/{n}");
    let beskrivning = if titel.trim().is_empty() { n.as_str() } else { titel.trim() };

    let mut tx = db.begin_handelse(ctx, "aktivera_plugin").await?;
    sqlx::query(
        "INSERT INTO extern_modul (foretag_id, namn, version, beskrivning, bas_url, aktiv, ratter, aktiverad_av_id) \
         VALUES (?, ?, ?, ?, ?, 1, ?, ?) \
         ON CONFLICT(foretag_id, namn) DO UPDATE SET \
           version = excluded.version, \
           beskrivning = excluded.beskrivning, \
           bas_url = excluded.bas_url, \
           aktiv = 1, \
           ratter = excluded.ratter, \
           aktiverad_av_id = excluded.aktiverad_av_id",
    )
    .bind(ctx.id())
    .bind(&n)
    .bind(v)
    .bind(beskrivning)
    .bind(&bas_url)
    .bind(&ratter_json)
    .bind(aktiverad_av)
    .execute(&mut *tx)
    .await?;

    let m: ExternModul =
        sqlx::query_as("SELECT * FROM extern_modul WHERE foretag_id = ? AND namn = ?")
            .bind(ctx.id())
            .bind(&n)
            .fetch_one(&mut *tx)
            .await?;
    tx.commit().await?;
    Ok(m)
}

/// Stänger av ett aktiverat plugin för ett företag.
pub async fn stang_av_plugin(db: &Db, ctx: &ForetagCtx, namn: &str) -> Result<ExternModul> {
    let n = validera_pluginnamn(namn)?;
    let mut tx = db.begin_handelse(ctx, "stang_av_plugin").await?;
    let res = sqlx::query(
        "UPDATE extern_modul SET aktiv = 0 WHERE foretag_id = ? AND namn = ?",
    )
    .bind(ctx.id())
    .bind(&n)
    .execute(&mut *tx)
    .await?;
    if res.rows_affected() == 0 {
        return Err(Fel::saknas(format!("Pluginet '{n}' är inte aktiverat för företaget")));
    }
    let m: ExternModul =
        sqlx::query_as("SELECT * FROM extern_modul WHERE foretag_id = ? AND namn = ?")
            .bind(ctx.id())
            .bind(&n)
            .fetch_one(&mut *tx)
            .await?;
    tx.commit().await?;
    Ok(m)
}

/// Hämtar aktivt plugin för ett företag om det finns.
pub async fn hamta_aktivt_plugin(db: &Db, foretag_id: i64, namn: &str) -> Result<Option<ExternModul>> {
    let m: Option<ExternModul> = sqlx::query_as(
        "SELECT * FROM extern_modul WHERE foretag_id = ? AND namn = ? AND aktiv = 1",
    )
    .bind(foretag_id)
    .bind(namn)
    .fetch_optional(db.pool())
    .await?;
    Ok(m)
}

/// Returnerar alla unika pluginnamn som är aktiverade i minst ett företag.
pub async fn aktiva_pluginnamn(db: &Db) -> Result<Vec<String>> {
    let rader: Vec<(String,)> = sqlx::query_as(
        "SELECT DISTINCT namn FROM extern_modul WHERE aktiv = 1 AND bas_url LIKE '/plugin/%' ORDER BY namn",
    )
    .fetch_all(db.pool())
    .await?;
    Ok(rader.into_iter().map(|(n,)| n).collect())
}
