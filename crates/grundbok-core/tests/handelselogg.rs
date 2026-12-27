//! Schemat uppgraderas utan att något ändras, och varje händelse hör till rätt kommando.

use chrono::NaiveDate;
use grundbok_core::command::{execute_med_filer, Command};
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::modul::{BoxFuture, DomanHandelse, Modul, ModulRegistry};
use grundbok_core::{demo, Actor, Bolagsform, Db, FileStore, ForetagCtx, Metod, Result};
use serde_json::json;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::SqlitePool;

const FORSTA_SCHEMAT: &str = include_str!("../migrations/sqlite/0001_initial.sql");

async fn tal(pool: &SqlitePool, sql: &str) -> i64 {
    let (n,): (i64,) = sqlx::query_as(sql).fetch_one(pool).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    n
}

async fn texter(pool: &SqlitePool, sql: &str) -> Vec<String> {
    let rader: Vec<(String,)> = sqlx::query_as(sql).fetch_all(pool).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    rader.into_iter().map(|(t,)| t).collect()
}

async fn oppna(fil: &std::path::Path) -> SqlitePool {
    let val = SqliteConnectOptions::new().filename(fil).create_if_missing(true).foreign_keys(true);
    SqlitePoolOptions::new().max_connections(1).connect_with(val).await.unwrap()
}

/// Alla rader i en tabell, med kolumnerna från det första schemat.
async fn innehall(pool: &SqlitePool, tabell: &str, kolumner: &str) -> Vec<String> {
    texter(pool, &format!("SELECT json_array({kolumner}) FROM {tabell} ORDER BY rowid")).await
}

/// En databas med det första schemat och demoföretagets bokföring. Ger tabellerna och deras kolumner.
async fn gammal_databas(fil: &std::path::Path) -> Vec<(String, String)> {
    let dir = tempfile::tempdir().unwrap();
    let kalla = dir.path().join("demo.sqlite3");
    {
        let db = Db::connect_sqlite(&kalla).await.unwrap();
        let store = FileStore::new(dir.path().join("filer")).unwrap();
        demo::skapa(&db, &store, NaiveDate::from_ymd_opt(2025, 6, 15).unwrap()).await.unwrap();
        db.pool().close().await;
    }
    let pool = oppna(fil).await;
    sqlx::raw_sql(FORSTA_SCHEMAT).execute(&pool).await.unwrap();
    let triggers = texter(&pool, "SELECT sql FROM sqlite_master WHERE type = 'trigger'").await;
    for namn in texter(&pool, "SELECT name FROM sqlite_master WHERE type = 'trigger'").await {
        sqlx::raw_sql(&format!("DROP TRIGGER {namn}")).execute(&pool).await.unwrap();
    }
    sqlx::raw_sql(&format!("PRAGMA foreign_keys = OFF; ATTACH '{}' AS demo;", kalla.display())).execute(&pool).await.unwrap();
    let mut tabeller = Vec::new();
    for t in texter(&pool, "SELECT name FROM main.sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'").await {
        let kol = texter(&pool, &format!("SELECT name FROM pragma_table_info('{t}', 'main') ORDER BY cid")).await.join(", ");
        let villkor = if t == "handelse" || t == "andring" { "WHERE foretag_id IS NOT NULL" } else { "" };
        sqlx::raw_sql(&format!("INSERT INTO main.{t} ({kol}) SELECT {kol} FROM demo.{t} {villkor}")).execute(&pool).await.unwrap();
        tabeller.push((t, kol));
    }
    for sql in triggers {
        sqlx::raw_sql(&sql).execute(&pool).await.unwrap();
    }
    pool.close().await;
    tabeller
}

#[tokio::test]
async fn gammal_databas_uppgraderas_utan_att_nagot_andras() {
    let dir = tempfile::tempdir().unwrap();
    let fil = dir.path().join("grundbok.sqlite3");
    let tabeller = gammal_databas(&fil).await;
    let gammal = oppna(&fil).await;
    let mut fore = Vec::new();
    for (t, kol) in &tabeller {
        fore.push(innehall(&gammal, t, kol).await);
    }
    assert_eq!(tal(&gammal, "PRAGMA user_version").await, 0);
    assert!(tal(&gammal, "SELECT COUNT(*) FROM verifikation").await > 20);
    assert!(tal(&gammal, "SELECT COUNT(*) FROM andring").await > 20);
    gammal.close().await;

    // Två gånger: den andra ska inte göra något
    for _ in 0..2 {
        let db = Db::connect_sqlite(&fil).await.unwrap();
        for ((t, kol), fore) in tabeller.iter().zip(&fore) {
            assert_eq!(&innehall(db.pool(), t, kol).await, fore, "{t}");
        }
        assert!(sqlx::query("PRAGMA foreign_key_check").fetch_all(db.pool()).await.unwrap().is_empty());
        assert_eq!(texter(db.pool(), "PRAGMA integrity_check").await, ["ok"]);

        // Schemat ska bli detsamma som i en ny databas, även BFL-triggrarna
        const SCHEMA: &str = "SELECT type || ' ' || name || ' ' || COALESCE(sql, '') FROM sqlite_master ORDER BY type, name";
        let ny = Db::connect_memory().await.unwrap();
        assert_eq!(texter(db.pool(), SCHEMA).await, texter(ny.pool(), SCHEMA).await);
        assert_eq!(tal(db.pool(), "PRAGMA user_version").await, tal(ny.pool(), "PRAGMA user_version").await);
        db.pool().close().await;
    }
}

#[tokio::test]
async fn nyare_databas_oppnas_inte() {
    let dir = tempfile::tempdir().unwrap();
    let fil = dir.path().join("grundbok.sqlite3");
    let db = Db::connect_sqlite(&fil).await.unwrap();
    sqlx::raw_sql("PRAGMA user_version = 999").execute(db.pool()).await.unwrap();
    db.pool().close().await;
    let fel = Db::connect_sqlite(&fil).await.unwrap_err().to_string();
    assert!(fel.contains("999") && fel.contains("Uppgradera"), "{fel}");
    let pool = oppna(&fil).await;
    assert_eq!(tal(&pool, "PRAGMA user_version").await, 999, "databasen ska lämnas orörd");
}

async fn miljo() -> (Db, ForetagCtx) {
    let db = Db::connect_memory().await.unwrap();
    let anna = foretag::skapa_anvandare(&db, "anna", "Anna", "", "hemligt-losen").await.unwrap();
    let nytt = NyttForetag {
        namn: "Prov AB".into(),
        orgnr: "000000-0000".into(),
        form: Bolagsform::Ab,
        metod: Metod::Faktura,
        momsregistrerad: true,
        momsperiod: None,
        ar_borjar: None,
    };
    let f = foretag::skapa_foretag(&db, anna, nytt).await.unwrap();
    (db, ForetagCtx::new(f.id, Actor::new(anna, "anna", "test")))
}

async fn kor(db: &Db, moduler: &ModulRegistry, ctx: &ForetagCtx, kommando: serde_json::Value) -> Result<serde_json::Value> {
    let cmd: Command = serde_json::from_value(kommando).unwrap();
    Ok(execute_med_filer(db, None, moduler, ctx, cmd, false).await?.result)
}

#[tokio::test]
async fn anvandare_och_foretag_ger_varsin_handelse() {
    let (db, ctx) = miljo().await;
    let handelser: Vec<(String, Option<i64>, Option<i64>, i64)> = sqlx::query_as(
        "SELECT h.kommando, h.foretag_id, h.anvandare_id, COUNT(a.id) FROM handelse h \
         LEFT JOIN andring a ON a.handelse_id = h.id GROUP BY h.id ORDER BY h.id",
    )
    .fetch_all(db.pool())
    .await
    .unwrap();
    // Den första användaren skapas innan det finns någon att ange
    let vantat = [("skapa_anvandare".into(), None, None, 1), ("skapa_foretag".into(), Some(ctx.id()), Some(1), 1)];
    assert_eq!(handelser, vantat);

    // Ett upptaget namn ska inte lämna någon händelse
    assert!(foretag::skapa_anvandare(&db, "anna", "", "", "hemligt-losen").await.is_err());
    assert_eq!(tal(db.pool(), "SELECT COUNT(*) FROM handelse").await, 2);
}

fn verifikation(underlag: &[i64]) -> serde_json::Value {
    json!({ "command": "bokfor_verifikation", "payload": {
        "datum": "2025-01-10", "text": "Prov", "motpart": "Butiken", "underlag_ids": underlag,
        "rader": [{ "konto": 6110, "ore": 100 }, { "konto": 1930, "ore": -100 }],
    }})
}

#[tokio::test]
async fn verifikation_med_saknat_underlag_bokfors_inte() {
    let (db, ctx) = miljo().await;
    let fore = tal(db.pool(), "SELECT COUNT(*) FROM handelse").await;
    let fel = kor(&db, &ModulRegistry::new(), &ctx, verifikation(&[4711])).await.unwrap_err();
    assert!(fel.to_string().contains("Underlaget finns inte"), "{fel}");
    assert_eq!(tal(db.pool(), "SELECT COUNT(*) FROM verifikation").await, 0);
    assert_eq!(tal(db.pool(), "SELECT COUNT(*) FROM handelse").await, fore);

    // Numret ska inte ha förbrukats
    let svar = kor(&db, &ModulRegistry::new(), &ctx, verifikation(&[])).await.unwrap();
    assert_eq!(svar["verifikation"]["nummer"], 1);
}

/// Sparar en kund när något bokförs, i två transaktioner.
struct Kundmodul;

impl Modul for Kundmodul {
    fn namn(&self) -> &'static str {
        "prov"
    }
    fn version(&self) -> &'static str {
        "1"
    }
    fn beskrivning(&self) -> &'static str {
        ""
    }
    fn pa_handelse<'a>(&'a self, db: &'a Db, ctx: &'a ForetagCtx, _: &'a DomanHandelse) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            for namn in ["Ett", "Två"] {
                grundbok_core::faktura::skapa_kund(db, ctx, namn, "", "", "").await?;
            }
            Ok(())
        })
    }
}

#[tokio::test]
async fn modulens_andringar_pekar_pa_kommandot_som_orsakade_dem() {
    let (db, ctx) = miljo().await;
    let mut moduler = ModulRegistry::new();
    moduler.registrera(std::sync::Arc::new(Kundmodul));
    kor(&db, &moduler, &ctx, verifikation(&[])).await.unwrap();
    let handelser: Vec<(i64, String, Option<i64>)> =
        sqlx::query_as("SELECT id, kommando, orsakad_av_id FROM handelse ORDER BY id DESC LIMIT 2")
            .fetch_all(db.pool())
            .await
            .unwrap();
    let (modul, bokforing) = (&handelser[0], &handelser[1]);
    assert_eq!((bokforing.1.as_str(), bokforing.2), ("bokfor_verifikation", None));
    assert_eq!((modul.1.as_str(), modul.2), ("modul_prov", Some(bokforing.0)));
    assert_eq!(tal(db.pool(), &format!("SELECT COUNT(*) FROM andring WHERE handelse_id = {}", modul.0)).await, 2);
}

#[tokio::test]
async fn standardmallen_ar_som_databasens_och_sparas_inte_vid_lasning() {
    let (db, ctx) = miljo().await;
    let last = foretag::hamta_mall(&db, ctx.id()).await.unwrap();
    assert_eq!(tal(db.pool(), "SELECT COUNT(*) FROM mall").await, 0, "en läsning ska inte skriva");
    let mut sparad = foretag::uppdatera_mall(&db, &ctx, &Default::default()).await.unwrap();
    sparad.id = 0;
    assert_eq!(last, sparad);
}
