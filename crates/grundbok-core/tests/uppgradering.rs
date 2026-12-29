//! Tester för säker databasuppgradering (#369):
//! - Alla släppta versioner (0.1.0, 0.1.1, 0.1.2 och 0.1.3) uppgraderas till senaste schema
//! - Kontrollerad säkerhetskopia inkl. WAL-innehåll och utan AI-nycklar i klartext
//! - Ingen kopia -> ingen uppgradering (databasen orörd)
//! - Avbruten migrering eller förändrad bokföring rullar tillbaka allt
//! - Två program som startar samtidigt krockar inte
//! - Ny databas och demo skapar ingen onödig kopia

use std::path::{Path, PathBuf};

use grundbok_core::db::Db;
use grundbok_core::nyckelskydd::Nyckelskydd;
use grundbok_core::uppgradering::BokforingsAvtryck;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use tempfile::tempdir;

fn fixture_sokvag(namn: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/uppgradering")
        .join(namn)
}

fn hitta_kopior(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("grundbok-fore-uppgradering-") && n.ends_with(".sqlite3"))
        })
        .collect()
}

async fn las_avtryck_fran_fil(path: &Path) -> BokforingsAvtryck {
    let opts = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(false);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let avtryck = BokforingsAvtryck::las(&mut conn).await.unwrap();
    drop(conn);
    pool.close().await;
    avtryck
}

#[tokio::test]
async fn uppgraderar_alla_slappta_versioner_med_kopia_och_oforandrad_bokforing() {
    let mal_version = Db::aktuell_schemaversion();
    for (tag, forvantad_fran) in [
        ("v0.1.0", 4_usize),
        ("v0.1.1", 6_usize),
        ("v0.1.2", 8_usize),
        ("v0.1.3", 13_usize),
    ] {
        let dir = tempdir().unwrap();
        let db_fil = dir.path().join("grundbok.sqlite3");
        std::fs::copy(fixture_sokvag(&format!("{tag}.sqlite3")), &db_fil).unwrap();

        let avtryck_fore = las_avtryck_fran_fil(&db_fil).await;
        assert_eq!(avtryck_fore.antal_verifikationer, 4, "{tag}: antal verifikationer före");
        assert_eq!(avtryck_fore.stangda_ar, vec![(1, 1), (2, 0)], "{tag}: stängda år före");

        let db = Db::connect_sqlite_med_nyckel(&db_fil, Nyckelskydd::slumpad())
            .await
            .unwrap_or_else(|e| panic!("uppgradering av {tag} misslyckades: {e}"));

        let (efter_version,): (i64,) = sqlx::query_as("PRAGMA user_version")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(efter_version as usize, mal_version, "{tag}: slutversion");

        let mut conn = db.pool().acquire().await.unwrap();
        let avtryck_efter = BokforingsAvtryck::las(&mut conn).await.unwrap();
        drop(conn);
        assert_eq!(avtryck_fore, avtryck_efter, "{tag}: bokföring ska vara oförändrad");

        // Kontrollera att faktura, underlag och momsperiod finns kvar
        let (fakturor,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM faktura")
            .fetch_one(db.pool())
            .await
            .unwrap();
        let (underlag,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM underlag")
            .fetch_one(db.pool())
            .await
            .unwrap();
        let (moms,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM momsperiod")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!((fakturor, underlag, moms), (1, 1, 1), "{tag}: stödtabeller kvar");

        let kopior = hitta_kopior(dir.path());
        if forvantad_fran < mal_version {
            assert_eq!(kopior.len(), 1, "{tag}: exakt en säkerhetskopia ska finnas");
            let notis = db
                .uppgraderingsnotis()
                .unwrap_or_else(|| panic!("{tag}: uppgraderingsnotis saknas"));
            assert_eq!(notis.fran_version, forvantad_fran);
            assert_eq!(notis.till_version, mal_version);
            assert!(Path::new(&notis.kopia_sokvag).exists());

            // Kopian ska klara PRAGMA integrity_check
            let kopia_avtryck = las_avtryck_fran_fil(&kopior[0]).await;
            assert_eq!(kopia_avtryck, avtryck_fore, "{tag}: kopian ska ha samma bokföring");

            // För v0.1.2: kopian får INTE innehålla AI-nyckeln i klartext någonstans i filen!
            if tag == "v0.1.2" {
                let ra_bytes = std::fs::read(&kopior[0]).unwrap();
                let hemlig = b"sk-test-klartext-nyckel-369";
                assert!(
                    !ra_bytes.windows(hemlig.len()).any(|w| w == hemlig),
                    "Säkerhetskopian innehöll AI-nyckel i klartext!"
                );
            }

            // Kvittering tar bort notisen
            db.kvittera_uppgraderingsnotis();
            assert!(db.uppgraderingsnotis().is_none());
        } else {
            assert!(kopior.is_empty(), "{tag}: ingen kopia behövs när databasen redan är uppdaterad");
            assert!(db.uppgraderingsnotis().is_none());
        }
    }
}

#[tokio::test]
async fn kopian_innehaller_data_som_bara_ligger_i_wal_filen() {
    let dir = tempdir().unwrap();
    let db_fil = dir.path().join("grundbok.sqlite3");
    std::fs::copy(fixture_sokvag("v0.1.2.sqlite3"), &db_fil).unwrap();

    // Skriv en extra verifikation i WAL-läge med autocheckpoint avstängt så att datan ligger i -wal.
    let opts = SqliteConnectOptions::new()
        .filename(&db_fil)
        .journal_mode(SqliteJournalMode::Wal);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .unwrap();
    sqlx::query("PRAGMA wal_autocheckpoint = 0")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO verifikation (id, ar_id, serie, nummer, datum, text, motpart, kalla, skapad_av_id) \
         VALUES (5, 2, 'A', 3, '2025-04-01', 'Bara i WAL', 'WAL AB', 'manuell', 1)",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO verifikationrad (verifikation_id, konto_id, ore) VALUES (5, 1930, 10000), (5, 3001, -10000)")
        .execute(&pool)
        .await
        .unwrap();
    // Stäng inte med checkpoint – släpp poolen först efter uppgradering eller direkt med WAL-fil kvar
    let db = Db::connect_sqlite_med_nyckel(&db_fil, Nyckelskydd::slumpad())
        .await
        .unwrap();
    let kopior = hitta_kopior(dir.path());
    assert_eq!(kopior.len(), 1);
    let kopia_avtryck = las_avtryck_fran_fil(&kopior[0]).await;
    assert_eq!(
        kopia_avtryck.antal_verifikationer, 5,
        "Säkerhetskopian måste innehålla verifikationen som låg i WAL-filen"
    );
    drop(db);
    pool.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn ingen_kopia_ingen_uppgradering() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    let db_fil = dir.path().join("grundbok.sqlite3");
    std::fs::copy(fixture_sokvag("v0.1.2.sqlite3"), &db_fil).unwrap();

    // Gör katalogen skrivskyddad så att säkerhetskopian inte kan skapas.
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o555)).unwrap();

    let res = Db::connect_sqlite_med_nyckel(&db_fil, Nyckelskydd::slumpad()).await;
    // Återställ rättigheter innan assertions så tempdir alltid kan städas upp.
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();

    assert!(res.is_err(), "Uppgraderingen måste nekas när kopian inte kan skapas");

    // Originaldatabasen ska fortfarande vara på schemaversion 8.
    let opts = SqliteConnectOptions::new()
        .filename(&db_fil)
        .create_if_missing(false);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .unwrap();
    let (v,): (i64,) = sqlx::query_as("PRAGMA user_version")
        .fetch_one(&pool)
        .await
        .unwrap();
    pool.close().await;
    assert_eq!(v, 8, "Databasen ska vara orörd på version 8");
}

#[tokio::test]
async fn avbruten_migrering_och_andrad_bokforing_rullar_tillbaka_allt() {
    // 1. Migrering som misslyckas halvvägs
    let dir1 = tempdir().unwrap();
    let db_fil1 = dir1.path().join("grundbok.sqlite3");
    std::fs::copy(fixture_sokvag("v0.1.3.sqlite3"), &db_fil1).unwrap();
    let db1 = Db::connect_sqlite_med_nyckel(&db_fil1, Nyckelskydd::slumpad())
        .await
        .unwrap();
    let avtryck_fore = las_avtryck_fran_fil(&db_fil1).await;

    let mut trasiga: Vec<&str> = vec![""; Db::aktuell_schemaversion()];
    trasiga.push("CREATE TABLE prov_halvvags (id INTEGER PRIMARY KEY);");
    trasiga.push("OGILTIG SQL SOM AVBRYTER MIGRERINGEN;");
    let err1 = db1.uppgradera_schema_med(&trasiga).await;
    assert!(err1.is_err());

    let (v1,): (i64,) = sqlx::query_as("PRAGMA user_version")
        .fetch_one(db1.pool())
        .await
        .unwrap();
    assert_eq!(v1 as usize, Db::aktuell_schemaversion());
    let (tabell_finns,): (bool,) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'prov_halvvags')",
    )
    .fetch_one(db1.pool())
    .await
    .unwrap();
    assert!(!tabell_finns, "Halvvägs skapad tabell ska ha rullats tillbaka");

    // 2. Migrering som går igenom i SQL men ändrar bokföringen -> fångas av BokforingsAvtryck och rullas tillbaka!
    let mut smygande: Vec<&str> = vec![""; Db::aktuell_schemaversion()];
    smygande.push(
        "DROP TRIGGER IF EXISTS bfl_verifikationrad_u; \
         UPDATE verifikationrad SET ore = ore + 100 WHERE id = 1;",
    );
    let err2 = db1.uppgradera_schema_med(&smygande).await;
    assert!(err2.is_err(), "Bokföringskontrollen ska stoppa en migrering som ändrar belopp");

    let mut conn = db1.pool().acquire().await.unwrap();
    let avtryck_efter = BokforingsAvtryck::las(&mut conn).await.unwrap();
    drop(conn);
    assert_eq!(avtryck_fore, avtryck_efter, "Allt ska vara oförändrat efter tillbakarullning");
}

#[tokio::test]
async fn tva_program_som_startar_samtidigt_krockar_inte() {
    let dir = tempdir().unwrap();
    let db_fil = dir.path().join("grundbok.sqlite3");
    std::fs::copy(fixture_sokvag("v0.1.2.sqlite3"), &db_fil).unwrap();

    let p1 = db_fil.clone();
    let p2 = db_fil.clone();
    let (r1, r2) = tokio::join!(
        Db::connect_sqlite_med_nyckel(p1, Nyckelskydd::slumpad()),
        Db::connect_sqlite_med_nyckel(p2, Nyckelskydd::slumpad()),
    );

    let db1 = r1.expect("första processen ska lyckas");
    let db2 = r2.expect("andra processen ska lyckas");

    let (v1,): (i64,) = sqlx::query_as("PRAGMA user_version")
        .fetch_one(db1.pool())
        .await
        .unwrap();
    let (v2,): (i64,) = sqlx::query_as("PRAGMA user_version")
        .fetch_one(db2.pool())
        .await
        .unwrap();
    assert_eq!(v1 as usize, Db::aktuell_schemaversion());
    assert_eq!(v2 as usize, Db::aktuell_schemaversion());

    // Bara den vinnande processens säkerhetskopia ska ligga kvar.
    let kopior = hitta_kopior(dir.path());
    assert_eq!(kopior.len(), 1);
}

#[tokio::test]
async fn ny_databas_och_demo_skapar_ingen_kopia() {
    let dir = tempdir().unwrap();
    let ny_fil = dir.path().join("grundbok.sqlite3");
    let db = Db::connect_sqlite_med_nyckel(&ny_fil, Nyckelskydd::slumpad())
        .await
        .unwrap();
    assert!(hitta_kopior(dir.path()).is_empty());
    assert!(db.uppgraderingsnotis().is_none());

    // Demokatalog: även en äldre databas i en demokatalog ska inte skapa någon kopia.
    let demo_dir = tempdir().unwrap();
    std::fs::write(demo_dir.path().join(grundbok_core::demo::MARKFIL), b"").unwrap();
    let demo_fil = demo_dir.path().join("grundbok.sqlite3");
    std::fs::copy(fixture_sokvag("v0.1.2.sqlite3"), &demo_fil).unwrap();
    let demo_db = Db::connect_sqlite_med_nyckel(&demo_fil, Nyckelskydd::slumpad())
        .await
        .unwrap();
    assert!(hitta_kopior(demo_dir.path()).is_empty());
    assert!(demo_db.uppgraderingsnotis().is_none());
}
