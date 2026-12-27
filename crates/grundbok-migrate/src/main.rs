//! Engångsmigrering från en äldre Django/SQLite-databas (`db.sqlite3`) + mediakatalog till Grundbok.
//!
//! Öppnar alltid källdatabasen skrivskyddat (`read_only(true)`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use grundbok_core::{Db, FileStore};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Row, SqliteConnection};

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

/// Misslyckas med en lista över alla underlag vars fil inte finns i mediakatalogen.
async fn kontrollera_kallfiler(src: &sqlx::SqlitePool, source_media: &Path) -> Result<()> {
    let underlag: Vec<(i64, String)> = sqlx::query_as("SELECT id, fil FROM bokforing_underlag ORDER BY id")
        .fetch_all(src)
        .await?;
    let saknas: Vec<String> = underlag
        .iter()
        .filter(|(_, fil)| !source_media.join(fil).is_file())
        .map(|(id, fil)| format!("  underlag {id}: {fil}"))
        .collect();
    if !saknas.is_empty() {
        bail!(
            "{} underlag saknar sin fil i {}:\n{}",
            saknas.len(),
            source_media.display(),
            saknas.join("\n")
        );
    }
    Ok(())
}

/// Kontrollerar att källans alla underlag finns i målet och att varje fil i målet har rätt SHA-256.
async fn kontrollera_malfiler(src: &sqlx::SqlitePool, dst: &Db, store: &FileStore) -> Result<usize> {
    let kallans: Vec<(i64, String, String)> =
        sqlx::query_as("SELECT id, fil, sha256 FROM bokforing_underlag ORDER BY id")
            .fetch_all(src)
            .await?;
    let malets: Vec<(i64, String, String)> = sqlx::query_as("SELECT id, fil, sha256 FROM underlag ORDER BY id")
        .fetch_all(dst.pool())
        .await?;
    let finns: HashSet<_> = malets.iter().collect();
    let mut fel: Vec<String> = kallans
        .iter()
        .filter(|u| !finns.contains(u))
        .map(|(id, fil, _)| format!("  underlag {id}: {fil} har inte flyttats eller avviker från källan"))
        .collect();
    for (id, fil, sha256) in &malets {
        if let Err(e) = store.read_verified(fil, Some(sha256)) {
            fel.push(format!("  underlag {id}: {e}"));
        }
    }
    if !fel.is_empty() {
        bail!("{} fel på underlagens filer:\n{}", fel.len(), fel.join("\n"));
    }
    Ok(malets.len())
}

async fn run_migration(source_db: &Path, source_media: &Path, target: &Path) -> Result<()> {
    let src = open_source_ro(source_db).await?;
    // Före allt annat, så att målet inte ens skapas om något kvitto saknas
    kontrollera_kallfiler(&src, source_media).await?;
    std::fs::create_dir_all(target)?;
    let dst = Db::connect_sqlite(target.join("grundbok.sqlite3")).await?;
    let store = FileStore::new(target.join("filer"))?;

    let triggers = schemats_triggers().await?;

    // Skyddet tas bort, importen görs och skyddet återställs i samma transaktion. Avbryts
    // körningen rullas allt tillbaka, så att målet aldrig blir kvar utan BFL-triggers.
    let mut tx = dst.begin_write().await?;
    for (namn, _) in &triggers {
        sqlx::query(&format!("DROP TRIGGER IF EXISTS {namn}"))
            .execute(&mut *tx)
            .await?;
    }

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
        let bytes = std::fs::read(&src_file)
            .with_context(|| format!("Kunde inte läsa underlaget {}", src_file.display()))?;
        let actual_sha = FileStore::sha256_hex(&bytes);
        if actual_sha != sha {
            bail!("SHA-256-avvikelse på underlag {}: förväntade {sha}, fick {actual_sha}", src_file.display());
        }
        store.write_atomic(&fil, &bytes)?;
        kopierade_filer += 1;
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

    // Återställ alla BFL-triggers från schemat innan något sparas
    for (_, sql) in &triggers {
        sqlx::query(sql).execute(&mut *tx).await?;
    }
    kontrollera_triggers(&mut tx, &triggers).await?;
    tx.commit().await?;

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

    // Läs varje underlagsfil i målet och jämför SHA-256
    let store = FileStore::new(target.join("filer"))?;
    let filer = kontrollera_malfiler(&src, &dst, &store).await?;

    // Verifiera att BFL-triggers är aktiva
    let triggers = schemats_triggers().await?;
    let mut conn = dst.pool().acquire().await?;
    kontrollera_triggers(&mut conn, &triggers).await?;

    println!(
        "Verifiering OK: {dst_ver} verifikationer, {} kontosaldon matchar på öret, {filer} underlagsfiler har rätt SHA-256, {} BFL-triggers aktiva.",
        dst_saldon.len(),
        triggers.len()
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
mod tests {
    use super::*;
    use tempfile::TempDir;

    const KVITTO: &[u8] = b"kvitto";

    /// Källdatabas med ett företag, en verifikation och ett underlag, plus mediakatalog.
    async fn kalla(dir: &TempDir, sha256: &str) -> (PathBuf, PathBuf) {
        let db = dir.path().join("db.sqlite3");
        let media = dir.path().join("media");
        std::fs::create_dir_all(&media).unwrap();
        std::fs::write(media.join("kvitto.pdf"), KVITTO).unwrap();
        let pool = SqlitePoolOptions::new()
            .connect_with(SqliteConnectOptions::new().filename(&db).create_if_missing(true))
            .await
            .unwrap();
        sqlx::raw_sql(
            "CREATE TABLE auth_user (id INTEGER, username TEXT, first_name TEXT, last_name TEXT, email TEXT, is_active INTEGER);
             INSERT INTO auth_user VALUES (1, 'anna', 'Anna', 'Andersson', 'anna@example.se', 1);
             CREATE TABLE bokforing_foretag (id INTEGER, form TEXT, metod TEXT, ar_borjar INTEGER, namn TEXT, orgnr TEXT,
                 momsregnr TEXT, adress TEXT, postnr TEXT, ort TEXT, epost TEXT, telefon TEXT, bankgiro TEXT, plusgiro TEXT,
                 swish TEXT, iban TEXT, f_skatt INTEGER, momsregistrerad INTEGER, momsperiod TEXT, betalningsvillkor INTEGER,
                 nasta_fakturanr INTEGER, verksamhet TEXT, arkivplats TEXT, ovriga_bokforingar TEXT);
             INSERT INTO bokforing_foretag VALUES (1, 'enskild', 'kontant', 1, 'Exempel', '', '', '', '', '', '', '', '', '',
                 '', '', 1, 1, 'ar', 30, 1, '', '', '');
             CREATE TABLE bokforing_konto (nummer INTEGER, namn TEXT, momskod TEXT, kategori TEXT, aktiv INTEGER, egen INTEGER);
             CREATE TABLE bokforing_rakenskapsar (id INTEGER, foretag_id INTEGER, start TEXT, slut TEXT, nasta_vernr INTEGER,
                 last_till TEXT, stangt INTEGER, utan_avskrivning INTEGER, arkiv_hamtat TEXT, metod TEXT, uppgifter TEXT);
             INSERT INTO bokforing_rakenskapsar VALUES (1, 1, '2026-01-01', '2026-12-31', 2, NULL, 0, 0, NULL, 'kontant', '{}');
             CREATE TABLE bokforing_ingaendebalans (id INTEGER, ar_id INTEGER, konto_id INTEGER, ore INTEGER);
             CREATE TABLE bokforing_verifikation (id INTEGER, ar_id INTEGER, serie TEXT, nummer INTEGER, datum TEXT, text TEXT,
                 motpart TEXT, hanvisning TEXT, kalla TEXT, rattar_id INTEGER, skapad TEXT, skapad_av_id INTEGER);
             INSERT INTO bokforing_verifikation VALUES (1, 1, 'A', 1, '2026-03-10', 'Material', 'Butiken', '', 'manuell', NULL,
                 '2026-03-10T12:00:00Z', 1);
             CREATE TABLE bokforing_verifikationrad (id INTEGER, verifikation_id INTEGER, konto_id INTEGER, ore INTEGER);
             INSERT INTO bokforing_verifikationrad VALUES (1, 1, 6110, 10000), (2, 1, 1930, -10000);
             CREATE TABLE bokforing_underlag (id INTEGER, foretag_id INTEGER, fil TEXT, filnamn TEXT, mime TEXT, sha256 TEXT,
                 skapad TEXT, skapad_av_id INTEGER, status TEXT, leverantor TEXT, datum TEXT, total_ore INTEGER,
                 moms_ore INTEGER, konto_id INTEGER);",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO bokforing_underlag VALUES (1, 1, 'kvitto.pdf', 'kvitto.pdf', 'application/pdf', ?, \
             '2026-03-10T12:00:00Z', 1, 'ny', 'Butiken', NULL, NULL, 0, NULL)",
        )
        .bind(sha256)
        .execute(&pool)
        .await
        .unwrap();
        pool.close().await;
        (db, media)
    }

    async fn oppna_mal(target: &Path) -> Db {
        Db::connect_sqlite(target.join("grundbok.sqlite3")).await.unwrap()
    }

    async fn antal(db: &Db, sql: &str) -> i64 {
        let (n,): (i64,) = sqlx::query_as(sql).fetch_one(db.pool()).await.unwrap();
        n
    }

    const ANTAL_TRIGGERS: &str = "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'grundbok_%'";

    #[tokio::test]
    async fn avbruten_migrering_lamnar_malet_skyddat_och_tomt() {
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("mal");
        let (db, media) = kalla(&dir, "fel-summa").await;

        let fel = run_migration(&db, &media, &target).await.unwrap_err();
        assert!(fel.to_string().contains("SHA-256"), "{fel}");

        let mal = oppna_mal(&target).await;
        assert_eq!(antal(&mal, ANTAL_TRIGGERS).await, 23);
        assert_eq!(antal(&mal, "SELECT COUNT(*) FROM verifikation").await, 0);
    }

    #[tokio::test]
    async fn ny_korning_aterstaller_triggers_som_saknas_i_malet() {
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("mal");
        let (db, media) = kalla(&dir, &FileStore::sha256_hex(KVITTO)).await;

        // Ett mål som skadats av en avbruten körning med en äldre version: inga triggers kvar.
        let mal = oppna_mal(&target).await;
        let namn: Vec<(String,)> = sqlx::query_as("SELECT name FROM sqlite_master WHERE type = 'trigger'")
            .fetch_all(mal.pool())
            .await
            .unwrap();
        for (n,) in namn {
            sqlx::query(&format!("DROP TRIGGER {n}")).execute(mal.pool()).await.unwrap();
        }
        assert_eq!(antal(&mal, ANTAL_TRIGGERS).await, 0);

        run_migration(&db, &media, &target).await.unwrap();

        assert_eq!(antal(&mal, ANTAL_TRIGGERS).await, 23);
        assert_eq!(antal(&mal, "SELECT COUNT(*) FROM verifikation").await, 1);
        let andring = sqlx::query("UPDATE verifikation SET text = 'x'").execute(mal.pool()).await;
        assert!(andring.unwrap_err().to_string().contains("kan inte ändras"));
        verify_migration(&db, &target).await.unwrap();
    }

    #[tokio::test]
    async fn verify_nekar_om_en_enda_trigger_saknas_eller_avviker() {
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("mal");
        let (db, media) = kalla(&dir, &FileStore::sha256_hex(KVITTO)).await;
        run_migration(&db, &media, &target).await.unwrap();
        let mal = oppna_mal(&target).await;
        // Samma anslutning hela vägen: en annan i poolen kan ha kvar det gamla schemat i minnet.
        let mut conn = mal.pool().acquire().await.unwrap();

        sqlx::query("DROP TRIGGER grundbok_ver_ej_radera").execute(&mut *conn).await.unwrap();
        let fel = verify_migration(&db, &target).await.unwrap_err();
        assert!(fel.to_string().contains("grundbok_ver_ej_radera"), "{fel}");

        // Rätt namn men utan verkan ska inte heller godkännas.
        sqlx::query("CREATE TRIGGER grundbok_ver_ej_radera BEFORE DELETE ON verifikation BEGIN SELECT 1; END")
            .execute(&mut *conn)
            .await
            .unwrap();
        assert!(verify_migration(&db, &target).await.is_err());
    }

    #[tokio::test]
    async fn run_avbryts_och_raknar_upp_alla_filer_som_saknas() {
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("mal");
        let (db, media) = kalla(&dir, &FileStore::sha256_hex(KVITTO)).await;
        let pool = SqlitePoolOptions::new()
            .connect_with(SqliteConnectOptions::new().filename(&db))
            .await
            .unwrap();
        for id in [2, 3] {
            sqlx::query(
                "INSERT INTO bokforing_underlag SELECT ?, foretag_id, 'borta' || ? || '.pdf', filnamn, mime, 'x' || ?, \
                 skapad, skapad_av_id, status, leverantor, datum, total_ore, moms_ore, konto_id FROM bokforing_underlag WHERE id = 1",
            )
            .bind(id)
            .bind(id)
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        }
        pool.close().await;

        let fel = run_migration(&db, &media, &target).await.unwrap_err().to_string();
        assert!(fel.contains("borta2.pdf") && fel.contains("borta3.pdf"), "{fel}");
        assert!(!fel.contains("kvitto.pdf"), "{fel}");
        assert!(!target.exists(), "målet ska inte röras när filer saknas");
    }

    #[tokio::test]
    async fn verify_nekar_om_en_fil_i_malet_saknas_eller_andrats() {
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("mal");
        let (db, media) = kalla(&dir, &FileStore::sha256_hex(KVITTO)).await;
        run_migration(&db, &media, &target).await.unwrap();
        verify_migration(&db, &target).await.unwrap();
        let fil = target.join("filer/kvitto.pdf");

        std::fs::write(&fil, b"annat").unwrap();
        let fel = verify_migration(&db, &target).await.unwrap_err().to_string();
        assert!(fel.contains("Kontrollsumman") && fel.contains("kvitto.pdf"), "{fel}");

        std::fs::remove_file(&fil).unwrap();
        let fel = verify_migration(&db, &target).await.unwrap_err().to_string();
        assert!(fel.contains("saknas") && fel.contains("kvitto.pdf"), "{fel}");
    }

    #[tokio::test]
    async fn verify_nekar_om_ett_underlag_inte_flyttats() {
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("mal");
        let (db, media) = kalla(&dir, &FileStore::sha256_hex(KVITTO)).await;
        run_migration(&db, &media, &target).await.unwrap();
        let mal = oppna_mal(&target).await;
        sqlx::query("DELETE FROM underlag").execute(mal.pool()).await.unwrap();

        let fel = verify_migration(&db, &target).await.unwrap_err().to_string();
        assert!(fel.contains("kvitto.pdf"), "{fel}");
    }
}
