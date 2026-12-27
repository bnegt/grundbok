//! Bankimport (CSV och inklistrad text), standardregler, matchning och bankavstämning.

use std::collections::hash_map::Entry;
use std::collections::HashMap;

use chrono::NaiveDate;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::FromRow;

use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::filstore::FileStore;
use crate::foretag::Rakenskapsar;
use crate::tjanst::{self, NyRad, NyVerifikation, VerifikationMedRader};
use crate::types::{Fel, Ore, Result};

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Banktransaktion {
    pub id: i64,
    pub imp_id: i64,
    pub datum: String,
    pub text: String,
    pub ore: i64,
    pub saldo_ore: Option<i64>,
    pub nyckel: String,
    pub status: String,
    pub verifikation_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Regel {
    pub id: i64,
    pub foretag_id: i64,
    pub innehaller: String,
    pub riktning: String,
    pub konto_id: i64,
    pub namn: String,
    pub motpart: String,
    pub ore: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Avstamning {
    pub id: i64,
    pub foretag_id: i64,
    pub ar_id: i64,
    pub konto_id: i64,
    pub datum: String,
    pub bank_ore: i64,
    pub bokfort_ore: i64,
    pub forklaring: String,
    pub skapad: String,
    pub skapad_av_id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImporteradRad {
    pub datum: NaiveDate,
    pub text: String,
    pub ore: Ore,
    pub saldo_ore: Option<Ore>,
}

/// `forekomst` är radens ordning bland helt lika rader, så att två lika köp samma dag blir två rader.
fn radnyckel(foretag_id: i64, konto: u16, r: &ImporteradRad, forekomst: i64) -> String {
    let mut h = Sha256::new();
    h.update(format!(
        "v2:{foretag_id}:{konto}:{}:{}:{}:{forekomst}",
        r.datum.format("%Y-%m-%d"),
        r.text.trim().to_lowercase(),
        r.ore.raw()
    ));
    hex::encode(h.finalize())
}

/// Tolkar en bank-CSV med valfri avgränsare (`;` eller `,`) och angivna kolumnindex.
pub fn tolka_csv(
    data: &[u8],
    delimiter: u8,
    datum_col: usize,
    text_col: usize,
    belopp_col: usize,
    saldo_col: Option<usize>,
) -> Result<Vec<ImporteradRad>> {
    let mut rdr = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .from_reader(data);
    let mut rader = Vec::new();
    for (idx, rec) in rdr.records().enumerate() {
        let rec = rec.map_err(|e| Fel::regel(format!("Rad {} i filen: {e}", idx + 2)))?;
        let d_raw = rec.get(datum_col).unwrap_or("").trim();
        let t_raw = rec.get(text_col).unwrap_or("").trim();
        let b_raw = rec.get(belopp_col).unwrap_or("").trim();
        if d_raw.is_empty() && b_raw.is_empty() {
            continue;
        }
        let datum = NaiveDate::parse_from_str(d_raw, "%Y-%m-%d")
            .map_err(|_| Fel::regel(format!("Rad {}: ogiltigt datum '{d_raw}'", idx + 2)))?;
        let ore = Ore::parse_kr(b_raw)?;
        let saldo_ore = match saldo_col.and_then(|c| rec.get(c)).map(str::trim) {
            Some(s) if !s.is_empty() => Some(Ore::parse_kr(s)?),
            _ => None,
        };
        rader.push(ImporteradRad {
            datum,
            text: t_raw.to_string(),
            ore,
            saldo_ore,
        });
    }
    Ok(rader)
}

/// Tolkar inklistrad banktext (tabb-separerade rader `ÅÅÅÅ-MM-DD \t Text \t Belopp [\t Saldo]`).
pub fn tolka_klistrad(text: &str) -> Result<Vec<ImporteradRad>> {
    // Mellanslag skiljer tusental men aldrig tabb, annars blir "Faktura 2 <tabb> 125,00" till 2 125,00
    let re = Regex::new(r"^(\d{4}-\d{2}-\d{2})\s+(.+?)\s+([-−+]?\d[\d\p{Zs}]*[,.]\d{2})(?:\s+([-−+]?\d[\d\p{Zs}]*[,.]\d{2}))?$")
        .expect("giltigt regex");
    let mut ut = Vec::new();
    for line in text.lines() {
        let l = line.trim();
        if let Some(cap) = re.captures(l) {
            let datum = NaiveDate::parse_from_str(&cap[1], "%Y-%m-%d")
                .map_err(|_| Fel::regel(format!("Ogiltigt datum: {}", &cap[1])))?;
            let beskrivning = cap[2].trim().to_string();
            let ore = Ore::parse_kr(&cap[3])?;
            let saldo_ore = cap.get(4).map(|m| Ore::parse_kr(m.as_str())).transpose()?;
            ut.push(ImporteradRad {
                datum,
                text: beskrivning,
                ore,
                saldo_ore,
            });
        }
    }
    if ut.is_empty() {
        return Err(Fel::regel("Hittade inga giltiga bankrader i den inklistrade texten"));
    }
    Ok(ut)
}

/// Sparar importerade bankrader i databasen med dubblettskydd på `nyckel`.
#[allow(clippy::too_many_arguments)]
pub async fn spara_bankimport(
    db: &Db,
    store: &FileStore,
    ctx: &ForetagCtx,
    filnamn: &str,
    konto: u16,
    raw_data: &[u8],
    rader: &[ImporteradRad],
    inklistrad: bool,
) -> Result<(i64, usize, usize)> {
    let sha = FileStore::sha256_hex(raw_data);
    let rel = format!(
        "{}/bank/{}_{}",
        ctx.id(),
        &sha[..12],
        FileStore::sanitize_filename(filnamn)
    );
    let sparad = store.write_atomic(&rel, raw_data)?;

    let mut tx = db.begin_write().await?;
    let imp_res = sqlx::query(
        "INSERT INTO bankimport (foretag_id, fil, filnamn, konto_id, klar, inklistrad, skapad_av_id) \
         VALUES (?, ?, ?, ?, 1, ?, ?)",
    )
    .bind(ctx.id())
    .bind(&sparad.rel_path)
    .bind(filnamn)
    .bind(i64::from(konto))
    .bind(i64::from(inklistrad))
    .bind(ctx.actor.user_id)
    .execute(&mut *tx)
    .await?;
    let imp_id = imp_res.last_insert_rowid();

    let mut nya = 0usize;
    let mut dubb = 0usize;
    // Samma rad i en annan fil är en dubblett, även om filen börjar på ett annat datum
    let mut sedda: HashMap<(NaiveDate, String, i64), (i64, i64)> = HashMap::new();
    for r in rader {
        let datum = r.datum.format("%Y-%m-%d").to_string();
        let text = r.text.trim().to_lowercase();
        let lika = match sedda.entry((r.datum, text.clone(), r.ore.raw())) {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) => {
                let fanns: Vec<(String,)> = sqlx::query_as(
                    "SELECT t.text FROM banktransaktion t JOIN bankimport i ON i.id = t.imp_id \
                     WHERE i.foretag_id = ? AND i.konto_id = ? AND t.datum = ? AND t.ore = ?",
                )
                .bind(ctx.id())
                .bind(i64::from(konto))
                .bind(&datum)
                .bind(r.ore.raw())
                .fetch_all(&mut *tx)
                .await?;
                let antal = fanns.iter().filter(|(t,)| t.trim().to_lowercase() == text).count();
                e.insert((antal as i64, 0))
            }
        };
        lika.1 += 1;
        if lika.1 <= lika.0 {
            dubb += 1;
            continue;
        }
        let nyckel = radnyckel(ctx.id(), konto, r, lika.1);
        let res = sqlx::query(
            "INSERT OR IGNORE INTO banktransaktion (imp_id, datum, text, ore, saldo_ore, nyckel, status) \
             VALUES (?, ?, ?, ?, ?, ?, 'ny')",
        )
        .bind(imp_id)
        .bind(&datum)
        .bind(&r.text)
        .bind(r.ore.raw())
        .bind(r.saldo_ore.map(|o| o.raw()))
        .bind(&nyckel)
        .execute(&mut *tx)
        .await?;
        if res.rows_affected() > 0 {
            nya += 1;
        } else {
            dubb += 1;
        }
    }

    sqlx::query("UPDATE bankimport SET antal_nya = ?, antal_dubbletter = ? WHERE id = ?")
        .bind(nya as i64)
        .bind(dubb as i64)
        .bind(imp_id)
        .execute(&mut *tx)
        .await?;
    let falt = serde_json::json!({ "konto": konto, "sha256": sha, "nya": nya, "dubbletter": dubb });
    Db::logga_andring(&mut tx, ctx, "Bankimport", imp_id, "ny", filnamn, &falt).await?;
    tx.commit().await?;
    Ok((imp_id, nya, dubb))
}

/// Listar bankrader för ett företag (valfritt filtrerat på status: `"ny"`, `"bokford"`, `"ignorerad"`).
pub async fn lista_bankrader(
    db: &Db,
    foretag_id: i64,
    status: Option<&str>,
) -> Result<Vec<Banktransaktion>> {
    let rows: Vec<Banktransaktion> = if let Some(st) = status {
        sqlx::query_as(
            "SELECT t.* FROM banktransaktion t \
             JOIN bankimport i ON i.id = t.imp_id \
             WHERE i.foretag_id = ? AND t.status = ? \
             ORDER BY t.datum DESC, t.id DESC",
        )
        .bind(foretag_id)
        .bind(st)
        .fetch_all(db.pool())
        .await?
    } else {
        sqlx::query_as(
            "SELECT t.* FROM banktransaktion t \
             JOIN bankimport i ON i.id = t.imp_id \
             WHERE i.foretag_id = ? \
             ORDER BY t.datum DESC, t.id DESC",
        )
        .bind(foretag_id)
        .fetch_all(db.pool())
        .await?
    };
    Ok(rows)
}

/// Bokför en bankrad mot ett motkonto.
pub async fn bokfor_bankrad(
    db: &Db,
    ctx: &ForetagCtx,
    bankrad_id: i64,
    motkonto: u16,
    text: Option<&str>,
    motpart: &str,
) -> Result<VerifikationMedRader> {
    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_write().await?;

    let rad: Banktransaktion = sqlx::query_as(
        "SELECT t.* FROM banktransaktion t \
         JOIN bankimport i ON i.id = t.imp_id \
         WHERE t.id = ? AND i.foretag_id = ?",
    )
    .bind(bankrad_id)
    .bind(ctx.id())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| Fel::saknas("Bankraden finns inte"))?;
    let (bankkonto_id,): (i64,) = sqlx::query_as("SELECT konto_id FROM bankimport WHERE id = ?")
        .bind(rad.imp_id)
        .fetch_one(&mut *tx)
        .await?;

    if rad.status != "ny" {
        return Err(Fel::konflikt("Bankraden är redan hanterad"));
    }
    let datum = NaiveDate::parse_from_str(&rad.datum, "%Y-%m-%d")
        .map_err(|_| Fel::regel("Ogiltigt bankdatum"))?;
    let ver = tjanst::bokfor_tx(
        &mut tx,
        &konton,
        ctx,
        &NyVerifikation {
            datum,
            text: text.unwrap_or(&rad.text).to_string(),
            motpart: motpart.to_string(),
            hanvisning: format!("Bankrad #{}", rad.id),
            kalla: "bank".to_string(),
            rader: vec![
                NyRad {
                    konto: bankkonto_id as u16,
                    ore: Ore(rad.ore),
                },
                NyRad {
                    konto: motkonto,
                    ore: Ore(-rad.ore),
                },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await?;

    sqlx::query("UPDATE banktransaktion SET status = 'bokford', verifikation_id = ? WHERE id = ?")
        .bind(ver.verifikation.id)
        .bind(rad.id)
        .execute(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok(ver)
}

/// Kopplar en bankrad till en verifikation som redan är bokförd, till exempel en betalning som registrerats för hand eller
/// den andra sidan av en överföring mellan egna konton.
pub async fn koppla_bankrad(
    db: &Db,
    ctx: &ForetagCtx,
    bankrad_id: i64,
    verifikation_id: i64,
) -> Result<Banktransaktion> {
    let mut tx = db.begin_write().await?;
    let rad: Banktransaktion = sqlx::query_as(
        "SELECT t.* FROM banktransaktion t JOIN bankimport i ON i.id = t.imp_id WHERE t.id = ? AND i.foretag_id = ?",
    )
    .bind(bankrad_id)
    .bind(ctx.id())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| Fel::saknas("Bankraden finns inte"))?;
    if rad.status != "ny" {
        return Err(Fel::konflikt("Bankraden är redan hanterad"));
    }
    let (konto,): (i64,) = sqlx::query_as("SELECT konto_id FROM bankimport WHERE id = ?")
        .bind(rad.imp_id)
        .fetch_one(&mut *tx)
        .await?;
    let (rattad,): (bool,) = sqlx::query_as(
        "SELECT v.rattar_id IS NOT NULL OR EXISTS (SELECT 1 FROM verifikation x WHERE x.rattar_id = v.id) \
         FROM verifikation v JOIN rakenskapsar a ON a.id = v.ar_id WHERE v.id = ? AND a.foretag_id = ?",
    )
    .bind(verifikation_id)
    .bind(ctx.id())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| Fel::saknas("Verifikationen finns inte"))?;
    if rattad {
        return Err(Fel::regel("Verifikationen är rättad eller en rättelse"));
    }
    let (pa_kontot,): (i64,) =
        sqlx::query_as("SELECT COALESCE(SUM(ore), 0) FROM verifikationrad WHERE verifikation_id = ? AND konto_id = ?")
            .bind(verifikation_id)
            .bind(konto)
            .fetch_one(&mut *tx)
            .await?;
    if pa_kontot != rad.ore {
        return Err(Fel::regel(format!(
            "Bankraden är på {} kr men verifikationen har {} kr på konto {konto}",
            Ore(rad.ore).kr(),
            Ore(pa_kontot).kr()
        )));
    }
    let (upptagen,): (bool,) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM banktransaktion t JOIN bankimport i ON i.id = t.imp_id \
         WHERE t.verifikation_id = ? AND i.konto_id = ?)",
    )
    .bind(verifikation_id)
    .bind(konto)
    .fetch_one(&mut *tx)
    .await?;
    if upptagen {
        return Err(Fel::konflikt("Verifikationen hör redan till en annan bankrad"));
    }
    let uppd: Banktransaktion =
        sqlx::query_as("UPDATE banktransaktion SET status = 'bokford', verifikation_id = ? WHERE id = ? RETURNING *")
            .bind(verifikation_id)
            .bind(rad.id)
            .fetch_one(&mut *tx)
            .await?;
    Db::logga_andring(
        &mut tx,
        ctx,
        "Banktransaktion",
        uppd.id,
        "andrad",
        &uppd.text,
        &serde_json::json!({ "status": ["ny", "bokford"], "verifikation_id": [null, verifikation_id] }),
    )
    .await?;
    tx.commit().await?;
    Ok(uppd)
}

/// Markerar en ohantrad bankrad som överhoppad (`ignorerad`).
pub async fn ignorera_bankrad(
    db: &Db,
    ctx: &ForetagCtx,
    bankrad_id: i64,
) -> Result<Banktransaktion> {
    let mut tx = db.begin_write().await?;
    let rad: Banktransaktion = sqlx::query_as(
        "SELECT t.* FROM banktransaktion t \
         JOIN bankimport i ON i.id = t.imp_id \
         WHERE t.id = ? AND i.foretag_id = ?",
    )
    .bind(bankrad_id)
    .bind(ctx.id())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| Fel::saknas("Bankraden finns inte"))?;

    if rad.status != "ny" {
        return Err(Fel::konflikt(
            "Endast ohantrade bankrader (status 'ny') kan hoppas över",
        ));
    }
    sqlx::query("UPDATE banktransaktion SET status = 'ignorerad' WHERE id = ?")
        .bind(rad.id)
        .execute(&mut *tx)
        .await?;
    let uppd: Banktransaktion = sqlx::query_as("SELECT * FROM banktransaktion WHERE id = ?")
        .bind(rad.id)
        .fetch_one(&mut *tx)
        .await?;
    Db::logga_andring(
        &mut tx,
        ctx,
        "Banktransaktion",
        uppd.id,
        "andrad",
        &uppd.text,
        &serde_json::json!({ "status": ["ny", "ignorerad"] }),
    )
    .await?;
    tx.commit().await?;
    Ok(uppd)
}

/// Tar tillbaka en överhoppad bankrad (`ignorerad` -> `ny`).
pub async fn aterstall_bankrad(
    db: &Db,
    ctx: &ForetagCtx,
    bankrad_id: i64,
) -> Result<Banktransaktion> {
    let mut tx = db.begin_write().await?;
    let rad: Banktransaktion = sqlx::query_as(
        "SELECT t.* FROM banktransaktion t \
         JOIN bankimport i ON i.id = t.imp_id \
         WHERE t.id = ? AND i.foretag_id = ?",
    )
    .bind(bankrad_id)
    .bind(ctx.id())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| Fel::saknas("Bankraden finns inte"))?;

    if rad.status != "ignorerad" {
        return Err(Fel::konflikt(
            "Endast överhoppade bankrader (status 'ignorerad') kan tas tillbaka",
        ));
    }
    sqlx::query("UPDATE banktransaktion SET status = 'ny' WHERE id = ?")
        .bind(rad.id)
        .execute(&mut *tx)
        .await?;
    let uppd: Banktransaktion = sqlx::query_as("SELECT * FROM banktransaktion WHERE id = ?")
        .bind(rad.id)
        .fetch_one(&mut *tx)
        .await?;
    Db::logga_andring(
        &mut tx,
        ctx,
        "Banktransaktion",
        uppd.id,
        "andrad",
        &uppd.text,
        &serde_json::json!({ "status": ["ignorerad", "ny"] }),
    )
    .await?;
    tx.commit().await?;
    Ok(uppd)
}

/// Ångrar och tar bort en hel bankimport om ingen av dess rader är bokförd.
/// Returnerar antal borttagna bankrader.
pub async fn angra_bankimport(db: &Db, ctx: &ForetagCtx, import_id: i64) -> Result<usize> {
    let mut tx = db.begin_write().await?;
    let imp: Option<(i64, String, i64)> = sqlx::query_as(
        "SELECT id, filnamn, konto_id FROM bankimport WHERE id = ? AND foretag_id = ?",
    )
    .bind(import_id)
    .bind(ctx.id())
    .fetch_optional(&mut *tx)
    .await?;
    let (id, filnamn, konto_id) = imp.ok_or_else(|| Fel::saknas("Bankimporten finns inte"))?;

    let (antal_bokforda,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM banktransaktion \
         WHERE imp_id = ? AND (status = 'bokford' OR verifikation_id IS NOT NULL)",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    if antal_bokforda > 0 {
        return Err(Fel::konflikt(
            "Bankimporten kan inte ångras eftersom en eller flera rader redan är bokförda.",
        ));
    }

    let del = sqlx::query("DELETE FROM banktransaktion WHERE imp_id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let antal = del.rows_affected() as usize;

    sqlx::query("DELETE FROM bankimport WHERE id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    Db::logga_andring(
        &mut tx,
        ctx,
        "Bankimport",
        id,
        "bort",
        &filnamn,
        &serde_json::json!({ "konto_id": konto_id, "borttagna_rader": antal }),
    )
    .await?;
    tx.commit().await?;
    Ok(antal)
}

async fn validera_regel(
    db: &Db,
    foretag_id: i64,
    innehaller: &str,
    riktning: &str,
    konto: u16,
    ore: Ore,
) -> Result<()> {
    if innehaller.trim().is_empty() {
        return Err(Fel::regel("Ange text som bankraden ska innehålla"));
    }
    if !matches!(riktning, "ut" | "in") {
        return Err(Fel::regel("Riktning måste vara 'ut' eller 'in'"));
    }
    if ore.raw() < 0 {
        return Err(Fel::regel("Belopp på regel får inte vara negativt (ange 0 för valfritt belopp)"));
    }
    let konton = crate::foretag::alla_konton(db, foretag_id).await?;
    if !konton.contains_key(&konto) {
        return Err(Fel::regel(format!("Konto {konto} finns inte i kontoplanen")));
    }
    Ok(())
}

fn regel_finns_redan(e: sqlx::Error) -> Fel {
    match e.as_database_error() {
        Some(d) if d.is_unique_violation() => {
            Fel::konflikt("Det finns redan en regel med samma text, riktning och belopp")
        }
        _ => e.into(),
    }
}

/// Listar alla standardregler för bankrader i företaget.
pub async fn lista_regler(db: &Db, foretag_id: i64) -> Result<Vec<Regel>> {
    let rows: Vec<Regel> =
        sqlx::query_as("SELECT * FROM regel WHERE foretag_id = ? ORDER BY id")
            .bind(foretag_id)
            .fetch_all(db.pool())
            .await?;
    Ok(rows)
}

/// Skapar en standardregel för bankrader.
#[allow(clippy::too_many_arguments)]
pub async fn skapa_regel(
    db: &Db,
    ctx: &ForetagCtx,
    innehaller: &str,
    riktning: &str,
    konto: u16,
    namn: &str,
    motpart: &str,
    ore: Ore,
) -> Result<Regel> {
    validera_regel(db, ctx.id(), innehaller, riktning, konto, ore).await?;
    let mut tx = db.begin_write().await?;
    let res = sqlx::query(
        "INSERT INTO regel (foretag_id, innehaller, riktning, konto_id, namn, motpart, ore) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(ctx.id())
    .bind(innehaller.trim())
    .bind(riktning)
    .bind(i64::from(konto))
    .bind(namn.trim())
    .bind(motpart.trim())
    .bind(ore.raw())
    .execute(&mut *tx)
    .await
    .map_err(regel_finns_redan)?;
    let r: Regel = sqlx::query_as("SELECT * FROM regel WHERE id = ?")
        .bind(res.last_insert_rowid())
        .fetch_one(&mut *tx)
        .await?;
    Db::logga_andring(&mut tx, ctx, "Bankregel", r.id, "ny", &r.innehaller, &serde_json::to_value(&r)?).await?;
    tx.commit().await?;
    Ok(r)
}

/// Ändrar en befintlig standardregel.
#[allow(clippy::too_many_arguments)]
pub async fn andra_regel(
    db: &Db,
    ctx: &ForetagCtx,
    regel_id: i64,
    innehaller: &str,
    riktning: &str,
    konto: u16,
    namn: &str,
    motpart: &str,
    ore: Ore,
) -> Result<Regel> {
    validera_regel(db, ctx.id(), innehaller, riktning, konto, ore).await?;
    let mut tx = db.begin_write().await?;
    let fore: Regel = sqlx::query_as("SELECT * FROM regel WHERE id = ? AND foretag_id = ?")
        .bind(regel_id)
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Regeln finns inte"))?;
    sqlx::query(
        "UPDATE regel SET innehaller = ?, riktning = ?, konto_id = ?, namn = ?, motpart = ?, ore = ? \
         WHERE id = ? AND foretag_id = ?",
    )
    .bind(innehaller.trim())
    .bind(riktning)
    .bind(i64::from(konto))
    .bind(namn.trim())
    .bind(motpart.trim())
    .bind(ore.raw())
    .bind(regel_id)
    .bind(ctx.id())
    .execute(&mut *tx)
    .await
    .map_err(regel_finns_redan)?;
    let r: Regel = sqlx::query_as("SELECT * FROM regel WHERE id = ?")
        .bind(regel_id)
        .fetch_one(&mut *tx)
        .await?;
    let falt = crate::foretag::andrade_falt(&fore, &r)?;
    Db::logga_andring(&mut tx, ctx, "Bankregel", r.id, "andrad", &r.innehaller, &falt).await?;
    tx.commit().await?;
    Ok(r)
}

/// Tar bort en standardregel.
pub async fn ta_bort_regel(db: &Db, ctx: &ForetagCtx, regel_id: i64) -> Result<()> {
    let mut tx = db.begin_write().await?;
    let fore: Regel = sqlx::query_as("SELECT * FROM regel WHERE id = ? AND foretag_id = ?")
        .bind(regel_id)
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Regeln finns inte"))?;
    sqlx::query("DELETE FROM regel WHERE id = ?").bind(fore.id).execute(&mut *tx).await?;
    Db::logga_andring(&mut tx, ctx, "Bankregel", fore.id, "bort", &fore.innehaller, &serde_json::to_value(&fore)?).await?;
    tx.commit().await?;
    Ok(())
}

/// Registrerar en bankavstämning (låst av BFL-trigger efter skapande).
///
/// Det bokförda saldot räknas alltid ut här. Skickar klienten med `vantat_bokfort` måste det
/// stämma, så att en avstämning mot inaktuella siffror nekas i stället för att låsas.
#[allow(clippy::too_many_arguments)]
pub async fn skapa_avstamning(
    db: &Db,
    ctx: &ForetagCtx,
    ar_id: i64,
    konto: u16,
    datum: NaiveDate,
    bank_ore: Ore,
    vantat_bokfort: Option<Ore>,
    forklaring: &str,
) -> Result<Avstamning> {
    let ar: Rakenskapsar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ? AND foretag_id = ?")
        .bind(ar_id)
        .bind(ctx.id())
        .fetch_optional(db.pool())
        .await?
        .ok_or_else(|| Fel::saknas("Räkenskapsåret finns inte"))?;
    if datum < ar.start_date()? || datum > ar.slut_date()? {
        return Err(Fel::regel(format!("Datumet ska ligga i räkenskapsåret {}", ar.etikett())));
    }

    const SENASTE: &str = "SELECT COALESCE(MAX(id), 0) FROM verifikation";
    let (fore,): (i64,) = sqlx::query_as(SENASTE).fetch_one(db.pool()).await?;
    let ingaende = tjanst::ingaende(db, &ar).await?.get(&konto).copied().unwrap_or(Ore::ZERO);
    let rorelse = tjanst::rorelser(db, ar.id, None, Some(datum), false).await?.get(&konto).copied().unwrap_or(Ore::ZERO);
    let bokfort = ingaende + rorelse;

    if vantat_bokfort.is_some_and(|v| v != bokfort) {
        return Err(Fel::konflikt(format!(
            "Bokfört saldo på {konto} per {datum} är {} kr. Hämta saldot på nytt och stäm av igen.",
            bokfort.kr()
        )));
    }
    let forklaring = forklaring.trim();
    if bank_ore != bokfort && forklaring.is_empty() {
        return Err(Fel::regel(format!(
            "Det skiljer {} kr mot bokfört saldo {} kr. Rätta bokföringen, eller skriv vad skillnaden beror på.",
            (bank_ore - bokfort).abs().kr(),
            bokfort.kr()
        )));
    }

    let mut tx = db.begin_write().await?;
    // Saldot räknades utanför skrivlåset. Har något bokförts sedan dess gäller det kanske inte.
    let (efter,): (i64,) = sqlx::query_as(SENASTE).fetch_one(&mut *tx).await?;
    if efter != fore {
        return Err(Fel::konflikt("Något bokfördes under tiden. Stäm av igen."));
    }
    let res = sqlx::query(
        "INSERT INTO avstamning (foretag_id, ar_id, konto_id, datum, bank_ore, bokfort_ore, forklaring, skapad_av_id) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(ctx.id())
    .bind(ar.id)
    .bind(i64::from(konto))
    .bind(datum.format("%Y-%m-%d").to_string())
    .bind(bank_ore.raw())
    .bind(bokfort.raw())
    .bind(forklaring)
    .bind(ctx.actor.user_id)
    .execute(&mut *tx)
    .await?;
    let avst: Avstamning = sqlx::query_as("SELECT * FROM avstamning WHERE id = ?")
        .bind(res.last_insert_rowid())
        .fetch_one(&mut *tx)
        .await?;
    let namn = format!("Avstämning {konto} per {datum}");
    let falt = serde_json::json!({ "bank_ore": bank_ore, "bokfort_ore": bokfort, "forklaring": forklaring });
    Db::logga_andring(&mut tx, ctx, "Avstamning", avst.id, "ny", &namn, &falt).await?;
    tx.commit().await?;
    Ok(avst)
}
