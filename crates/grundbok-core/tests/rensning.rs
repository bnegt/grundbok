//! Försök som inte gick igenom, taket för dem, och rensningen av gamla värden.

use grundbok_core::command::{execute, Command};
use grundbok_core::foretag::{self, NyttForetag};
use grundbok_core::handelselogg::{self, Forsok, HandelseFilter};
use grundbok_core::modul::ModulRegistry;
use grundbok_core::{Actor, Bolagsform, Db, ForetagCtx, Metod};
use serde_json::{json, Value};

async fn miljo() -> (Db, ForetagCtx) {
    let db = Db::connect_memory().await.unwrap();
    let anna = foretag::skapa_anvandare(&db, "anna", "Anna", "", "ett-langt-losenord").await.unwrap();
    let nytt = NyttForetag {
        namn: "Prov".into(),
        orgnr: "000000-0000".into(),
        form: Bolagsform::Enskild,
        metod: Metod::Kontant,
        momsregistrerad: true,
        momsperiod: Some("ar".into()),
        ar_borjar: Some(1),
    };
    let f = foretag::skapa_foretag(&db, anna, nytt).await.unwrap();
    (db, ForetagCtx::new(f.id, Actor::new(anna, "anna", "test")))
}

async fn kor(db: &Db, ctx: &ForetagCtx, kommando: &str, uppgifter: Value, prov: bool) -> Result<Option<i64>, String> {
    let cmd: Command = serde_json::from_value(json!({ "command": kommando, "payload": uppgifter })).unwrap();
    execute(db, &ModulRegistry::new(), ctx, cmd, prov).await.map(|r| r.handelse_id).map_err(|e| e.to_string())
}

async fn tal(db: &Db, sql: &str) -> i64 {
    let (n,): (i64,) = sqlx::query_as(sql).fetch_one(db.pool()).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    n
}

fn obalans() -> Value {
    json!({ "datum": "2025-03-01", "text": "Fel", "motpart": "Butik", "rader": [{ "konto": 6110, "ore": 100 }] })
}

#[tokio::test]
async fn nekade_kommandon_loggas_men_inte_provkorningar() {
    let (db, ctx) = miljo().await;
    let fel = kor(&db, &ctx, "bokfor_verifikation", obalans(), false).await.unwrap_err();
    kor(&db, &ctx, "bokfor_verifikation", obalans(), true).await.unwrap_err();
    let f = HandelseFilter { status: Some("nekad".into()), ..HandelseFilter::default() };
    let rader = handelselogg::lista(&db, Some(ctx.id()), &f).await.unwrap();
    assert_eq!(rader.len(), 1);
    assert_eq!((rader[0].kommando.as_str(), &rader[0].orsak), ("bokfor_verifikation", &fel));
    assert_eq!(rader[0].anvandarnamn.as_deref(), Some("anna"));
    let detalj = handelselogg::hamta(&db, &ctx, rader[0].id).await.unwrap();
    assert_eq!(detalj.angra["mojligt"], json!(false));
    assert_eq!(tal(&db, "SELECT COUNT(*) FROM verifikation").await, 0);
}

#[tokio::test]
async fn taket_haller_och_syns_i_loggen() {
    let (db, ctx) = miljo().await;
    // Kan gå över ett minutskifte. Då börjar minuten om, men aldrig mer än en gång
    let start = tal(&db, "SELECT CAST(strftime('%s', 'now') AS INTEGER) / 60").await;
    for _ in 0..60 {
        let f = Forsok { kommando: "GET /", kalla: "192.0.2.1", ..Forsok::default() };
        handelselogg::nekades(&db, f, "Ogiltig nyckel").await;
    }
    let minuter = 1 + tal(&db, "SELECT CAST(strftime('%s', 'now') AS INTEGER) / 60").await - start;
    let antal = tal(&db, "SELECT COUNT(*) FROM handelse WHERE status = 'nekad'").await;
    let tak = tal(&db, "SELECT COUNT(*) FROM handelse WHERE orsak LIKE 'Taket%'").await;
    assert!(antal >= 21 && antal <= 21 * minuter, "{antal} på {minuter} minuter");
    assert!((1..=minuter).contains(&tak));
    // Okända kan inte fylla företagets egen logg
    kor(&db, &ctx, "bokfor_verifikation", obalans(), false).await.unwrap_err();
    assert_eq!(tal(&db, "SELECT COUNT(*) FROM handelse WHERE status = 'nekad' AND foretag_id = 1").await, 1);
}

#[tokio::test]
async fn dygnets_tak_haller() {
    let (db, _) = miljo().await;
    // Tidigare i dag, men inte den här minuten
    let sql = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 500) \
               INSERT INTO handelse (status, tid) SELECT 'nekad', strftime('%Y-%m-%dT', 'now') || '00:00:00.000Z' FROM n";
    sqlx::query(sql).execute(db.pool()).await.unwrap();
    for _ in 0..5 {
        handelselogg::nekades(&db, Forsok { kommando: "GET /", ..Forsok::default() }, "Ogiltig nyckel").await;
    }
    assert_eq!(tal(&db, "SELECT COUNT(*) FROM handelse WHERE status = 'nekad'").await, 501);
    assert_eq!(tal(&db, "SELECT COUNT(*) FROM handelse WHERE orsak LIKE 'Taket på 500%'").await, 1);
}

/// Lägger in en gammal loggrad av varje klass och ett gammalt anrop från en okänd.
async fn gamla_rader(db: &Db, manader: i64) {
    for klass in ["fritt", "regler", "bokfort"] {
        sqlx::query(
            "INSERT INTO andring (handelse_id, foretag_id, tid, slag, objekt, handling, namn, falt, klass) VALUES \
             (1, 1, strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-' || ? || ' months'), 'Kund', 77, 'bort', 'Gammal', '{\"ort\":\"X\"}', ?)",
        )
        .bind(manader)
        .bind(klass)
        .execute(db.pool())
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO handelse (status, kommando, kalla, tid) \
         VALUES ('nekad', 'GET /', '192.0.2.1', strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-' || ? || ' months'))",
    )
    .bind(manader)
    .execute(db.pool())
    .await
    .unwrap();
}

const TOMDA: &str = "SELECT COUNT(*) FROM andring WHERE objekt = 77 AND falt = '{}' AND namn = ''";

#[tokio::test]
async fn bara_gamla_varden_utanfor_bokforingen_rensas() {
    let (db, ctx) = miljo().await;
    kor(&db, &ctx, "skapa_kund", json!({ "namn": "Ny kund", "adress": "", "ort": "" }), false).await.unwrap();
    gamla_rader(&db, 13).await;
    let rader = tal(&db, "SELECT COUNT(*) FROM andring").await;

    assert_eq!(handelselogg::rensa(&db).await.unwrap(), 2);
    assert_eq!(tal(&db, TOMDA).await, 1);
    assert_eq!(tal(&db, &format!("{TOMDA} AND klass = 'fritt' AND handling = 'bort'")).await, 1);
    assert_eq!(tal(&db, "SELECT COUNT(*) FROM andring").await, rader, "vem, vad och när står kvar");
    assert_eq!(tal(&db, "SELECT COUNT(*) FROM andring WHERE slag = 'Kund' AND namn = 'Ny kund'").await, 1);
    assert_eq!(tal(&db, "SELECT COUNT(*) FROM handelse WHERE kalla <> ''").await, 0);
    assert_eq!(tal(&db, "SELECT COUNT(*) FROM handelse WHERE kommando = 'rensa_logg'").await, 2);
    // Andra gången finns inget att göra, och då blir det ingen händelse
    assert_eq!(handelselogg::rensa(&db).await.unwrap(), 0);
    assert_eq!(tal(&db, "SELECT COUNT(*) FROM handelse WHERE kommando = 'rensa_logg'").await, 2);
}

#[tokio::test]
async fn foretaget_valjer_tiden_och_noll_ar_for_alltid() {
    let (db, ctx) = miljo().await;
    gamla_rader(&db, 13).await;
    let h = kor(&db, &ctx, "uppdatera_foretag", json!({ "logg_manader": 0 }), false).await.unwrap().unwrap();
    handelselogg::rensa(&db).await.unwrap();
    assert_eq!(tal(&db, TOMDA).await, 0);
    assert!(sqlx::query("UPDATE andring SET falt = '{}', namn = '' WHERE objekt = 77").execute(db.pool()).await.is_err());

    kor(&db, &ctx, "angra_handelse", json!({ "handelse_id": h }), false).await.unwrap();
    assert_eq!(tal(&db, "SELECT logg_manader FROM foretag").await, 12);
    handelselogg::rensa(&db).await.unwrap();
    assert_eq!(tal(&db, TOMDA).await, 1);
    assert!(kor(&db, &ctx, "uppdatera_foretag", json!({ "logg_manader": -1 }), false).await.is_err());
}

#[tokio::test]
async fn databasen_slapper_bara_igenom_just_rensningen() {
    let (db, ctx) = miljo().await;
    kor(&db, &ctx, "skapa_kund", json!({ "namn": "Ny kund", "adress": "", "ort": "" }), false).await.unwrap();
    gamla_rader(&db, 13).await;
    for sql in [
        // för nytt
        "UPDATE andring SET falt = '{}', namn = '' WHERE slag = 'Kund' AND objekt <> 77",
        // bokföringens historik
        "UPDATE andring SET falt = '{}', namn = '' WHERE objekt = 77 AND klass = 'regler'",
        "UPDATE andring SET falt = '{}', namn = '' WHERE objekt = 77 AND klass = 'bokfort'",
        // något annat än att tömma
        "UPDATE andring SET falt = '{\"ort\":\"Y\"}', namn = '' WHERE objekt = 77 AND klass = 'fritt'",
        "UPDATE andring SET falt = '{}', namn = '', anvandare_id = 1 WHERE objekt = 77 AND klass = 'fritt'",
        "UPDATE andring SET klass = 'fritt' WHERE objekt = 77 AND klass = 'bokfort'",
        "DELETE FROM andring WHERE objekt = 77",
        "UPDATE handelse SET orsak = 'x'",
        "INSERT INTO handelse (status, foretag_id, tid) VALUES ('nekad', 1, '2001-01-01'); DELETE FROM handelse WHERE tid = '2001-01-01'",
        "INSERT INTO handelse (status) VALUES ('nekad'); DELETE FROM handelse WHERE status = 'nekad' AND tid > '2025'",
        "INSERT INTO handelse (tid) VALUES ('2001-01-02'); DELETE FROM handelse WHERE tid = '2001-01-02'",
    ] {
        let fel = sqlx::raw_sql(sql).execute(db.pool()).await.map(|r| r.rows_affected());
        assert!(fel.as_ref().is_err_and(|e| e.to_string().contains("kan inte ändras")), "{sql}: {fel:?}");
    }
}

#[tokio::test]
async fn rensade_varden_kan_inte_angras() {
    let (db, ctx) = miljo().await;
    let h = kor(&db, &ctx, "skapa_kund", json!({ "namn": "Kund", "adress": "", "ort": "" }), false).await.unwrap().unwrap();
    // En gammal ändring av kunden, som redan är rensad
    let gammal = sqlx::query("INSERT INTO handelse (foretag_id, anvandare_id, kommando) VALUES (1, 1, 'uppdatera_kund')")
        .execute(db.pool())
        .await
        .unwrap()
        .last_insert_rowid();
    sqlx::query("INSERT INTO andring (handelse_id, foretag_id, slag, objekt, handling, falt, klass) VALUES (?, 1, 'Kund', 1, 'andrad', '{}', 'fritt')")
        .bind(gammal)
        .execute(db.pool())
        .await
        .unwrap();
    let d = handelselogg::hamta(&db, &ctx, gammal).await.unwrap();
    assert_eq!(d.angra["mojligt"], json!(false));
    assert!(d.angra["orsak"].as_str().unwrap().contains("finns kvar i loggen"), "{}", d.angra);
    assert!(h < gammal);
}

#[tokio::test]
async fn en_posts_historik_och_filter() {
    let (db, ctx) = miljo().await;
    let ny = kor(&db, &ctx, "skapa_kund", json!({ "namn": "Ett", "adress": "", "ort": "" }), false).await.unwrap().unwrap();
    kor(&db, &ctx, "skapa_kund", json!({ "namn": "Två", "adress": "", "ort": "" }), false).await.unwrap();
    let andrad = kor(&db, &ctx, "uppdatera_kund", json!({ "kund_id": 1, "ort": "Orten" }), false).await.unwrap().unwrap();
    let id = async |f: HandelseFilter| -> Vec<i64> {
        handelselogg::lista(&db, Some(ctx.id()), &f).await.unwrap().into_iter().map(|h| h.id).collect()
    };
    let tom = HandelseFilter::default;
    assert_eq!(id(HandelseFilter { slag: Some("Kund".into()), objekt: Some(1), ..tom() }).await, [andrad, ny]);
    assert_eq!(id(HandelseFilter { kommando: Some("uppdatera_kund".into()), ..tom() }).await, [andrad]);
    assert_eq!(id(HandelseFilter { limit: Some(1), offset: Some(2), ..tom() }).await, [ny]);
    let idag = chrono::Utc::now().date_naive();
    assert!(id(HandelseFilter { fran: Some(idag - chrono::Days::new(1)), till: Some(idag + chrono::Days::new(1)), ..tom() }).await.contains(&ny));
    assert!(id(HandelseFilter { till: Some(idag - chrono::Days::new(2)), ..tom() }).await.is_empty());
    assert!(id(HandelseFilter { anvandare_id: Some(99), ..tom() }).await.is_empty());
    assert!(handelselogg::lista(&db, Some(ctx.id()), &HandelseFilter { objekt: Some(1), ..tom() }).await.is_err());

    let d = handelselogg::hamta(&db, &ctx, andrad).await.unwrap();
    assert_eq!((d.antal_andringar, d.andringar.len(), &d.angra["mojligt"]), (1, 1, &json!(true)));
}

#[tokio::test]
async fn bilagor_och_foljesedlar_skyddas_av_triggers_och_rensas_inte() {
    let (db, ctx) = miljo().await;
    let dir = tempfile::tempdir().unwrap();
    let store = grundbok_core::FileStore::new(dir.path()).unwrap();

    // 1. Bilaga: klassas som `regler` och skyddas av BFL-trigger mot DELETE
    let u = grundbok_core::underlag::spara(&db, &store, &ctx, "avtal.pdf", "application/pdf", b"%PDF-1.4 a")
        .await
        .unwrap();
    kor(&db, &ctx, "markera_bilaga", json!({ "underlag_id": u.id }), false).await.unwrap();
    let (klass,): (String,) =
        sqlx::query_as("SELECT klass FROM andring WHERE slag = 'Underlag' AND objekt = ? ORDER BY id DESC LIMIT 1")
            .bind(u.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(klass, "regler");
    let del_u = sqlx::query("DELETE FROM underlag WHERE id = ?").bind(u.id).execute(db.pool()).await;
    assert!(del_u.unwrap_err().to_string().contains("BFL:"));

    // 2. Utfärdad följesedel: klassas som `regler` och skyddas av BFL-trigger mot DELETE
    kor(&db, &ctx, "skapa_kund", json!({ "namn": "Kund", "adress": "", "ort": "" }), false).await.unwrap();
    let rad = json!([{ "beskrivning": "Vara", "antal_tusendelar": 1000, "enhet": "st", "apris_ore": 100_000, "momssats": 25 }]);
    kor(&db, &ctx, "skapa_dokument", json!({ "slag": "foljesedel", "kund_id": 1, "datum": "2025-05-01", "rader": rad }), false)
        .await
        .unwrap();
    let (dok_id,): (i64,) = sqlx::query_as("SELECT id FROM dokument LIMIT 1").fetch_one(db.pool()).await.unwrap();
    let (dok_klass,): (String,) =
        sqlx::query_as("SELECT klass FROM andring WHERE slag = 'Dokument' AND objekt = ? ORDER BY id DESC LIMIT 1")
            .bind(dok_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(dok_klass, "regler");
    let del_d = sqlx::query("DELETE FROM dokument WHERE id = ?").bind(dok_id).execute(db.pool()).await;
    assert!(del_d.unwrap_err().to_string().contains("BFL:"));
}
