//! Kopiering och jämförelse av tabeller mellan källdatabasen och Grundbok.
//!
//! Grundboks tabeller heter som källans, utan prefixet `bokforing_`, och har samma kolumner.
//! Planen läses därför ur de båda schemana i stället för att räkna upp varje fält. Undantagen
//! står i `UTTRYCK` och `FLYTTAS_INTE`. En tabell eller kolumn som saknar plats i Grundbok
//! stoppar migreringen, så att inget kan tappas bort i tysthet.

use std::path::Path;

use anyhow::{bail, Context, Result};
use grundbok_core::FileStore;
use sqlx::{Row, SqliteConnection};

const PREFIX: &str = "bokforing_";

/// Källkolumner som får ett annat namn eller en annan form: (tabell, källkolumn, målkolumn, uttryck).
const UTTRYCK: &[(&str, &str, &str, &str)] = &[
    ("fakturarad", "article_id", "extern_artikel_ref", "COALESCE(CAST(k.article_id AS TEXT), '')"),
    ("dokumentrad", "article_id", "extern_artikel_ref", "COALESCE(CAST(k.article_id AS TEXT), '')"),
];

/// Källkolumner som medvetet lämnas kvar: (tabell, kolumn).
const FLYTTAS_INTE: &[(&str, &str)] = &[
    // Behörighet till hemstyrning, inget som rör bokföringen
    ("foretag", "styr_hemmet"),
    // Kopplingstabellens löpnummer. Nyckeln i Grundbok är mejlet och underlaget
    ("mejl_underlag", "id"),
    // API-nycklar krypteras lokalt och flyttas inte i klartext vid migrering
    ("ai_installning", "api_nyckel"),
];

/// Kolumner som pekar på en fil i mediakatalogen: (tabell, kolumn, kolumn med SHA-256).
pub const FILKOLUMNER: &[(&str, &str, Option<&str>)] = &[
    ("underlag", "fil", Some("sha256")),
    ("underlag", "visning", None),
    ("fil", "fil", Some("sha256")),
    ("faktura", "pdf", Some("pdf_sha256")),
    ("bankimport", "fil", None),
    ("mall", "logotyp", None),
    ("mall", "brevpapper", None),
    ("mall", "faktura_logotyp", None),
    ("mall", "offert_logotyp", None),
    ("mall", "foljesedel_logotyp", None),
    ("mall", "bestallning_logotyp", None),
    ("dokument", "pdf", None),
    ("arsbokslut", "pdf", Some("pdf_sha256")),
];

/// En källtabell och hur dess kolumner förs över. Uttrycken läser från aliaset `k`.
pub struct Tabell {
    kalla: String,
    pub mal: String,
    nyckel: Vec<String>,
    kolumner: Vec<(String, String)>,
}

/// En fil som en rad i databasen hänvisar till.
pub struct Fil {
    pub rad: String,
    pub sokvag: String,
    pub sha256: Option<String>,
}

fn citera(namn: &str) -> String {
    format!("\"{}\"", namn.replace('"', "\"\""))
}

/// Kopplar in källdatabasen skrivskyddat som `kalla` på en anslutning till Grundboks databas.
pub async fn koppla_in_kalla(conn: &mut SqliteConnection, source_db: &Path) -> Result<()> {
    let hel = std::path::absolute(source_db)?;
    let text = hel.to_str().context("Sökvägen till källdatabasen är inte giltig UTF-8")?;
    let mut uri = String::from("file:");
    if cfg!(windows) {
        uri.push('/');
    }
    for b in text.bytes() {
        match b {
            b'\\' if cfg!(windows) => uri.push('/'),
            b':' if cfg!(windows) => uri.push(':'),
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => uri.push(b as char),
            _ => uri.push_str(&format!("%{b:02X}")),
        }
    }
    uri.push_str("?mode=ro");
    sqlx::query("ATTACH DATABASE ? AS kalla")
        .bind(uri)
        .execute(conn)
        .await
        .with_context(|| format!("Kunde inte läsa källdatabasen {}", source_db.display()))?;
    Ok(())
}

/// Kolumnnamn och plats i primärnyckeln (0 = ingår inte). Tomt om tabellen inte finns.
async fn kolumner(conn: &mut SqliteConnection, schema: &str, tabell: &str) -> Result<Vec<(String, i64)>> {
    Ok(sqlx::query_as("SELECT name, pk FROM pragma_table_info(?, ?) ORDER BY cid")
        .bind(tabell)
        .bind(schema)
        .fetch_all(conn)
        .await?)
}

/// Läser båda schemana och avgör vart varje källkolumn ska. Misslyckas om något saknar plats.
pub async fn planera(conn: &mut SqliteConnection) -> Result<Vec<Tabell>> {
    let kallor: Vec<(String,)> = sqlx::query_as(
        "SELECT name FROM kalla.sqlite_master WHERE type = 'table' AND substr(name, 1, 10) = 'bokforing_' ORDER BY name",
    )
    .fetch_all(&mut *conn)
    .await?;
    if !kallor.iter().any(|(n,)| n == "bokforing_verifikation") {
        bail!("Källdatabasen innehåller ingen bokföring (tabellen bokforing_verifikation saknas)");
    }

    let mut plan = vec![Tabell {
        kalla: "auth_user".into(),
        mal: "anvandare".into(),
        nyckel: vec!["id".into()],
        kolumner: [
            ("id", "k.id"),
            ("anvandarnamn", "k.username"),
            ("namn", "TRIM(k.first_name || ' ' || k.last_name)"),
            ("epost", "k.email"),
            ("aktiv", "k.is_active"),
            ("skapad", "k.date_joined"),
        ]
        .map(|(m, u)| (m.to_string(), u.to_string()))
        .to_vec(),
    }];
    let mut okanda = Vec::new();
    for (kalla,) in kallor {
        let mal = kalla[PREFIX.len()..].to_string();
        let malets = kolumner(conn, "main", &mal).await?;
        if malets.is_empty() {
            okanda.push(kalla);
            continue;
        }
        let mut kol = Vec::new();
        for (namn, _) in kolumner(conn, "kalla", &kalla).await? {
            if let Some((_, _, till, uttryck)) = UTTRYCK.iter().find(|(t, k, ..)| *t == mal && *k == namn) {
                kol.push((till.to_string(), uttryck.to_string()));
            } else if FLYTTAS_INTE.contains(&(mal.as_str(), namn.as_str())) {
                continue;
            } else if malets.iter().any(|(m, _)| *m == namn) {
                kol.push((namn.clone(), format!("k.{}", citera(&namn))));
            } else {
                okanda.push(format!("{kalla}.{namn}"));
            }
        }
        let mut nyckel: Vec<_> = malets.into_iter().filter(|(_, pk)| *pk > 0).collect();
        nyckel.sort_by_key(|(_, pk)| *pk);
        plan.push(Tabell { kalla, mal, nyckel: nyckel.into_iter().map(|(n, _)| n).collect(), kolumner: kol });
    }
    if !okanda.is_empty() {
        bail!("Källan har tabeller eller kolumner som Grundbok inte känner till: {}", okanda.join(", "));
    }
    Ok(plan)
}

/// Misslyckas om målet redan har data. ID:n flyttas oförändrade och får inte blandas med andra.
pub async fn krav_tomt_mal(conn: &mut SqliteConnection, plan: &[Tabell]) -> Result<()> {
    let mut fyllda = Vec::new();
    for t in plan.iter().filter(|t| t.mal != "konto") {
        let (finns,): (bool,) = sqlx::query_as(&format!("SELECT EXISTS (SELECT 1 FROM main.{})", citera(&t.mal)))
            .fetch_one(&mut *conn)
            .await?;
        if finns {
            fyllda.push(t.mal.as_str());
        }
    }
    if !fyllda.is_empty() {
        bail!(
            "Målet innehåller redan data ({}). Migrera till en ny, tom katalog.",
            fyllda.join(", ")
        );
    }
    Ok(())
}

/// Kopierar tabellerna inom pågående transaktion och returnerar antal rader per tabell.
pub async fn kopiera(conn: &mut SqliteConnection, plan: &[Tabell]) -> Result<Vec<(String, u64)>> {
    // Rader får hänvisa till varandra i valfri ordning. Allt kontrolleras före commit.
    sqlx::query("PRAGMA defer_foreign_keys = ON").execute(&mut *conn).await?;
    let mut antal = Vec::new();
    for t in plan {
        let till: Vec<_> = t.kolumner.iter().map(|(m, _)| citera(m)).collect();
        let fran: Vec<_> = t.kolumner.iter().map(|(_, u)| u.as_str()).collect();
        // Grundbok lägger själv in BAS-kontoplanen. Källans uppgifter om samma konto gäller.
        let krock = if t.mal == "konto" {
            let satt: Vec<_> = till.iter().map(|k| format!("{k} = excluded.{k}")).collect();
            format!(" WHERE true ON CONFLICT (nummer) DO UPDATE SET {}", satt.join(", "))
        } else {
            String::new()
        };
        let sql = format!(
            "INSERT INTO main.{} ({}) SELECT {} FROM kalla.{} k{krock}",
            citera(&t.mal),
            till.join(", "),
            fran.join(", "),
            citera(&t.kalla)
        );
        let res = sqlx::query(&sql)
            .execute(&mut *conn)
            .await
            .with_context(|| format!("Kunde inte flytta tabellen {}", t.kalla))?;
        antal.push((t.mal.clone(), res.rows_affected()));

        // Räkna vidare från källans löpnummer. Annars kan ett borttaget objekts ID återanvändas,
        // och ändringsloggens gamla rader pekar då på fel objekt.
        if t.nyckel == ["id"] {
            for sql in [
                "DELETE FROM main.sqlite_sequence WHERE name = ?1 AND EXISTS (SELECT 1 FROM kalla.sqlite_sequence WHERE name = ?2)",
                "INSERT INTO main.sqlite_sequence (name, seq) SELECT ?1, seq FROM kalla.sqlite_sequence WHERE name = ?2",
            ] {
                sqlx::query(sql).bind(&t.mal).bind(&t.kalla).execute(&mut *conn).await?;
            }
        }
    }
    let brutna: Vec<String> = sqlx::query("PRAGMA main.foreign_key_check")
        .fetch_all(&mut *conn)
        .await?
        .iter()
        .map(|r| {
            let rad: Option<i64> = r.get(1);
            format!("  {} {} hänvisar till en rad som saknas i {}",
                r.get::<String, _>(0), rad.unwrap_or_default(), r.get::<String, _>(2))
        })
        .collect();
    if !brutna.is_empty() {
        bail!("Källan har {} trasiga hänvisningar:\n{}", brutna.len(), brutna.join("\n"));
    }
    Ok(antal)
}

/// Jämför varje fält i varje rad mellan källan och målet. Returnerar antal jämförda rader.
pub async fn jamfor(conn: &mut SqliteConnection, plan: &[Tabell]) -> Result<i64> {
    let mut fel = Vec::new();
    let mut rader = 0;
    for t in plan {
        let uttryck = |kol: &String| &t.kolumner.iter().find(|(m, _)| m == kol).expect("nyckeln flyttas").1;
        let samma: Vec<_> = t.nyckel.iter().map(|n| format!("m.{} = {}", citera(n), uttryck(n))).collect();
        let olika: Vec<_> = t.kolumner.iter().map(|(m, u)| format!("m.{} IS NOT {u}", citera(m))).collect();
        let visa: Vec<_> = t.nyckel.iter().map(uttryck).cloned().collect();
        let avviker: Vec<(String,)> = sqlx::query_as(&format!(
            "SELECT CAST({} AS TEXT) FROM kalla.{} k LEFT JOIN main.{} m ON {} WHERE {} ORDER BY 1",
            visa.join(" || '/' || "),
            citera(&t.kalla),
            citera(&t.mal),
            samma.join(" AND "),
            olika.join(" OR ")
        ))
        .fetch_all(&mut *conn)
        .await?;
        if !avviker.is_empty() {
            let exempel: Vec<_> = avviker.iter().take(5).map(|(id,)| id.as_str()).collect();
            fel.push(format!("  {}: {} rader saknas eller avviker, t.ex. {}", t.mal, avviker.len(), exempel.join(", ")));
        }
        let (i_kalla, i_mal): (i64, i64) = sqlx::query_as(&format!(
            "SELECT (SELECT COUNT(*) FROM kalla.{}), (SELECT COUNT(*) FROM main.{})",
            citera(&t.kalla),
            citera(&t.mal)
        ))
        .fetch_one(&mut *conn)
        .await?;
        // Kontoplanen får ha fler konton i målet, eftersom Grundbok har sin egen BAS-kontoplan
        if t.mal != "konto" && i_mal > i_kalla {
            fel.push(format!("  {}: {} rader finns bara i målet", t.mal, i_mal - i_kalla));
        }
        rader += i_kalla;
    }
    if !fel.is_empty() {
        bail!("Målet stämmer inte med källan:\n{}", fel.join("\n"));
    }
    Ok(rader)
}

/// Alla filer som databasen hänvisar till. `prefix` är tabellernas prefix, tomt för Grundbok.
async fn lista_filer(conn: &mut SqliteConnection, prefix: &str) -> Result<Vec<Fil>> {
    let mut filer = Vec::new();
    for (tabell, kolumn, sha) in FILKOLUMNER {
        let namn = format!("{prefix}{tabell}");
        // En äldre källa kan sakna tabellen eller kolumnen. Då finns inga filer att flytta.
        if !kolumner(conn, "main", &namn).await?.iter().any(|(k, _)| k == kolumn) {
            continue;
        }
        let rader: Vec<(i64, String, Option<String>)> = sqlx::query_as(&format!(
            "SELECT id, {kolumn}, NULLIF({}, '') FROM {namn} WHERE {kolumn} <> '' ORDER BY id",
            sha.unwrap_or("''")
        ))
        .fetch_all(&mut *conn)
        .await?;
        filer.extend(rader.into_iter().map(|(id, sokvag, sha256)| Fil { rad: format!("{tabell} {id}"), sokvag, sha256 }));
    }
    Ok(filer)
}

pub async fn kallans_filer(conn: &mut SqliteConnection) -> Result<Vec<Fil>> {
    lista_filer(conn, PREFIX).await
}

/// Läser varje fil som målet hänvisar till och kontrollerar SHA-256 där summan är känd.
pub async fn kontrollera_malfiler(conn: &mut SqliteConnection, store: &FileStore) -> Result<usize> {
    let filer = lista_filer(conn, "").await?;
    let fel: Vec<String> = filer
        .iter()
        .filter_map(|f| {
            let e = store.read_verified(&f.sokvag, f.sha256.as_deref()).err()?;
            Some(format!("  {}: {e}", f.rad))
        })
        .collect();
    if !fel.is_empty() {
        bail!("{} fel på filerna i målet:\n{}", fel.len(), fel.join("\n"));
    }
    Ok(filer.len())
}
