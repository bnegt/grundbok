//! Engångsmigrering från en äldre Django/SQLite-databas (`db.sqlite3`) + mediakatalog till Grundbok.
//!
//! Öppnar alltid källdatabasen skrivskyddat (`read_only(true)`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use grundbok_core::{Db, FileStore};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Connection, SqliteConnection};

mod kopiera;
use kopiera::Fil;

#[derive(Parser)]
#[command(name = "grundbok-migrate", about = "Migrera bokföring från en äldre Django/SQLite-databas till Grundbok")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Kopierar alla bokföringstabeller, användare och filer från källdatabasen till en tom katalog.
    Run {
        #[arg(long)]
        source_db: PathBuf,
        #[arg(long)]
        source_media: PathBuf,
        #[arg(long)]
        target: PathBuf,
    },
    /// Jämför varje fält med källan och kontrollerar saldon, filernas SHA-256 och BFL-triggers.
    Verify {
        #[arg(long)]
        source_db: PathBuf,
        #[arg(long)]
        target: PathBuf,
    },
}

/// Namn och SQL för alla BFL-triggers enligt Grundboks schema.
///
/// Läses från en ny tom databas, aldrig från målet: ett mål som skadats av en avbruten
/// körning saknar dem och kan inte användas som facit.
async fn schemats_triggers() -> Result<Vec<(String, String)>> {
    let mall = Db::connect_memory().await?;
    let triggers: Vec<(String, String)> =
        sqlx::query_as("SELECT name, sql FROM sqlite_master WHERE type = 'trigger' ORDER BY name")
            .fetch_all(mall.pool())
            .await?;
    if triggers.is_empty() {
        bail!("Grundboks schema innehåller inga BFL-triggers");
    }
    Ok(triggers)
}

/// Misslyckas om någon av schemats BFL-triggers saknas eller har annat innehåll i databasen.
async fn kontrollera_triggers(conn: &mut SqliteConnection, facit: &[(String, String)]) -> Result<()> {
    let aktiva: HashMap<String, String> =
        sqlx::query_as("SELECT name, sql FROM sqlite_master WHERE type = 'trigger'")
            .fetch_all(conn)
            .await?
            .into_iter()
            .collect();
    let fel: Vec<&str> = facit
        .iter()
        .filter(|(namn, sql)| aktiva.get(namn) != Some(sql))
        .map(|(namn, _)| namn.as_str())
        .collect();
    if !fel.is_empty() {
        bail!("BFL-triggers saknas eller avviker från schemat: {}", fel.join(", "));
    }
    Ok(())
}

async fn open_source_ro(path: &Path) -> Result<sqlx::SqlitePool> {
    let opts = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(2)
        .connect_with(opts)
        .await
        .with_context(|| format!("Kunde inte öppna källdatabasen skrivskyddat: {}", path.display()))?;
    Ok(pool)
}

/// Misslyckas med en lista över alla filer som inte finns i mediakatalogen.
fn kontrollera_kallfiler(filer: &[Fil], source_media: &Path) -> Result<()> {
    let saknas: Vec<String> = filer
        .iter()
        .filter(|f| !source_media.join(&f.sokvag).is_file())
        .map(|f| format!("  {}: {}", f.rad, f.sokvag))
        .collect();
    if !saknas.is_empty() {
        bail!("{} filer saknas i {}:\n{}", saknas.len(), source_media.display(), saknas.join("\n"));
    }
    Ok(())
}

async fn run_migration(source_db: &Path, source_media: &Path, target: &Path) -> Result<()> {
    let src = open_source_ro(source_db).await?;
    let filer = kopiera::kallans_filer(&mut *src.acquire().await?).await?;
    // Före allt annat, så att målet inte ens skapas om något kvitto saknas
    kontrollera_kallfiler(&filer, source_media)?;
    std::fs::create_dir_all(target)?;
    let dst = Db::connect_sqlite(target.join("grundbok.sqlite3")).await?;
    let store = FileStore::new(target.join("filer"))?;
    let triggers = schemats_triggers().await?;

    let mut conn = dst.pool().acquire().await?;
    kopiera::koppla_in_kalla(&mut conn, source_db).await?;

    // Skyddet tas bort, importen görs och skyddet återställs i samma transaktion. Avbryts
    // körningen rullas allt tillbaka, så att målet aldrig blir kvar utan BFL-triggers.
    let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;
    let plan = kopiera::planera(&mut tx).await?;
    kopiera::krav_tomt_mal(&mut tx, &plan).await?;
    for (namn, _) in &triggers {
        sqlx::query(&format!("DROP TRIGGER IF EXISTS {namn}"))
            .execute(&mut *tx)
            .await?;
    }

    let antal = kopiera::kopiera(&mut tx, &plan).await?;

    for fil in &filer {
        let src_file = source_media.join(&fil.sokvag);
        let bytes = std::fs::read(&src_file).with_context(|| format!("Kunde inte läsa {}", src_file.display()))?;
        let actual_sha = FileStore::sha256_hex(&bytes);
        if let Some(sha) = fil.sha256.as_ref().filter(|sha| **sha != actual_sha) {
            bail!("SHA-256-avvikelse på {} ({}): förväntade {sha}, fick {actual_sha}", fil.rad, src_file.display());
        }
        store
            .write_atomic(&fil.sokvag, &bytes)
            .with_context(|| format!("Kunde inte spara {} ({})", fil.rad, fil.sokvag))?;
    }

    // Återställ alla BFL-triggers från schemat innan något sparas
    for (_, sql) in &triggers {
        sqlx::query(sql).execute(&mut *tx).await?;
    }
    kontrollera_triggers(&mut tx, &triggers).await?;
    tx.commit().await?;

    println!("Migrering klar, {} filer kopierade. Rader per tabell:", filer.len());
    for (tabell, n) in antal.iter().filter(|(_, n)| *n > 0) {
        println!("  {tabell}: {n}");
    }
    println!(
        "Lösenord flyttas inte. Starta Grundbok med den nya katalogen och välj \"Glömt lösenordet?\" vid inloggningen, \
         en gång för varje användare."
    );
    Ok(())
}

async fn verify_migration(source_db: &Path, target: &Path) -> Result<()> {
    let src = open_source_ro(source_db).await?;
    let dst = Db::connect_sqlite(target.join("grundbok.sqlite3")).await?;

    let (src_ver,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM bokforing_verifikation").fetch_one(&src).await?;
    let (dst_ver,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM verifikation").fetch_one(dst.pool()).await?;
    if src_ver != dst_ver {
        bail!("Avvikelse i antal verifikationer: källa={src_ver}, Grundbok={dst_ver}");
    }

    // Kontrollera att alla verifikationer balanserar
    let obalans: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT verifikation_id, SUM(ore) as s FROM verifikationrad GROUP BY verifikation_id HAVING s <> 0",
    )
    .fetch_all(dst.pool())
    .await?;
    if !obalans.is_empty() {
        bail!("Hittade {} obalanserade verifikationer!", obalans.len());
    }

    // Jämför summor per (ar_id, konto_id)
    let src_saldon: Vec<(i64, i64, i64)> = sqlx::query_as(
        "SELECT v.ar_id, r.konto_id, SUM(r.ore) FROM bokforing_verifikationrad r \
         JOIN bokforing_verifikation v ON v.id = r.verifikation_id \
         GROUP BY v.ar_id, r.konto_id ORDER BY v.ar_id, r.konto_id",
    )
    .fetch_all(&src)
    .await?;
    let dst_saldon: Vec<(i64, i64, i64)> = sqlx::query_as(
        "SELECT v.ar_id, r.konto_id, SUM(r.ore) FROM verifikationrad r \
         JOIN verifikation v ON v.id = r.verifikation_id \
         GROUP BY v.ar_id, r.konto_id ORDER BY v.ar_id, r.konto_id",
    )
    .fetch_all(dst.pool())
    .await?;
    if src_saldon != dst_saldon {
        bail!("Saldoavvikelse mellan källdatabas och Grundbok!");
    }

    // Jämför varje fält i varje tabell, och läs varje fil
    let mut conn = dst.pool().acquire().await?;
    kopiera::koppla_in_kalla(&mut conn, source_db).await?;
    let plan = kopiera::planera(&mut conn).await?;
    let rader = kopiera::jamfor(&mut conn, &plan).await?;
    let store = FileStore::new(target.join("filer"))?;
    let filer = kopiera::kontrollera_malfiler(&mut conn, &store).await?;

    // Verifiera att BFL-triggers är aktiva
    let triggers = schemats_triggers().await?;
    kontrollera_triggers(&mut conn, &triggers).await?;

    println!(
        "Verifiering OK: {rader} rader i {} tabeller är lika, {dst_ver} verifikationer, {} kontosaldon matchar på öret, {filer} filer lästa, {} BFL-triggers aktiva.",
        plan.len(),
        dst_saldon.len(),
        triggers.iter().filter(|(namn, _)| namn.starts_with("grundbok_")).count()
    );
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Run { source_db, source_media, target } => run_migration(&source_db, &source_media, &target).await,
        Cmd::Verify { source_db, target } => verify_migration(&source_db, &target).await,
    }
}

#[cfg(test)]
mod tests;
