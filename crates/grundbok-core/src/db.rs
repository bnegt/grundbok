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
}
