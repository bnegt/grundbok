//! Säker uppgradering av SQLite-databasen mellan schemaversioner (#369):
//! - Kontrollerad säkerhetskopia via `VACUUM INTO` (inkl. WAL-data) före första migreringen.
//! - Rensar eventuella AI-nycklar i klartext ur kopian och kontrollerar `PRAGMA integrity_check`.
//! - Jämför bokföringens avtryck (verifikationer, rader, saldon per år/konto, nummerserier,
//!   stängda år) före och efter migreringarna samt `foreign_key_check` och `integrity_check`
//!   innan transaktionen sparas.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::SqliteConnection;

use crate::types::{Fel, Result};

/// Information om en genomförd databasuppgradering, som visas en gång i webbklienten.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UppgraderingsInfo {
    pub fran_version: usize,
    pub till_version: usize,
    pub kopia_sokvag: String,
    pub tid: String,
}

/// Avtryck av bokföringens kärndata före och efter en migrering.
/// Varje skillnad mellan före och efter avbryter och rullar tillbaka hela uppgraderingen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BokforingsAvtryck {
    pub antal_verifikationer: i64,
    pub antal_rader: i64,
    /// `(ar_id, konto_id, summa_ore)`
    pub summor_per_ar_konto: Vec<(i64, i64, i64)>,
    /// `(ar_id, serie, antal, min_nummer, max_nummer)`
    pub nummerserier: Vec<(i64, String, i64, i64, i64)>,
    /// `(ar_id, stangt)`
    pub stangda_ar: Vec<(i64, i64)>,
}

impl BokforingsAvtryck {
    /// Läser in bokföringens avtryck under pågående transaktion.
    pub async fn las(conn: &mut SqliteConnection) -> Result<Self> {
        let (antal_verifikationer,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM verifikation")
                .fetch_one(&mut *conn)
                .await?;
        let (antal_rader,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM verifikationrad")
            .fetch_one(&mut *conn)
            .await?;
        let summor_per_ar_konto: Vec<(i64, i64, i64)> = sqlx::query_as(
            "SELECT v.ar_id, r.konto_id, COALESCE(SUM(r.ore), 0) \
             FROM verifikationrad r JOIN verifikation v ON v.id = r.verifikation_id \
             GROUP BY v.ar_id, r.konto_id \
             ORDER BY v.ar_id, r.konto_id",
        )
        .fetch_all(&mut *conn)
        .await?;
        let nummerserier: Vec<(i64, String, i64, i64, i64)> = sqlx::query_as(
            "SELECT ar_id, serie, COUNT(*), MIN(nummer), MAX(nummer) \
             FROM verifikation \
             GROUP BY ar_id, serie \
             ORDER BY ar_id, serie",
        )
        .fetch_all(&mut *conn)
        .await?;
        let stangda_ar: Vec<(i64, i64)> =
            sqlx::query_as("SELECT id, stangt FROM rakenskapsar ORDER BY id")
                .fetch_all(&mut *conn)
                .await?;

        Ok(Self {
            antal_verifikationer,
            antal_rader,
            summor_per_ar_konto,
            nummerserier,
            stangda_ar,
        })
    }

    /// Jämför avtryck före och efter migreringen och returnerar ett tydligt fel vid skillnad.
    pub fn jamfor(&self, efter: &Self) -> Result<()> {
        if self == efter {
            return Ok(());
        }
        let mut skillnader = Vec::new();
        if self.antal_verifikationer != efter.antal_verifikationer {
            skillnader.push(format!(
                "antal verifikationer ({} -> {})",
                self.antal_verifikationer, efter.antal_verifikationer
            ));
        }
        if self.antal_rader != efter.antal_rader {
            skillnader.push(format!(
                "antal rader ({} -> {})",
                self.antal_rader, efter.antal_rader
            ));
        }
        if self.summor_per_ar_konto != efter.summor_per_ar_konto {
            skillnader.push("summor per konto och år ändrades".into());
        }
        if self.nummerserier != efter.nummerserier {
            skillnader.push("nummerserierna ändrades".into());
        }
        if self.stangda_ar != efter.stangda_ar {
            skillnader.push("stängda räkenskapsår ändrades".into());
        }
        Err(Fel::regel(format!(
            "Databasuppgraderingen avbröts och rullades tillbaka eftersom bokföringen skilde sig efter migreringen: {}. Databasen är orörd.",
            skillnader.join(", ")
        )))
    }
}

/// Kontrollerar `PRAGMA foreign_key_check` och `PRAGMA integrity_check` på en anslutning/transaktion.
pub async fn kontrollera_integritet(conn: &mut SqliteConnection) -> Result<()> {
    let fk_fel: Vec<(String, i64, String, i64)> =
        sqlx::query_as("PRAGMA foreign_key_check")
            .fetch_all(&mut *conn)
            .await?;
    if !fk_fel.is_empty() {
        return Err(Fel::regel(format!(
            "Databasuppgraderingen avbröts: {} främmande nyckelfel upptäcktes efter migreringen. Databasen är orörd.",
            fk_fel.len()
        )));
    }

    let rader: Vec<(String,)> = sqlx::query_as("PRAGMA integrity_check")
        .fetch_all(&mut *conn)
        .await?;
    let ok = rader.len() == 1 && rader[0].0.eq_ignore_ascii_case("ok");
    if !ok {
        let detalj = rader
            .into_iter()
            .map(|(s,)| s)
            .collect::<Vec<_>>()
            .join("; ");
        return Err(Fel::regel(format!(
            "Databasuppgraderingen avbröts: integritetskontrollen misslyckades ({detalj}). Databasen är orörd."
        )));
    }
    Ok(())
}

static KOPIA_LOPNUMMER: AtomicU64 = AtomicU64::new(1);

/// Väljer ett krockfritt filnamn för säkerhetskopian i samma katalog som databasen.
/// Process-ID och en atomisk räknare garanterar att två samtidiga starter aldrig väljer
/// samma målfil för `VACUUM INTO`.
fn kopia_sokvag(db_path: &Path, fran_version: usize, till_version: usize) -> PathBuf {
    let parent = db_path.parent().unwrap_or_else(|| Path::new("."));
    let tid = Utc::now().format("%Y%m%d-%H%M%S");
    let pid = std::process::id();
    let bas = format!("grundbok-fore-uppgradering-v{fran_version}-till-v{till_version}-{tid}");
    for _ in 0..1000 {
        let nr = KOPIA_LOPNUMMER.fetch_add(1, Ordering::Relaxed);
        let kandidat = parent.join(format!("{bas}-{pid}-{nr}.sqlite3"));
        if !kandidat.exists() {
            return kandidat;
        }
    }
    parent.join(format!(
        "{bas}-{pid}-{}.sqlite3",
        Utc::now().timestamp_subsec_nanos()
    ))
}

/// Skapar en kontrollerad säkerhetskopia av databasen med `VACUUM INTO` (inkl. WAL-innehåll),
/// rensar eventuella AI-nycklar i klartext ur kopian, sätter strikta filrättigheter och
/// verifierar kopian med `PRAGMA integrity_check`.
///
/// Misslyckas något tas en halvskriven kopia bort och ett tydligt fel returneras utan att
/// originaldatabasen har rörts.
pub async fn skapa_och_kontrollera_kopia(
    pool: &sqlx::SqlitePool,
    db_path: &Path,
    fran_version: usize,
    till_version: usize,
) -> Result<PathBuf> {
    let mal = kopia_sokvag(db_path, fran_version, till_version);
    let mal_str = mal.to_str().ok_or_else(|| {
        Fel::regel(
            "Kunde inte skapa säkerhetskopia före databasuppgraderingen: sökvägen innehåller ogiltig UTF-8. Databasen har inte ändrats.",
        )
    })?;
    let escapad = mal_str.replace('\'', "''");
    let sql = format!("VACUUM INTO '{escapad}'");

    if let Err(e) = sqlx::query(&sql).execute(pool).await {
        let _ = std::fs::remove_file(&mal);
        return Err(Fel::regel(format!(
            "Kunde inte skapa säkerhetskopia före databasuppgraderingen ({e}). \
             Frigör diskutrymme eller kontrollera skrivrättigheter i datakatalogen och försök igen. \
             Databasen har inte ändrats."
        )));
    }

    if let Err(e) = satt_strikta_rattigheter(&mal) {
        let _ = std::fs::remove_file(&mal);
        return Err(e);
    }

    if let Err(e) = rensa_klartext_nycklar_och_verifiera(&mal).await {
        let _ = std::fs::remove_file(&mal);
        return Err(Fel::regel(format!(
            "Säkerhetskopian före uppgraderingen klarade inte kontrollen ({e}). \
             Uppgraderingen avbröts och databasen har inte ändrats."
        )));
    }

    Ok(mal)
}

#[cfg(unix)]
fn satt_strikta_rattigheter(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|e| {
        Fel::regel(format!(
            "Kunde inte sätta filrättigheter på säkerhetskopian: {e}"
        ))
    })
}

#[cfg(not(unix))]
fn satt_strikta_rattigheter(_path: &Path) -> Result<()> {
    Ok(())
}

/// Tömmer eventuella okrypterade AI-nycklar i säkerhetskopian (inkl. `VACUUM` så klartext
/// inte ligger kvar i gamla SQLite-sidor) och verifierar kopian med `PRAGMA integrity_check`.
async fn rensa_klartext_nycklar_och_verifiera(kopia: &Path) -> Result<()> {
    let opts = SqliteConnectOptions::new()
        .filename(kopia)
        .create_if_missing(false);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await?;

    let (har_ai_tabell,): (bool,) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'ai_installning')",
    )
    .fetch_one(&pool)
    .await?;

    if har_ai_tabell {
        let (antal_klartext,): (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM ai_installning \
             WHERE api_nyckel != '' AND api_nyckel NOT LIKE 'enc:v1:%'",
        )
        .fetch_one(&pool)
        .await?;
        if antal_klartext > 0 {
            let mut conn = pool.acquire().await?;
            // Släpp eventuella loggtriggrar på ai_installning i kopian så rensningen går igenom.
            let triggrar: Vec<(String,)> = sqlx::query_as(
                "SELECT name FROM sqlite_master WHERE type = 'trigger' AND tbl_name = 'ai_installning'",
            )
            .fetch_all(&mut *conn)
            .await?;
            for (t,) in triggrar {
                let q = format!("DROP TRIGGER IF EXISTS \"{}\"", t.replace('"', "\"\""));
                sqlx::query(&q).execute(&mut *conn).await?;
            }
            sqlx::query(
                "UPDATE ai_installning SET api_nyckel = '' \
                 WHERE api_nyckel != '' AND api_nyckel NOT LIKE 'enc:v1:%'",
            )
            .execute(&mut *conn)
            .await?;
            drop(conn);
            // Skriv om kopian så att raderad klartext inte finns kvar på disken.
            sqlx::query("VACUUM").execute(&pool).await?;
        }
    }

    let mut conn = pool.acquire().await?;
    let rader: Vec<(String,)> = sqlx::query_as("PRAGMA integrity_check")
        .fetch_all(&mut *conn)
        .await?;
    drop(conn);
    pool.close().await;

    let ok = rader.len() == 1 && rader[0].0.eq_ignore_ascii_case("ok");
    if !ok {
        return Err(Fel::regel("PRAGMA integrity_check misslyckades på säkerhetskopian"));
    }
    Ok(())
}
