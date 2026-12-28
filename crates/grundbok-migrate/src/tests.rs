use std::collections::BTreeMap;

use tempfile::TempDir;

use super::*;

/// Tabeller som bara finns i Grundbok och inte har någon förlaga i källan.
const BARA_GRUNDBOK: &[&str] = &[
    "anvandare",
    "api_nyckel",
    "idempotency_post",
    "webhook",
    "extern_modul",
    "pagaende_handelse",
    "egen_anstalld",
    "egen_loneutbetalning",
    "konteringsmall",
    "periodisering",
    "periodiseringsbokning",
];
/// Kolumner som bara finns i Grundbok och får sitt standardvärde.
const NYA_KOLUMNER: &[(&str, &str)] = &[
    ("delagare", "roll"),
    ("delagare", "insats_ore"),
    ("foretag", "logg_manader"),
    ("handelse", "via"),
    ("handelse", "kommando"),
    ("handelse", "status"),
    ("handelse", "orsak"),
    ("handelse", "kalla"),
    ("handelse", "angrar_id"),
    ("handelse", "orsakad_av_id"),
    ("andring", "handelse_id"),
    ("andring", "klass"),
    ("ai_installning", "api_nyckel"),
];

/// Förväntat värde i målet, som text, för varje (tabell, kolumn).
type Facit = BTreeMap<(String, String), String>;

struct Kalla {
    dir: TempDir,
    db: PathBuf,
    media: PathBuf,
    target: PathBuf,
    facit: Facit,
}

/// Värden för kolumner med CHECK-villkor.
fn tillatet(tabell: &str, kolumn: &str) -> Option<&'static str> {
    Some(match (tabell, kolumn) {
        ("foretag", "form") => "ab",
        ("foretag" | "rakenskapsar", "metod") => "faktura",
        ("foretag", "momsperiod") => "kvartal",
        ("foretag", "ar_borjar") => "7",
        ("delagare", "plats") => "2",
        ("delagare", "slag") => "foretag",
        ("andring", "handling") => "andrad",
        ("banktransaktion", "status") => "bokford",
        ("regel", "riktning") => "ut",
        ("dokument", "slag") => "offert",
        ("arsbokslut", "slag") => "arsbokslut",
        ("forslag", "slag") => "bank",
        ("forslag", "status") => "godkant",
        ("agarskuld", "slag") => "lan",
        _ => return None,
    })
}

/// Bygger en källa ur Grundboks schema med en rad i varje tabell och ett eget värde i varje fält.
async fn kalla() -> Kalla {
    let dir = TempDir::new().unwrap();
    // Tecken som måste kodas när databasen kopplas in via en URI
    let rot = dir.path().join("käl la#1?%");
    let (db, media, target) = (rot.join("db.sqlite3"), rot.join("media"), rot.join("mål"));
    std::fs::create_dir_all(&media).unwrap();
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(SqliteConnectOptions::new().filename(&db).create_if_missing(true).foreign_keys(false))
        .await
        .unwrap();
    sqlx::raw_sql(
        "CREATE TABLE auth_user (id INTEGER PRIMARY KEY AUTOINCREMENT, password TEXT, username TEXT, first_name TEXT,
             last_name TEXT, email TEXT, is_active bool, date_joined datetime);
         INSERT INTO auth_user VALUES (1, 'pbkdf2', 'anna', 'Anna', 'Andersson', 'anna@example.se', 1, '2025-01-02 03:04:05');",
    )
    .execute(&pool)
    .await
    .unwrap();

    let mall = Db::connect_memory().await.unwrap();
    let mut facit = Facit::new();
    let mut lopnr = 100;
    for tabell in tabeller(&mall).await {
        if BARA_GRUNDBOK.contains(&tabell.as_str()) {
            continue;
        }
        let kolumner: Vec<(String, String, i64)> =
            sqlx::query_as("SELECT name, type, pk FROM pragma_table_info(?) ORDER BY cid")
                .bind(&tabell)
                .fetch_all(mall.pool())
                .await
                .unwrap();
        let fk: HashMap<String, String> = sqlx::query_as("SELECT \"from\", \"table\" FROM pragma_foreign_key_list(?)")
            .bind(&tabell)
            .fetch_all(mall.pool())
            .await
            .unwrap()
            .into_iter()
            .collect();
        let (mut def, mut varden) = (Vec::new(), Vec::new());
        for (kol, typ, pk) in kolumner {
            if NYA_KOLUMNER.contains(&(tabell.as_str(), kol.as_str())) {
                continue;
            }
            lopnr += 1;
            let filkolumn = kopiera::FILKOLUMNER.iter().find(|(t, k, _)| *t == tabell && *k == kol);
            let shakolumn = kopiera::FILKOLUMNER.iter().find(|(t, _, s)| *t == tabell && *s == Some(kol.as_str()));
            let sokvag = |k: &str| format!("bokforing/{tabell}/{k}.pdf");
            let varde = if kol == "id" {
                "1".into()
            } else if (tabell.as_str(), kol.as_str()) == ("konto", "nummer") || fk.get(&kol).is_some_and(|t| t == "konto") {
                "1930".into()
            } else if fk.contains_key(&kol) {
                "1".into()
            } else if let Some(v) = tillatet(&tabell, &kol) {
                v.into()
            } else if filkolumn.is_some() {
                let fil = media.join(sokvag(&kol));
                std::fs::create_dir_all(fil.parent().unwrap()).unwrap();
                std::fs::write(fil, sokvag(&kol)).unwrap();
                sokvag(&kol)
            } else if let Some((_, k, _)) = shakolumn {
                FileStore::sha256_hex(sokvag(k).as_bytes())
            } else if kol == "kostnad_usd" {
                "0.0123".into()
            } else if typ == "TEXT" {
                format!("{tabell}.{kol}")
            } else if typ == "REAL" {
                format!("{lopnr}.25")
            } else {
                lopnr.to_string()
            };
            // Källans namn och typer där de skiljer sig från Grundboks
            let (kallnamn, kalltyp) = match kol.as_str() {
                "extern_artikel_ref" => ("article_id", "bigint"),
                "kostnad_usd" => ("kostnad_usd", "decimal"),
                "id" => ("id", "INTEGER PRIMARY KEY AUTOINCREMENT"),
                "nummer" if pk > 0 => ("nummer", "INTEGER PRIMARY KEY"),
                k => (k, typ.as_str()),
            };
            let varde = if kol == "extern_artikel_ref" { lopnr.to_string() } else { varde };
            def.push(format!("\"{kallnamn}\" {kalltyp}"));
            varden.push(format!("'{varde}'"));
            facit.insert((tabell.clone(), kol), varde);
        }
        match tabell.as_str() {
            "foretag" => def.push("styr_hemmet bool".into()),
            "mejl_underlag" => def.push("id INTEGER PRIMARY KEY AUTOINCREMENT".into()),
            _ => {}
        }
        if def.len() > varden.len() {
            varden.push("1".into());
        }
        sqlx::raw_sql(&format!(
            "CREATE TABLE bokforing_{tabell} ({}); INSERT INTO bokforing_{tabell} VALUES ({});",
            def.join(", "),
            varden.join(", ")
        ))
        .execute(&pool)
        .await
        .unwrap();
    }
    // Motraden, så att verifikationen balanserar
    sqlx::raw_sql("INSERT INTO bokforing_verifikationrad SELECT 2, verifikation_id, konto_id, -ore FROM bokforing_verifikationrad")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
    Kalla { dir, db, media, target, facit }
}

async fn tabeller(db: &Db) -> Vec<String> {
    let rader: Vec<(String,)> = sqlx::query_as(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )
    .fetch_all(db.pool())
    .await
    .unwrap();
    rader.into_iter().map(|(n,)| n).collect()
}

impl Kalla {
    async fn kor(&self) -> Result<()> {
        run_migration(&self.db, &self.media, &self.target).await
    }

    async fn verifiera(&self) -> Result<()> {
        verify_migration(&self.db, &self.target).await
    }

    async fn sql(&self, sql: &str) {
        let pool = SqlitePoolOptions::new()
            .connect_with(SqliteConnectOptions::new().filename(&self.db).foreign_keys(false))
            .await
            .unwrap();
        sqlx::raw_sql(sql).execute(&pool).await.unwrap();
        pool.close().await;
    }

    async fn mal(&self) -> Db {
        Db::connect_sqlite(self.target.join("grundbok.sqlite3")).await.unwrap()
    }
}

async fn antal(db: &Db, sql: &str) -> i64 {
    let (n,): (i64,) = sqlx::query_as(sql).fetch_one(db.pool()).await.unwrap();
    n
}

const ANTAL_TRIGGERS: &str = "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'grundbok_%'";

#[tokio::test]
async fn alla_tabeller_falt_och_filer_flyttas() {
    let k = kalla().await;
    k.kor().await.unwrap();
    let mal = k.mal().await;

    // Facit kommer från källans värden, oberoende av koden som kopierar och jämför
    for ((tabell, kol), vantat) in &k.facit {
        let (villkor, nyckel) = match tabell.as_str() {
            "konto" => ("nummer", 1930),
            "mejl_underlag" => ("mejl_id", 1),
            _ => ("id", 1),
        };
        let (fick,): (Option<String>,) =
            sqlx::query_as(&format!("SELECT CAST(\"{kol}\" AS TEXT) FROM {tabell} WHERE {villkor} = {nyckel}"))
                .fetch_one(mal.pool())
                .await
                .unwrap_or_else(|e| panic!("{tabell}.{kol}: {e}"));
        assert_eq!(fick.as_ref(), Some(vantat), "{tabell}.{kol}");
    }
    let tabeller_i_facit: std::collections::BTreeSet<_> = k.facit.keys().map(|(t, _)| t.as_str()).collect();
    assert_eq!(tabeller_i_facit.len(), 41);

    let anvandare: (String, String, String, i64, String) =
        sqlx::query_as("SELECT anvandarnamn, namn, epost, aktiv, skapad FROM anvandare WHERE id = 1")
            .fetch_one(mal.pool())
            .await
            .unwrap();
    let vantad = ("anna", "Anna Andersson", "anna@example.se", 1, "2025-01-02 03:04:05");
    assert_eq!((&*anvandare.0, &*anvandare.1, &*anvandare.2, anvandare.3, &*anvandare.4), vantad);

    for (tabell, kol, _) in kopiera::FILKOLUMNER {
        let sokvag = format!("bokforing/{tabell}/{kol}.pdf");
        assert_eq!(std::fs::read_to_string(k.target.join("filer").join(&sokvag)).unwrap(), sokvag);
    }
    assert_eq!(antal(&mal, ANTAL_TRIGGERS).await, 27);
    k.verifiera().await.unwrap();
}

#[tokio::test]
async fn jamforelsen_upptacker_andring_i_varje_falt() {
    let k = kalla().await;
    k.kor().await.unwrap();
    let mal = k.mal().await;
    let mut conn = mal.pool().acquire().await.unwrap();
    kopiera::koppla_in_kalla(&mut conn, &k.db).await.unwrap();
    sqlx::raw_sql("PRAGMA foreign_keys = OFF; PRAGMA ignore_check_constraints = ON;").execute(&mut *conn).await.unwrap();
    for (namn, _) in schemats_triggers().await.unwrap() {
        sqlx::query(&format!("DROP TRIGGER {namn}")).execute(&mut *conn).await.unwrap();
    }
    let plan = kopiera::planera(&mut conn).await.unwrap();
    kopiera::jamfor(&mut conn, &plan).await.unwrap();

    for (tabell, kol) in k.facit.keys() {
        let villkor = if tabell == "konto" { "nummer = 1930" } else { "rowid = 1" };
        let mut tx = conn.begin().await.unwrap();
        let res = sqlx::query(&format!("UPDATE {tabell} SET \"{kol}\" = 424242 WHERE {villkor}")).execute(&mut *tx).await;
        assert_eq!(res.unwrap().rows_affected(), 1, "{tabell}.{kol}");
        let fel = kopiera::jamfor(&mut tx, &plan).await.expect_err(&format!("{tabell}.{kol} ändrades utan att märkas"));
        assert!(fel.to_string().contains(&format!("  {tabell}: ")), "{tabell}.{kol}: {fel}");
        tx.rollback().await.unwrap();
    }

    sqlx::query("INSERT INTO kund (foretag_id, namn, adress, ort) VALUES (1, 'Extra', '', '')").execute(&mut *conn).await.unwrap();
    let fel = kopiera::jamfor(&mut conn, &plan).await.unwrap_err().to_string();
    assert!(fel.contains("kund: 1 rader finns bara i målet"), "{fel}");
}

#[tokio::test]
async fn tomma_falt_flyttas_som_tomma() {
    let k = kalla().await;
    k.sql("UPDATE bokforing_fakturarad SET article_id = NULL; UPDATE bokforing_underlag SET datum = NULL, visning = '';").await;
    k.kor().await.unwrap();
    k.verifiera().await.unwrap();
    let mal = k.mal().await;
    assert_eq!(antal(&mal, "SELECT COUNT(*) FROM fakturarad WHERE extern_artikel_ref = ''").await, 1);
    assert_eq!(antal(&mal, "SELECT COUNT(*) FROM underlag WHERE datum IS NULL AND visning = ''").await, 1);
}

#[tokio::test]
async fn okand_tabell_eller_kolumn_stoppar_migreringen() {
    let k = kalla().await;
    k.sql("CREATE TABLE bokforing_nytt (id INTEGER); ALTER TABLE bokforing_kund ADD COLUMN nyfalt TEXT;").await;
    let fel = k.kor().await.unwrap_err().to_string();
    assert!(fel.contains("bokforing_nytt") && fel.contains("bokforing_kund.nyfalt"), "{fel}");
    assert_eq!(antal(&k.mal().await, "SELECT COUNT(*) FROM verifikation").await, 0);
}

#[tokio::test]
async fn trasig_hanvisning_stoppar_migreringen() {
    let k = kalla().await;
    k.sql("UPDATE bokforing_koppling SET faktura_id = 99").await;
    let fel = k.kor().await.unwrap_err().to_string();
    assert!(fel.contains("koppling 1") && fel.contains("faktura"), "{fel}");
    assert_eq!(antal(&k.mal().await, "SELECT COUNT(*) FROM koppling").await, 0);
}

#[tokio::test]
async fn mal_med_data_nekas_och_lamnas_orort() {
    let k = kalla().await;
    k.kor().await.unwrap();
    let fel = k.kor().await.unwrap_err().to_string();
    assert!(fel.contains("redan data"), "{fel}");
    k.verifiera().await.unwrap();
}

#[tokio::test]
async fn borttagna_id_ateranvands_inte() {
    let k = kalla().await;
    k.sql("UPDATE sqlite_sequence SET seq = 50 WHERE name = 'bokforing_kund'").await;
    k.kor().await.unwrap();
    let ctx = grundbok_core::ForetagCtx::new(1, grundbok_core::Actor::new(1, "anna", "test"));
    let ny = grundbok_core::faktura::skapa_kund(&k.mal().await, &ctx, "Ny", "", "", "").await.unwrap();
    assert_eq!(ny.id, 51);
}

#[tokio::test]
async fn avbruten_migrering_lamnar_malet_skyddat_och_tomt() {
    let k = kalla().await;
    k.sql("UPDATE bokforing_underlag SET sha256 = 'fel-summa'").await;
    let fel = k.kor().await.unwrap_err();
    assert!(fel.to_string().contains("SHA-256"), "{fel}");

    let mal = k.mal().await;
    assert_eq!(antal(&mal, ANTAL_TRIGGERS).await, 27);
    assert_eq!(antal(&mal, "SELECT COUNT(*) FROM verifikation").await, 0);
}

#[tokio::test]
async fn ny_korning_aterstaller_triggers_som_saknas_i_malet() {
    let k = kalla().await;
    // Ett mål som skadats av en avbruten körning med en äldre version: inga triggers kvar.
    let mal = k.mal().await;
    for (n, _) in schemats_triggers().await.unwrap() {
        sqlx::query(&format!("DROP TRIGGER {n}")).execute(mal.pool()).await.unwrap();
    }
    assert_eq!(antal(&mal, ANTAL_TRIGGERS).await, 0);

    k.kor().await.unwrap();

    assert_eq!(antal(&mal, ANTAL_TRIGGERS).await, 27);
    let andring = sqlx::query("UPDATE verifikation SET text = 'x'").execute(mal.pool()).await;
    assert!(andring.unwrap_err().to_string().contains("kan inte ändras"));
    k.verifiera().await.unwrap();
}

#[tokio::test]
async fn verify_nekar_om_en_enda_trigger_saknas_eller_avviker() {
    let k = kalla().await;
    k.kor().await.unwrap();
    let mal = k.mal().await;
    // Samma anslutning hela vägen: en annan i poolen kan ha kvar det gamla schemat i minnet.
    let mut conn = mal.pool().acquire().await.unwrap();

    sqlx::query("DROP TRIGGER grundbok_ver_ej_radera").execute(&mut *conn).await.unwrap();
    let fel = k.verifiera().await.unwrap_err();
    assert!(fel.to_string().contains("grundbok_ver_ej_radera"), "{fel}");

    // Rätt namn men utan verkan ska inte heller godkännas.
    sqlx::query("CREATE TRIGGER grundbok_ver_ej_radera BEFORE DELETE ON verifikation BEGIN SELECT 1; END")
        .execute(&mut *conn)
        .await
        .unwrap();
    assert!(k.verifiera().await.is_err());
}

#[tokio::test]
async fn run_avbryts_och_raknar_upp_alla_filer_som_saknas() {
    let k = kalla().await;
    for fil in ["underlag/fil.pdf", "arsbokslut/pdf.pdf"] {
        std::fs::remove_file(k.media.join("bokforing").join(fil)).unwrap();
    }
    let fel = k.kor().await.unwrap_err().to_string();
    assert!(fel.contains("underlag/fil.pdf") && fel.contains("arsbokslut/pdf.pdf"), "{fel}");
    assert!(!fel.contains("faktura/pdf.pdf"), "{fel}");
    assert!(!k.target.exists(), "målet ska inte röras när filer saknas");
}

#[tokio::test]
async fn verify_nekar_om_en_fil_i_malet_saknas_eller_andrats() {
    let k = kalla().await;
    k.kor().await.unwrap();
    let fil = k.target.join("filer/bokforing/underlag/fil.pdf");

    std::fs::write(&fil, b"annat").unwrap();
    let fel = k.verifiera().await.unwrap_err().to_string();
    assert!(fel.contains("Kontrollsumman") && fel.contains("underlag/fil.pdf"), "{fel}");

    std::fs::remove_file(&fil).unwrap();
    let fel = k.verifiera().await.unwrap_err().to_string();
    assert!(fel.contains("saknas") && fel.contains("underlag/fil.pdf"), "{fel}");
}

#[tokio::test]
async fn kallan_andras_aldrig() {
    let k = kalla().await;
    let fore = std::fs::read(&k.db).unwrap();
    k.kor().await.unwrap();
    k.verifiera().await.unwrap();
    assert!(std::fs::read(&k.db).unwrap() == fore);
    assert!(k.dir.path().exists());
}
