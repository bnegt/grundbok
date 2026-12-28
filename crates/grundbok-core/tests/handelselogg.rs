//! Schemat uppgraderas utan att något ändras, och varje händelse hör till rätt kommando.

use chrono::NaiveDate;
use grundbok_core::command::{execute_med_filer, Command};
use grundbok_core::loggning::{OLOGGADE, TABELLER};
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::modul::{BoxFuture, DomanHandelse, Modul, ModulRegistry};
use grundbok_core::{demo, webhooks, Actor, Bolagsform, Db, FileStore, ForetagCtx, Metod, Result};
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
    // Den första användaren skapas innan det finns någon att ange.
    // Företaget får en administratör och ett bankkonto på samma gång.
    let vantat = [("skapa_anvandare".into(), None, None, 1), ("skapa_foretag".into(), Some(ctx.id()), Some(1), 3)];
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
    let fore = tal(db.pool(), "SELECT COUNT(*) FROM handelse WHERE status = 'ok'").await;
    let fel = kor(&db, &ModulRegistry::new(), &ctx, verifikation(&[4711])).await.unwrap_err();
    assert!(fel.to_string().contains("Underlaget finns inte"), "{fel}");
    assert_eq!(tal(db.pool(), "SELECT COUNT(*) FROM verifikation").await, 0);
    assert_eq!(tal(db.pool(), "SELECT COUNT(*) FROM handelse WHERE status = 'ok'").await, fore);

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

#[tokio::test]
async fn varje_tabell_loggas_eller_ar_undantagen() {
    let (db, _) = miljo().await;
    for tabell in texter(db.pool(), "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'").await {
        let loggad = TABELLER.iter().any(|t| t.tabell == tabell);
        let undantag = OLOGGADE.iter().any(|(t, _)| *t == tabell);
        assert!(loggad != undantag, "{tabell} ska stå i antingen TABELLER eller OLOGGADE i loggning.rs");
        let sql = format!("SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND tbl_name = '{tabell}' AND name LIKE 'logg%'");
        let vantat = if loggad { 3 } else { i64::from(tabell == "verifikationrad") };
        assert_eq!(tal(db.pool(), &sql).await, vantat, "{tabell}");
    }
    // Ett felstavat undantag skulle annars inte märkas, och triggern skulle logga hemligheten
    for t in TABELLER {
        let kolumner = texter(db.pool(), &format!("SELECT name FROM pragma_table_info('{}')", t.tabell)).await;
        for k in [t.dolda, t.adresser, t.stora, t.raknare].concat() {
            assert!(kolumner.iter().any(|namn| namn == k), "{}.{k} finns inte", t.tabell);
        }
    }
}

#[tokio::test]
async fn andring_utan_handelse_stoppas() {
    let (db, ctx) = miljo().await;
    let kund = grundbok_core::faktura::skapa_kund(&db, &ctx, "Kund", "", "", "").await.unwrap();
    let ver = kor(&db, &ModulRegistry::new(), &ctx, verifikation(&[])).await.unwrap()["verifikation"]["id"].clone();
    for sql in [
        format!("UPDATE kund SET ort = 'Orten' WHERE id = {}", kund.id),
        format!("DELETE FROM kund WHERE id = {}", kund.id),
        "INSERT INTO kund (foretag_id, namn, adress, ort) VALUES (1, 'Ny', '', '')".into(),
        // Löpnumret loggas inte, men får ändå inte ändras i smyg
        "UPDATE foretag SET nasta_fakturanr = 9".into(),
        format!("INSERT INTO verifikationrad (verifikation_id, konto_id, ore) VALUES ({ver}, 1930, 1)"),
    ] {
        let fel = sqlx::query(&sql).execute(db.pool()).await.expect_err(&sql).to_string();
        assert!(fel.contains("utanför en händelse") || fel.contains("verifikation"), "{sql}: {fel}");
    }
    assert_eq!(tal(db.pool(), "SELECT COUNT(*) FROM pagaende_handelse").await, 0);
}

/// Den senaste ändringen som (slag, handling, namn, fält, klass).
async fn senaste(db: &Db) -> (String, String, String, String, String) {
    sqlx::query_as("SELECT slag, handling, namn, falt, klass FROM andring ORDER BY id DESC LIMIT 1")
        .fetch_one(db.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn loggen_visar_bara_det_som_andrats_och_hela_raden_nar_den_tas_bort() {
    let (db, ctx) = miljo().await;
    let m = ModulRegistry::new();
    let regel = |konto| json!({ "innehaller": "KAFÉ \"X\"", "riktning": "ut", "konto": konto });
    let id = kor(&db, &m, &ctx, json!({ "command": "skapa_bankregel", "payload": regel(6110) })).await.unwrap()["id"].clone();
    let mut andra = regel(6570);
    andra["regel_id"] = id.clone();
    kor(&db, &m, &ctx, json!({ "command": "andra_bankregel", "payload": andra })).await.unwrap();
    let vantat = ("Bankregel", "andrad", "KAFÉ \"X\"", r#"{"konto_id":[6110,6570]}"#, "regler");
    let l = senaste(&db).await;
    assert_eq!((&*l.0, &*l.1, &*l.2, &*l.3, &*l.4), vantat);

    // Samma uppgifter en gång till: en händelse men ingen ändring
    let fore = tal(db.pool(), "SELECT COUNT(*) FROM andring").await;
    kor(&db, &m, &ctx, json!({ "command": "andra_bankregel", "payload": andra })).await.unwrap();
    assert_eq!(tal(db.pool(), "SELECT COUNT(*) FROM andring").await, fore);

    kor(&db, &m, &ctx, json!({ "command": "ta_bort_bankregel", "payload": { "regel_id": id } })).await.unwrap();
    let l = senaste(&db).await;
    let rad: serde_json::Value = serde_json::from_str(&l.3).unwrap();
    assert_eq!(l.1, "bort");
    let hel = json!({ "id": id, "foretag_id": 1, "innehaller": "KAFÉ \"X\"", "riktning": "ut", "konto_id": 6570, "namn": "", "motpart": "", "ore": 0 });
    assert_eq!(rad, hel);
}

#[tokio::test]
async fn bara_servern_i_en_webbadress_loggas() {
    let (db, ctx) = miljo().await;
    for (url, vantat) in [
        ("https://prov.example.se", "https://prov.example.se"),
        ("https://prov.example.se:8443/HEMLIG", "https://prov.example.se:8443"),
        ("https://namn:HEM@LIG@prov.example.se/HEMLIG?a=HEMLIG", "https://prov.example.se"),
        ("https://prov.example.se?nyckel=HEMLIG/x@y", "https://prov.example.se"),
        ("http://prov.example.se#HEMLIG@z", "http://prov.example.se"),
    ] {
        webhooks::skapa(&db, &ctx, url, &["faktura.utfardad".into()], "HEMLIG").await.unwrap();
        let falt: serde_json::Value = serde_json::from_str(&senaste(&db).await.3).unwrap();
        assert_eq!(falt["url"], json!({ "server": vantat }), "{url}");
        assert_eq!(falt["hemlighet"], json!({ "dolt": true }));
        assert!(!falt.to_string().contains("HEM"), "{falt}");
    }
}

#[tokio::test]
async fn klassen_foljer_fakturan_och_foretagets_uppgifter() {
    let (db, ctx) = miljo().await;
    let m = ModulRegistry::new();
    let kund = grundbok_core::faktura::skapa_kund(&db, &ctx, "Kund", "Vägen 1", "Orten", "").await.unwrap();
    let rader = json!([{ "beskrivning": "Arbete", "antal_tusendelar": 1000, "enhet": "st", "apris_ore": 100, "momssats": 25 }]);
    let utkast = json!({ "command": "skapa_faktura_utkast", "payload": { "kund_id": kund.id, "rader": rader } });
    let f = kor(&db, &m, &ctx, utkast).await.unwrap()["id"].clone();
    const KLASS: &str = "SELECT slag || ' ' || klass FROM andring WHERE handelse_id = (SELECT MAX(id) FROM handelse) ORDER BY id";
    assert_eq!(texter(db.pool(), KLASS).await, ["Faktura fritt", "Fakturarad fritt"]);
    kor(&db, &m, &ctx, json!({ "command": "utfarda_faktura", "payload": { "faktura_id": f, "datum": "2025-01-10" } })).await.unwrap();
    assert!(texter(db.pool(), KLASS).await.contains(&"Faktura bokfort".to_string()));

    kor(&db, &m, &ctx, json!({ "command": "uppdatera_foretag", "payload": { "telefon": "000" } })).await.unwrap();
    assert_eq!(texter(db.pool(), KLASS).await, ["Foretag fritt"]);
    kor(&db, &m, &ctx, json!({ "command": "byt_momsperiod", "payload": { "momsperiod": "kvartal" } })).await.unwrap();
    assert!(texter(db.pool(), KLASS).await.contains(&"Foretag regler".to_string()));
}

/// En modul som har glömt att ange hur dess tabell loggas.
struct Glomsk;

impl Modul for Glomsk {
    fn namn(&self) -> &'static str {
        "glomsk"
    }
    fn version(&self) -> &'static str {
        "1"
    }
    fn beskrivning(&self) -> &'static str {
        ""
    }
    fn migreringar(&self) -> &'static [&'static str] {
        &["CREATE TABLE IF NOT EXISTS mod_glomsk_sak (id INTEGER PRIMARY KEY)"]
    }
    fn pa_handelse<'a>(&'a self, _: &'a Db, _: &'a ForetagCtx, _: &'a DomanHandelse) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn modul_som_inte_loggar_sin_tabell_startar_inte() {
    let (db, _) = miljo().await;
    let mut moduler = ModulRegistry::new();
    moduler.registrera(std::sync::Arc::new(Glomsk));
    let fel = moduler.init_alla(&db).await.unwrap_err().to_string();
    assert!(fel.contains("mod_glomsk_sak"), "{fel}");
}
