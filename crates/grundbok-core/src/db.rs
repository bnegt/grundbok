//! Databaslager för Grundbok (SQLite inbäddad med WAL & foreign_keys, samt förberett för PostgreSQL).

use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{Sqlite, SqlitePool, Transaction};

use crate::ctx::ForetagCtx;
use crate::kontoplan::KONTON;
use crate::types::Result;

const INITIAL_SQLITE_MIGRATION: &str = include_str!("../migrations/sqlite/0001_initial.sql");

/// Huvudpool för Grundbok-motorn.
#[derive(Debug, Clone)]
pub struct Db {
    pool: SqlitePool,
}

impl Db {
    /// Öppnar eller skapar en SQLite-databas på fil, kör migrering och laddar BAS-kontoplanen.
    pub async fn connect_sqlite(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Full)
            .busy_timeout(Duration::from_secs(10));
        let pool = SqlitePoolOptions::new()
            .max_connections(8)
            .connect_with(opts)
            .await?;
        let db = Self { pool };
        db.init_schema().await?;
        Ok(db)
    }

    /// Skapar en in-memory SQLite-databas för tester (med alla triggers & kontoplan).
    pub async fn connect_memory() -> Result<Self> {
        let opts = SqliteConnectOptions::from_str("sqlite::memory:")?
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(10));
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await?;
        let db = Self { pool };
        db.init_schema().await?;
        Ok(db)
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Kör initialt schema och fyller på BAS-kontoplanen (idempotent).
    async fn init_schema(&self) -> Result<()> {
        let exists: Option<(i64,)> = sqlx::query_as(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'verifikation'",
        )
        .fetch_optional(&self.pool)
        .await?;

        if exists.is_none() {
            sqlx::raw_sql(INITIAL_SQLITE_MIGRATION)
                .execute(&self.pool)
                .await?;
        }
        self.seed_kontoplan().await?;
        Ok(())
    }

    /// Lägger in BAS-kontoplanen om den saknas.
    pub async fn seed_kontoplan(&self) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        for k in KONTON {
            sqlx::query(
                "INSERT OR IGNORE INTO konto (nummer, namn, momskod, kategori, aktiv, egen) VALUES (?, ?, ?, ?, 1, ?)",
            )
            .bind(i64::from(k.nummer))
            .bind(k.namn)
            .bind(k.momskod)
            .bind(k.kategori)
            .bind(i64::from(k.egen))
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Startar en skrivtransaktion med SQLites omedelbara skrivlås (`BEGIN IMMEDIATE`)
    /// så att nummerserier aldrig kan krocka.
    pub async fn begin_write(&self) -> Result<Transaction<'_, Sqlite>> {
        let tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        Ok(tx)
    }

    /// Skriver en rad i händelseloggen inom pågående transaktion.
    pub async fn logga_handelse(
        tx: &mut Transaction<'_, Sqlite>,
        ctx: &ForetagCtx,
        text: &str,
    ) -> Result<()> {
        sqlx::query("INSERT INTO handelse (foretag_id, anvandare_id, text) VALUES (?, ?, ?)")
            .bind(ctx.id())
            .bind(ctx.actor.user_id)
            .bind(text)
            .execute(&mut **tx)
            .await?;
        Ok(())
    }

    /// Skriver en rad i ändringsloggen inom pågående transaktion.
    pub async fn logga_andring(
        tx: &mut Transaction<'_, Sqlite>,
        ctx: &ForetagCtx,
        slag: &str,
        objekt: i64,
        handling: &str,
        namn: &str,
        falt: &serde_json::Value,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO andring (foretag_id, anvandare_id, via, slag, objekt, handling, namn, falt) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(ctx.id())
        .bind(ctx.actor.user_id)
        .bind(&ctx.actor.via)
        .bind(slag)
        .bind(objekt)
        .bind(handling)
        .bind(namn)
        .bind(falt.to_string())
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    /// Listar poster i ändringsloggen för ett företag (senaste först).
    pub async fn lista_andringar(
        &self,
        foretag_id: i64,
        slag: Option<&str>,
        limit: Option<i64>,
        offset: Option<i64>,
    ) -> Result<Vec<Andring>> {
        let mut qb: sqlx::QueryBuilder<Sqlite> =
            sqlx::QueryBuilder::new("SELECT * FROM andring WHERE foretag_id = ");
        qb.push_bind(foretag_id);
        if let Some(s) = slag.map(str::trim).filter(|s| !s.is_empty()) {
            qb.push(" AND slag = ");
            qb.push_bind(s.to_string());
        }
        qb.push(" ORDER BY id DESC");
        match (limit, offset) {
            (Some(lim), Some(off)) => {
                qb.push(" LIMIT ");
                qb.push_bind(lim.max(0));
                qb.push(" OFFSET ");
                qb.push_bind(off.max(0));
            }
            (Some(lim), None) => {
                qb.push(" LIMIT ");
                qb.push_bind(lim.max(0));
            }
            (None, Some(off)) => {
                qb.push(" LIMIT -1 OFFSET ");
                qb.push_bind(off.max(0));
            }
            (None, None) => {}
        }
        let rows: Vec<Andring> = qb.build_query_as().fetch_all(self.pool()).await?;
        Ok(rows)
    }

    /// Hämtar en enskild rad ur ändringsloggen för ett företag.
    pub async fn hamta_andring(&self, foretag_id: i64, id: i64) -> Result<Andring> {
        sqlx::query_as("SELECT * FROM andring WHERE id = ? AND foretag_id = ?")
            .bind(id)
            .bind(foretag_id)
            .fetch_optional(self.pool())
            .await?
            .ok_or_else(|| crate::types::Fel::saknas(format!("Ändringspost {id} hittades inte")))
    }
}

/// En post i företagets ändringslogg (`andring`).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, sqlx::FromRow)]
pub struct Andring {
    pub id: i64,
    pub foretag_id: i64,
    pub tid: String,
    pub anvandare_id: Option<i64>,
    pub via: String,
    pub slag: String,
    pub objekt: i64,
    pub handling: String,
    pub namn: String,
    pub falt: String,
    pub anrop: String,
    pub efterhand: i64,
}
