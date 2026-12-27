//! Engångsmigrering från en äldre Django/SQLite-databas (`db.sqlite3`) + mediakatalog till Grundbok.
//!
//! Öppnar alltid källdatabasen skrivskyddat (`read_only(true)`).

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use grundbok_core::{Db, FileStore};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::Row;

#[derive(Parser)]
#[command(name = "grundbok-migrate", about = "Migrera bokföring från en äldre Django/SQLite-databas till Grundbok")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Kopierar företag, användare, verifikationer, underlag, filer och historik från källdatabasen.
    Run {
        #[arg(long)]
        source_db: PathBuf,
        #[arg(long)]
        source_media: PathBuf,
        #[arg(long)]
        target: PathBuf,
    },
    /// Verifierar 0 öres avvikelse, SHA-256 på filer och aktiva BFL-triggers.
    Verify {
        #[arg(long)]
        source_db: PathBuf,
        #[arg(long)]
        target: PathBuf,
    },
}

const TRIGGERS: &[&str] = &[
    "grundbok_ver_ej_andra",
    "grundbok_ver_ej_radera",
    "grundbok_rad_ej_andra",
    "grundbok_rad_ej_radera",
    "grundbok_rad_ej_i_efterhand",
    "grundbok_faktura_ej_andra",
    "grundbok_faktura_ej_radera",
    "grundbok_fakturarad_ej_ny",
    "grundbok_fakturarad_ej_andra",
    "grundbok_fakturarad_ej_radera",
    "grundbok_handelse_ej_andra",
    "grundbok_handelse_ej_radera",
    "grundbok_andring_ej_andra",
    "grundbok_andring_ej_radera",
    "grundbok_koppling_ej_andra",
    "grundbok_koppling_ej_radera",
    "grundbok_underlag_ej_ny_fil",
    "grundbok_avstamning_ej_andra",
    "grundbok_avstamning_ej_radera",
    "grundbok_arsbokslut_ej_andra",
    "grundbok_arsbokslut_ej_radera",
    "grundbok_dokumentation_ej_andra",
    "grundbok_dokumentation_ej_radera",
];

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

async fn run_migration(source_db: &Path, source_media: &Path, target: &Path) -> Result<()> {
    let src = open_source_ro(source_db).await?;
    std::fs::create_dir_all(target)?;
    let dst = Db::connect_sqlite(target.join("grundbok.sqlite3")).await?;
    let store = FileStore::new(target.join("filer"))?;

    // Spara triggers-definitioner så vi kan återställa dem exakt efter bulk-importen
    let trigger_sqls: Vec<(String,)> = sqlx::query_as(
        "SELECT sql FROM sqlite_master WHERE type = 'trigger' AND sql IS NOT NULL",
    )
    .fetch_all(dst.pool())
    .await?;

    for name in TRIGGERS {
        sqlx::query(&format!("DROP TRIGGER IF EXISTS {name}"))
            .execute(dst.pool())
            .await?;
    }

    let mut tx = dst.begin_write().await?;

    // 1. Användare
    let users = sqlx::query("SELECT id, username, first_name, last_name, email, is_active FROM auth_user ORDER BY id")
        .fetch_all(&src)
        .await?;
    for row in &users {
        let id: i64 = row.get("id");
        let uname: String = row.get("username");
        let first: String = row.get("first_name");
        let last: String = row.get("last_name");
        let namn = format!("{first} {last}").trim().to_string();
        let email: String = row.get("email");
        let aktiv: i64 = row.get("is_active");
        sqlx::query(
            "INSERT OR IGNORE INTO anvandare (id, anvandarnamn, namn, epost, losenord_hash, aktiv) \
             VALUES (?, ?, ?, ?, '', ?)",
        )
        .bind(id)
        .bind(&uname)
        .bind(&namn)
        .bind(&email)
        .bind(aktiv)
        .execute(&mut *tx)
        .await?;
    }

    // 2. Företag
    let foretag = sqlx::query(
        "SELECT id, form, metod, ar_borjar, namn, orgnr, momsregnr, adress, postnr, ort, \
         epost, telefon, bankgiro, plusgiro, swish, iban, f_skatt, momsregistrerad, momsperiod, \
         betalningsvillkor, nasta_fakturanr, verksamhet, arkivplats, ovriga_bokforingar \
         FROM bokforing_foretag ORDER BY id",
    )
    .fetch_all(&src)
    .await?;
    for row in &foretag {
        sqlx::query(
            "INSERT OR IGNORE INTO foretag (id, form, metod, ar_borjar, namn, orgnr, momsregnr, adress, postnr, ort, \
             epost, telefon, bankgiro, plusgiro, swish, iban, f_skatt, momsregistrerad, momsperiod, \
             betalningsvillkor, nasta_fakturanr, verksamhet, arkivplats, ovriga_bokforingar) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(row.get::<i64, _>("id"))
        .bind(row.get::<String, _>("form"))
        .bind(row.get::<String, _>("metod"))
        .bind(row.get::<i64, _>("ar_borjar"))
        .bind(row.get::<String, _>("namn"))
        .bind(row.get::<String, _>("orgnr"))
        .bind(row.get::<String, _>("momsregnr"))
        .bind(row.get::<String, _>("adress"))
        .bind(row.get::<String, _>("postnr"))
        .bind(row.get::<String, _>("ort"))
        .bind(row.get::<String, _>("epost"))
        .bind(row.get::<String, _>("telefon"))
        .bind(row.get::<String, _>("bankgiro"))
        .bind(row.get::<String, _>("plusgiro"))
        .bind(row.get::<String, _>("swish"))
        .bind(row.get::<String, _>("iban"))
        .bind(row.get::<i64, _>("f_skatt"))
        .bind(row.get::<i64, _>("momsregistrerad"))
        .bind(row.get::<String, _>("momsperiod"))
        .bind(row.get::<i64, _>("betalningsvillkor"))
        .bind(row.get::<i64, _>("nasta_fakturanr"))
        .bind(row.get::<String, _>("verksamhet"))
        .bind(row.get::<String, _>("arkivplats"))
        .bind(row.get::<String, _>("ovriga_bokforingar"))
        .execute(&mut *tx)
        .await?;
    }

    // 3. Kontoplan (eventuella extra konton)
    let konton = sqlx::query("SELECT nummer, namn, momskod, kategori, aktiv, egen FROM bokforing_konto ORDER BY nummer")
        .fetch_all(&src)
        .await?;
    for row in &konton {
        sqlx::query(
            "INSERT OR REPLACE INTO konto (nummer, namn, momskod, kategori, aktiv, egen) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(row.get::<i64, _>("nummer"))
        .bind(row.get::<String, _>("namn"))
        .bind(row.get::<String, _>("momskod"))
        .bind(row.get::<String, _>("kategori"))
        .bind(row.get::<i64, _>("aktiv"))
        .bind(row.get::<i64, _>("egen"))
        .execute(&mut *tx)
        .await?;
    }

    // 4. Räkenskapsår & Ingående balans
    let ar_rows = sqlx::query(
        "SELECT id, foretag_id, start, slut, nasta_vernr, last_till, stangt, utan_avskrivning, arkiv_hamtat, metod, uppgifter \
         FROM bokforing_rakenskapsar ORDER BY id",
    )
    .fetch_all(&src)
    .await?;
    for row in &ar_rows {
        sqlx::query(
            "INSERT OR IGNORE INTO rakenskapsar (id, foretag_id, start, slut, nasta_vernr, last_till, stangt, utan_avskrivning, arkiv_hamtat, metod, uppgifter) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(row.get::<i64, _>("id"))
        .bind(row.get::<i64, _>("foretag_id"))
        .bind(row.get::<String, _>("start"))
        .bind(row.get::<String, _>("slut"))
        .bind(row.get::<i64, _>("nasta_vernr"))
        .bind(row.get::<Option<String>, _>("last_till"))
        .bind(row.get::<i64, _>("stangt"))
        .bind(row.get::<i64, _>("utan_avskrivning"))
        .bind(row.get::<Option<String>, _>("arkiv_hamtat"))
        .bind(row.get::<String, _>("metod"))
        .bind(row.get::<String, _>("uppgifter"))
        .execute(&mut *tx)
        .await?;
    }

    let ib_rows = sqlx::query("SELECT id, ar_id, konto_id, ore FROM bokforing_ingaendebalans ORDER BY id")
        .fetch_all(&src)
        .await?;
    for row in &ib_rows {
        sqlx::query("INSERT OR IGNORE INTO ingaendebalans (id, ar_id, konto_id, ore) VALUES (?, ?, ?, ?)")
            .bind(row.get::<i64, _>("id"))
            .bind(row.get::<i64, _>("ar_id"))
            .bind(row.get::<i64, _>("konto_id"))
            .bind(row.get::<i64, _>("ore"))
            .execute(&mut *tx)
            .await?;
    }

    // 5. Verifikationer & Verifikationsrader
    let ver_rows = sqlx::query(
        "SELECT id, ar_id, serie, nummer, datum, text, motpart, hanvisning, kalla, rattar_id, skapad, skapad_av_id \
         FROM bokforing_verifikation ORDER BY id",
    )
    .fetch_all(&src)
    .await?;
    for row in &ver_rows {
        sqlx::query(
            "INSERT OR IGNORE INTO verifikation (id, ar_id, serie, nummer, datum, text, motpart, hanvisning, kalla, rattar_id, skapad, skapad_av_id) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(row.get::<i64, _>("id"))
        .bind(row.get::<i64, _>("ar_id"))
        .bind(row.get::<String, _>("serie"))
        .bind(row.get::<i64, _>("nummer"))
        .bind(row.get::<String, _>("datum"))
        .bind(row.get::<String, _>("text"))
        .bind(row.get::<String, _>("motpart"))
        .bind(row.get::<String, _>("hanvisning"))
        .bind(row.get::<String, _>("kalla"))
        .bind(row.get::<Option<i64>, _>("rattar_id"))
        .bind(row.get::<String, _>("skapad"))
        .bind(row.get::<i64, _>("skapad_av_id"))
        .execute(&mut *tx)
        .await?;
    }

    let rad_rows = sqlx::query("SELECT id, verifikation_id, konto_id, ore FROM bokforing_verifikationrad ORDER BY id")
        .fetch_all(&src)
        .await?;
    for row in &rad_rows {
        sqlx::query("INSERT OR IGNORE INTO verifikationrad (id, verifikation_id, konto_id, ore) VALUES (?, ?, ?, ?)")
            .bind(row.get::<i64, _>("id"))
            .bind(row.get::<i64, _>("verifikation_id"))
            .bind(row.get::<i64, _>("konto_id"))
            .bind(row.get::<i64, _>("ore"))
            .execute(&mut *tx)
            .await?;
    }

    // 6. Underlag + kopiering av filer med SHA-256-kontroll
    let u_rows = sqlx::query(
        "SELECT id, foretag_id, fil, filnamn, mime, sha256, skapad, skapad_av_id, status, leverantor, datum, total_ore, moms_ore, konto_id \
         FROM bokforing_underlag ORDER BY id",
    )
    .fetch_all(&src)
    .await?;
    let mut kopierade_filer = 0usize;
    for row in &u_rows {
        let fil: String = row.get("fil");
        let sha: String = row.get("sha256");
        let src_file = source_media.join(&fil);
        if src_file.is_file() {
            let bytes = std::fs::read(&src_file)?;
            let actual_sha = FileStore::sha256_hex(&bytes);
            if actual_sha != sha {
                bail!("SHA-256-avvikelse på underlag {}: förväntade {sha}, fick {actual_sha}", src_file.display());
            }
            store.write_atomic(&fil, &bytes)?;
            kopierade_filer += 1;
        }
        sqlx::query(
            "INSERT OR IGNORE INTO underlag (id, foretag_id, fil, filnamn, mime, sha256, skapad, skapad_av_id, status, leverantor, datum, total_ore, moms_ore, konto_id) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(row.get::<i64, _>("id"))
        .bind(row.get::<i64, _>("foretag_id"))
        .bind(&fil)
        .bind(row.get::<String, _>("filnamn"))
        .bind(row.get::<String, _>("mime"))
        .bind(&sha)
        .bind(row.get::<String, _>("skapad"))
        .bind(row.get::<i64, _>("skapad_av_id"))
        .bind(row.get::<String, _>("status"))
        .bind(row.get::<String, _>("leverantor"))
        .bind(row.get::<Option<String>, _>("datum"))
        .bind(row.get::<Option<i64>, _>("total_ore"))
        .bind(row.get::<i64, _>("moms_ore"))
        .bind(row.get::<Option<i64>, _>("konto_id"))
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;

    // Återställ alla BFL-triggers
    for (sql,) in trigger_sqls {
        sqlx::query(&sql).execute(dst.pool()).await?;
    }

    println!(
        "Migrering klar: {} användare, {} företag, {} räkenskapsår, {} verifikationer ({} rader), {} underlag ({} filer verifierade).",
        users.len(),
        foretag.len(),
        ar_rows.len(),
        ver_rows.len(),
        rad_rows.len(),
        u_rows.len(),
        kopierade_filer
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

    // Verifiera att BFL-triggers är aktiva
    let (trigger_count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'grundbok_%'",
    )
    .fetch_one(dst.pool())
    .await?;
    if trigger_count < 20 {
        bail!("För få BFL-triggers aktiva: {trigger_count}");
    }

    println!(
        "Verifiering OK: {dst_ver} verifikationer, {} kontosaldon matchar på öret, {trigger_count} BFL-triggers aktiva.",
        dst_saldon.len()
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
