//! Demoföretaget: innehållet, och att ingen annan katalog än demons egen kan ändras.

mod common;

use common::andra;
use std::path::Path;

use chrono::NaiveDate;
use grundbok_core::foretag::Rakenskapsar;
use grundbok_core::{bank, demo, rapporter, reskontra, Db, FileStore, Ore};
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use sqlx::Connection;

async fn skapad(idag: NaiveDate) -> (Db, i64, tempfile::TempDir) {
    let db = Db::connect_memory().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::new(dir.path()).unwrap();
    let id = demo::skapa(&db, &store, idag).await.unwrap_or_else(|e| panic!("{idag}: {e}"));
    (db, id, dir)
}

async fn antal(db: &Db, sql: &str) -> i64 {
    let (n,): (i64,) = sqlx::query_as(sql).fetch_one(db.pool()).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    n
}

/// Alla verifikationsrader i ordning, för att jämföra två demoföretag.
async fn bokforing(db: &Db) -> Vec<(String, i64, String, i64, i64)> {
    sqlx::query_as(
        "SELECT v.datum, v.nummer, v.text, r.konto_id, r.ore FROM verifikationrad r \
         JOIN verifikation v ON v.id = r.verifikation_id ORDER BY r.id",
    )
    .fetch_all(db.pool())
    .await
    .unwrap()
}

async fn kontrollera(idag: NaiveDate) {
    let (db, id, _dir) = skapad(idag).await;
    let ar: Vec<Rakenskapsar> =
        sqlx::query_as("SELECT * FROM rakenskapsar ORDER BY start").fetch_all(db.pool()).await.unwrap();
    assert_eq!(ar.iter().map(|a| a.stangt).collect::<Vec<_>>(), [true, false], "{idag}");
    for a in &ar {
        let balans = rapporter::balansrapport(&db, a).await.unwrap();
        // Årets resultat förs till eget kapital först när året avslutas
        let resultat = if a.stangt { Ore::ZERO } else { balans.beraknat_resultat };
        assert_eq!(balans.summa_tillgangar, balans.summa_ek_skulder + resultat, "{idag} {}", a.start);
        assert!(balans.summa_tillgangar.raw() > 0, "{idag}");
        let resultat = rapporter::resultatrapport(&db, a).await.unwrap();
        assert!(!resultat.kostnader.is_empty(), "{idag} {}", a.start);
    }

    let slut = idag.to_string();
    assert_eq!(antal(&db, &format!("SELECT COUNT(*) FROM verifikation WHERE datum > '{slut}'")).await, 0, "{idag}");
    let kunder = reskontra::poster(&db, id, "kund", idag).await.unwrap();
    assert!(kunder.iter().any(|p| p.dagar_forfallen > 0), "{idag}: förfallen");
    assert!(kunder.iter().any(|p| p.dagar_forfallen == 0), "{idag}: obetald men inte förfallen");
    assert_eq!(reskontra::poster(&db, id, "lev", idag).await.unwrap().len(), 1, "{idag}");
    for a in reskontra::avstamning(&db, id, idag).await.unwrap() {
        assert_eq!(a.skillnad, Ore::ZERO, "{idag} {}", a.namn);
    }
    assert_eq!(bank::lista_bankrader(&db, id, Some("ny")).await.unwrap().len(), 2, "{idag}");
    assert_eq!(bank::lista_bankrader(&db, id, Some("bokford")).await.unwrap().len(), 3, "{idag}");

    for (vad, sql) in [
        ("rättelse", "SELECT COUNT(*) FROM verifikation WHERE rattar_id IS NOT NULL"),
        ("kreditfaktura", "SELECT COUNT(*) FROM faktura WHERE krediterar_id IS NOT NULL"),
        ("avskrivning", "SELECT COUNT(*) FROM verifikation WHERE kalla = 'avskrivning'"),
        ("inventarie", "SELECT COUNT(*) FROM inventarie"),
        ("momsperiod", "SELECT COUNT(*) FROM momsperiod"),
        ("årsbokslut", "SELECT COUNT(*) FROM arsbokslut"),
        ("obokfört kvitto", "SELECT COUNT(*) FROM underlag WHERE status NOT IN ('bokford', 'obetald')"),
        ("moms 25 %", "SELECT COUNT(*) FROM fakturarad WHERE momssats = 25"),
        ("moms 12 %", "SELECT COUNT(*) FROM fakturarad WHERE momssats = 12"),
        ("moms 6 %", "SELECT COUNT(*) FROM fakturarad WHERE momssats = 6"),
    ] {
        assert!(antal(&db, sql).await > 0, "{idag}: {vad} saknas");
    }
}

#[tokio::test]
async fn demon_fungerar_i_borjan_av_aret() {
    for (m, d) in [(1, 1), (1, 3), (2, 28)] {
        kontrollera(NaiveDate::from_ymd_opt(2025, m, d).unwrap()).await;
    }
}

#[tokio::test]
async fn demon_fungerar_senare_pa_aret() {
    for (ar, m, d) in [(2024, 2, 29), (2025, 5, 12), (2025, 12, 31)] {
        kontrollera(NaiveDate::from_ymd_opt(ar, m, d).unwrap()).await;
    }
}

#[tokio::test]
async fn samma_dag_ger_samma_bokforing() {
    let idag = NaiveDate::from_ymd_opt(2025, 4, 10).unwrap();
    let (a, b) = (skapad(idag).await, skapad(idag).await);
    assert_eq!(bokforing(&a.0).await, bokforing(&b.0).await);
}

fn innehall(katalog: &Path) -> Vec<(String, Vec<u8>)> {
    let mut ut: Vec<_> = std::fs::read_dir(katalog)
        .unwrap()
        .map(|f| f.unwrap().path())
        .filter(|p| p.is_file())
        .map(|p| (p.display().to_string(), std::fs::read(&p).unwrap()))
        .collect();
    ut.sort();
    ut
}

#[tokio::test]
async fn riktig_bokforing_kan_inte_bli_demo_eller_aterstallas() {
    let dir = tempfile::tempdir().unwrap();
    let riktig = dir.path().join("riktig");
    let db = Db::connect_sqlite(riktig.join(demo::DATABASFIL)).await.unwrap();
    db.pool().close().await;
    // Stängs poolens anslutningar samtidigt blir WAL-filen kvar. En ensam anslutning flyttar över den till databasen.
    let wal = riktig.join(format!("{}-wal", demo::DATABASFIL));
    for _ in 0..200 {
        if !wal.exists() {
            break;
        }
        let ensam = SqliteConnectOptions::new().filename(riktig.join(demo::DATABASFIL));
        let mut ensam = SqliteConnection::connect_with(&ensam).await.unwrap();
        sqlx::query("SELECT COUNT(*) FROM foretag").execute(&mut ensam).await.unwrap();
        ensam.close().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(!wal.exists(), "databasen stängdes inte");
    let fore = innehall(&riktig);
    for aterstall in [false, true] {
        assert!(demo::oppna(&riktig, aterstall).await.is_err());
    }
    assert_eq!(innehall(&riktig), fore, "inget får ändras");
    assert!(!demo::ar_demokatalog(&riktig));
}

#[tokio::test]
async fn demon_bevaras_vid_omstart_och_gar_att_aterstalla() {
    let dir = tempfile::tempdir().unwrap();
    let katalog = dir.path().join("demo");
    let kunder = "SELECT COUNT(*) FROM kund";
    let (db, _) = demo::oppna(&katalog, false).await.unwrap();
    assert!(demo::ar_demokatalog(&katalog));
    let antal_fran_borjan = antal(&db, kunder).await;
    andra(&db, sqlx::query("INSERT INTO kund (foretag_id, namn, adress, ort) VALUES (1, 'Egen kund', '', '')")).await.unwrap();
    db.pool().close().await;
    std::fs::write(katalog.join("egen-anteckning.txt"), "kvar").unwrap();

    let (db, _) = demo::oppna(&katalog, false).await.unwrap();
    assert_eq!(antal(&db, kunder).await, antal_fran_borjan + 1, "ändringar finns kvar efter omstart");
    db.pool().close().await;

    let (db, _) = demo::oppna(&katalog, true).await.unwrap();
    assert_eq!(antal(&db, kunder).await, antal_fran_borjan, "återställd");
    assert!(katalog.join("egen-anteckning.txt").exists(), "bara databasen och filerna tas bort");
    db.pool().close().await;

    // Avbröts skapandet görs det om
    std::fs::write(katalog.join(demo::MARKFIL), "Skapas just nu").unwrap();
    let (db, _) = demo::oppna(&katalog, false).await.unwrap();
    assert_eq!(antal(&db, kunder).await, antal_fran_borjan);
}
