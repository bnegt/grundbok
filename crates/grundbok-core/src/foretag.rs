//! Hantering av användare, företag, räkenskapsår, konton och delägare.

use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, Sqlite, Transaction};

use crate::auth::{generate_api_key, hash_password};
use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::kontoplan;
use crate::types::{Bolagsform, Fel, Metod, Ore, Result};

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Foretag {
    pub id: i64,
    pub form: String,
    pub metod: String,
    pub ar_borjar: i64,
    pub namn: String,
    pub orgnr: String,
    pub momsregnr: String,
    pub adress: String,
    pub postnr: String,
    pub ort: String,
    pub sate: String,
    pub i_likvidation: bool,
    pub epost: String,
    pub telefon: String,
    pub bankgiro: String,
    pub plusgiro: String,
    pub swish: String,
    pub iban: String,
    pub f_skatt: bool,
    pub momsregistrerad: bool,
    pub momsperiod: String,
    pub betalningsvillkor: i64,
    pub nasta_fakturanr: i64,
    pub verksamhet: String,
    pub arkivplats: String,
    pub ovriga_bokforingar: String,
    pub avlasare: String,
    pub claude_modell: String,
    pub lokal_modell: String,
}

impl Foretag {
    pub fn bolagsform(&self) -> Bolagsform {
        Bolagsform::parse(&self.form).unwrap_or(Bolagsform::Enskild)
    }
    pub fn bokforingsmetod(&self) -> Metod {
        Metod::parse(&self.metod).unwrap_or(Metod::Kontant)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Rakenskapsar {
    pub id: i64,
    pub foretag_id: i64,
    pub start: String,
    pub slut: String,
    pub nasta_vernr: i64,
    pub last_till: Option<String>,
    pub stangt: bool,
    pub utan_avskrivning: bool,
    pub arkiv_hamtat: Option<String>,
    pub metod: String,
    pub uppgifter: String,
}

impl Rakenskapsar {
    pub fn start_date(&self) -> Result<NaiveDate> {
        NaiveDate::parse_from_str(&self.start, "%Y-%m-%d")
            .map_err(|_| Fel::regel(format!("Ogiltigt startdatum i databasen: {}", self.start)))
    }
    pub fn slut_date(&self) -> Result<NaiveDate> {
        NaiveDate::parse_from_str(&self.slut, "%Y-%m-%d")
            .map_err(|_| Fel::regel(format!("Ogiltigt slutdatum i databasen: {}", self.slut)))
    }
    /// Visningsnamn: `"2026"` eller `"2026/27"` för brutet räkenskapsår.
    pub fn etikett(&self) -> String {
        match (self.start_date(), self.slut_date()) {
            (Ok(s), Ok(e)) if s.year() == e.year() => s.year().to_string(),
            (Ok(s), Ok(e)) => format!("{}/{:02}", s.year(), e.year() % 100),
            _ => self.start.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Konto {
    pub nummer: i64,
    pub namn: String,
    pub momskod: String,
    pub kategori: String,
    pub aktiv: bool,
    pub egen: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Delagare {
    pub id: i64,
    pub foretag_id: i64,
    pub plats: i64,
    pub namn: String,
    pub slag: String,
    pub roll: String,
    pub insats_ore: i64,
    pub nr: String,
    pub andel_t: i64,
    pub andel_n: i64,
    pub intrade: Option<i64>,
    pub anvandare_id: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NyttForetag {
    pub namn: String,
    pub orgnr: String,
    pub form: Bolagsform,
    pub metod: Metod,
    pub momsregistrerad: bool,
    pub momsperiod: Option<String>,
    pub ar_borjar: Option<u8>,
}

/// Skapar en användare med Argon2id-hashat lösenord.
pub async fn skapa_anvandare(
    db: &Db,
    anvandarnamn: &str,
    namn: &str,
    epost: &str,
    losenord: &str,
) -> Result<i64> {
    let uname = anvandarnamn.trim();
    if uname.is_empty() {
        return Err(Fel::regel("Ange ett användarnamn"));
    }
    let hash = hash_password(losenord)?;
    let res = sqlx::query(
        "INSERT INTO anvandare (anvandarnamn, namn, epost, losenord_hash, aktiv) VALUES (?, ?, ?, ?, 1)",
    )
    .bind(uname)
    .bind(namn.trim())
    .bind(epost.trim())
    .bind(hash)
    .execute(db.pool())
    .await
    .map_err(|e| {
        if e.to_string().contains("UNIQUE") {
            Fel::konflikt("Användarnamnet är redan taget")
        } else {
            Fel::Databas(e)
        }
    })?;
    Ok(res.last_insert_rowid())
}

/// Skapar ett nytt företag och gör skaparen till företagsadministratör.
pub async fn skapa_foretag(db: &Db, user_id: i64, data: NyttForetag) -> Result<Foretag> {
    let ar_borjar = data.ar_borjar.unwrap_or(1);
    if !(1..=12).contains(&ar_borjar) {
        return Err(Fel::regel("Välj månad 1–12 för räkenskapsårets start"));
    }
    if ar_borjar != 1 && data.form == Bolagsform::Enskild {
        return Err(Fel::regel("En enskild firma har kalenderår"));
    }
    let momsperiod = data.momsperiod.unwrap_or_else(|| "ar".to_string());
    if !matches!(momsperiod.as_str(), "ar" | "kvartal" | "manad") {
        return Err(Fel::regel("Ogiltig momsperiod (välj ar, kvartal eller manad)"));
    }

    let mut tx = db.begin_write().await?;
    let res = sqlx::query(
        "INSERT INTO foretag (form, metod, ar_borjar, namn, orgnr, momsregistrerad, momsperiod) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(data.form.as_str())
    .bind(data.metod.as_str())
    .bind(i64::from(ar_borjar))
    .bind(data.namn.trim())
    .bind(data.orgnr.trim())
    .bind(i64::from(data.momsregistrerad))
    .bind(&momsperiod)
    .execute(&mut *tx)
    .await?;
    let fid = res.last_insert_rowid();

    sqlx::query(
        "INSERT INTO medlemskap (foretag_id, anvandare_id, admin, ratter) VALUES (?, ?, 1, '[\"las\",\"forslag\",\"skriv\",\"admin\"]')",
    )
    .bind(fid)
    .bind(user_id)
    .execute(&mut *tx)
    .await?;

    // Standardbankkonto 1930
    sqlx::query("INSERT OR IGNORE INTO bankkonto (foretag_id, konto_id, kontonr) VALUES (?, ?, '')")
        .bind(fid)
        .bind(i64::from(kontoplan::BANK))
        .execute(&mut *tx)
        .await?;

    let foretag = sqlx::query_as::<_, Foretag>("SELECT * FROM foretag WHERE id = ?")
        .bind(fid)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(foretag)
}

/// Skapar en API-nyckel för ett företag. Returnerar `(nyckel_id, klartext_nyckel)` (visas bara en gång!).
pub async fn skapa_api_nyckel(
    db: &Db,
    ctx: &ForetagCtx,
    namn: &str,
    ratter: &[String],
) -> Result<(i64, String)> {
    let (raw, prefix, key_hash) = generate_api_key();
    let ratter_json = serde_json::to_string(ratter)?;
    let res = sqlx::query(
        "INSERT INTO api_nyckel (foretag_id, anvandare_id, namn, prefix, nyckel_hash, ratter, aktiv) \
         VALUES (?, ?, ?, ?, ?, ?, 1)",
    )
    .bind(ctx.id())
    .bind(ctx.actor.user_id)
    .bind(namn.trim())
    .bind(&prefix)
    .bind(&key_hash)
    .bind(&ratter_json)
    .execute(db.pool())
    .await?;
    Ok((res.last_insert_rowid(), raw))
}

/// Hämtar valt företag.
pub async fn hamta_foretag(db: &Db, foretag_id: i64) -> Result<Foretag> {
    sqlx::query_as::<_, Foretag>("SELECT * FROM foretag WHERE id = ?")
        .bind(foretag_id)
        .fetch_optional(db.pool())
        .await?
        .ok_or_else(|| Fel::saknas("Företaget finns inte"))
}

/// Hämtar kontoplanen med företagets egna namn/val (`kontoval`) pålagda.
pub async fn alla_konton(db: &Db, foretag_id: i64) -> Result<BTreeMap<u16, Konto>> {
    let bas: Vec<Konto> = sqlx::query_as("SELECT * FROM konto ORDER BY nummer")
        .fetch_all(db.pool())
        .await?;
    let val: Vec<(i64, String, String, String, bool)> = sqlx::query_as(
        "SELECT konto_id, namn, kategori, momskod, aktiv FROM kontoval WHERE foretag_id = ?",
    )
    .bind(foretag_id)
    .fetch_all(db.pool())
    .await?;

    let mut map: BTreeMap<u16, Konto> = bas
        .into_iter()
        .map(|k| (k.nummer as u16, k))
        .collect();
    for (konto_id, namn, kategori, momskod, aktiv) in val {
        if let Some(k) = map.get_mut(&(konto_id as u16)) {
            k.namn = namn;
            k.kategori = kategori;
            k.momskod = momskod;
            k.aktiv = aktiv;
        }
    }
    Ok(map)
}

/// Den första i månaden, `antal` månader efter `d`.
pub fn manader_efter(d: NaiveDate, antal: i32) -> NaiveDate {
    let total = d.year() * 12 + (d.month() as i32 - 1) + antal;
    let y = total.div_euclid(12);
    let m = (total.rem_euclid(12) + 1) as u32;
    NaiveDate::from_ymd_opt(y, m, 1).expect("giltig månad")
}

pub fn arets_start(datum: NaiveDate, borjar: u32) -> NaiveDate {
    let year = if datum.month() < borjar {
        datum.year() - 1
    } else {
        datum.year()
    };
    NaiveDate::from_ymd_opt(year, borjar, 1).expect("giltigt startdatum")
}

/// Hämtar eller skapar räkenskapsåret som `datum` hör till inom en pågående skrivtransaktion.
pub async fn ar_for_tx(
    tx: &mut Transaction<'_, Sqlite>,
    foretag_id: i64,
    datum: NaiveDate,
) -> Result<Rakenskapsar> {
    let d_str = datum.format("%Y-%m-%d").to_string();
    if let Some(ar) = sqlx::query_as::<_, Rakenskapsar>(
        "SELECT * FROM rakenskapsar WHERE foretag_id = ? AND start <= ? AND slut >= ? LIMIT 1",
    )
    .bind(foretag_id)
    .bind(&d_str)
    .bind(&d_str)
    .fetch_optional(&mut **tx)
    .await?
    {
        return Ok(ar);
    }

    let foretag: Foretag = sqlx::query_as("SELECT * FROM foretag WHERE id = ?")
        .bind(foretag_id)
        .fetch_one(&mut **tx)
        .await?;
    let start = arets_start(datum, foretag.ar_borjar as u32);
    let slut = manader_efter(start, 12) - chrono::Duration::days(1);

    let senaste: Option<Rakenskapsar> = sqlx::query_as(
        "SELECT * FROM rakenskapsar WHERE foretag_id = ? ORDER BY start DESC LIMIT 1",
    )
    .bind(foretag_id)
    .fetch_optional(&mut **tx)
    .await?;

    let idag = Utc::now().date_naive();
    match senaste {
        None => {
            if datum.year() < idag.year() - 7 || datum.year() > idag.year() {
                return Err(Fel::regel(format!(
                    "Kontrollera datumet, året {} ser fel ut",
                    datum.year()
                )));
            }
        }
        Some(ref sen) => {
            let sen_slut = sen.slut_date()?;
            if start != sen_slut + chrono::Duration::days(1) {
                return Err(Fel::regel(format!(
                    "Räkenskapsåret {start}–{slut} finns inte och följer inte direkt på {}",
                    sen.etikett()
                )));
            }
        }
    }

    let res = sqlx::query(
        "INSERT INTO rakenskapsar (foretag_id, start, slut, metod) VALUES (?, ?, ?, ?)",
    )
    .bind(foretag_id)
    .bind(start.format("%Y-%m-%d").to_string())
    .bind(slut.format("%Y-%m-%d").to_string())
    .bind(&foretag.metod)
    .execute(&mut **tx)
    .await?;

    let ar = sqlx::query_as::<_, Rakenskapsar>("SELECT * FROM rakenskapsar WHERE id = ?")
        .bind(res.last_insert_rowid())
        .fetch_one(&mut **tx)
        .await?;
    Ok(ar)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngaendeBalansRad {
    pub konto: u16,
    pub kontonamn: String,
    pub ore: Ore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngaendeBalansResultat {
    pub ar_id: i64,
    pub ar_etikett: String,
    pub omslutning: Ore,
    pub rader: Vec<IngaendeBalansRad>,
}

async fn validera_ingaende_balans(
    db: &Db,
    foretag_id: i64,
    ar_id: i64,
    poster: &[(u16, Ore)],
) -> Result<(Rakenskapsar, Vec<IngaendeBalansRad>, Ore)> {
    let konton = alla_konton(db, foretag_id).await?;
    let summa: Ore = poster.iter().map(|(_, o)| *o).sum();
    if !summa.is_zero() {
        return Err(Fel::regel(format!(
            "Ingående balans balanserar inte (skiljer {} kr)",
            summa.abs().kr()
        )));
    }
    let ar: Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ? AND foretag_id = ?")
            .bind(ar_id)
            .bind(foretag_id)
            .fetch_optional(db.pool())
            .await?
            .ok_or_else(|| Fel::saknas("Räkenskapsåret finns inte"))?;
    if ar.stangt {
        return Err(Fel::regel("Räkenskapsåret är avslutat"));
    }
    let tidigare: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM rakenskapsar WHERE foretag_id = ? AND start < ? LIMIT 1",
    )
    .bind(foretag_id)
    .bind(&ar.start)
    .fetch_optional(db.pool())
    .await?;
    if tidigare.is_some() {
        return Err(Fel::regel(
            "Ingående balans kan bara anges manuellt på företagets första räkenskapsår",
        ));
    }

    let mut sedda = std::collections::BTreeSet::new();
    let mut rader = Vec::new();
    let mut omslutning = Ore::ZERO;
    for &(konto, ore) in poster {
        if ore.is_zero() {
            continue;
        }
        if konto >= 3000 {
            return Err(Fel::regel(format!(
                "Konto {konto} är ett resultatkonto; ingående balans får bara innehålla balanskonton (1000–2999)"
            )));
        }
        if !sedda.insert(konto) {
            return Err(Fel::regel(format!(
                "Konto {konto} förekommer flera gånger i den ingående balansen"
            )));
        }
        let Some(k) = konton.get(&konto) else {
            return Err(Fel::regel(format!(
                "Konto {konto} finns inte i kontoplanen"
            )));
        };
        if ore.raw() > 0 {
            omslutning += ore;
        }
        rader.push(IngaendeBalansRad {
            konto,
            kontonamn: k.namn.clone(),
            ore,
        });
    }
    Ok((ar, rader, omslutning))
}

/// Provkör ingående balans för företagets första räkenskapsår utan att spara något.
pub async fn provkor_ingaende_balans(
    db: &Db,
    ctx: &ForetagCtx,
    ar_id: i64,
    poster: &[(u16, Ore)],
) -> Result<IngaendeBalansResultat> {
    let (ar, rader, omslutning) = validera_ingaende_balans(db, ctx.id(), ar_id, poster).await?;
    Ok(IngaendeBalansResultat {
        ar_id: ar.id,
        ar_etikett: ar.etikett(),
        omslutning,
        rader,
    })
}

/// Sätter ingående balans för ett första räkenskapsår.
pub async fn satt_ingaende_balans(
    db: &Db,
    ctx: &ForetagCtx,
    ar_id: i64,
    poster: &[(u16, Ore)],
) -> Result<IngaendeBalansResultat> {
    let (ar_val, rader, omslutning) = validera_ingaende_balans(db, ctx.id(), ar_id, poster).await?;
    let mut tx = db.begin_write().await?;
    let ar: Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ? AND foretag_id = ?")
            .bind(ar_id)
            .bind(ctx.id())
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| Fel::saknas("Räkenskapsåret finns inte"))?;
    if ar.stangt {
        return Err(Fel::regel("Räkenskapsåret är avslutat"));
    }
    sqlx::query("DELETE FROM ingaendebalans WHERE ar_id = ?")
        .bind(ar_id)
        .execute(&mut *tx)
        .await?;
    for r in &rader {
        sqlx::query("INSERT INTO ingaendebalans (ar_id, konto_id, ore) VALUES (?, ?, ?)")
            .bind(ar_id)
            .bind(i64::from(r.konto))
            .bind(r.ore.raw())
            .execute(&mut *tx)
            .await?;
    }
    Db::logga_handelse(
        &mut tx,
        ctx,
        &format!("Ingående balans sparad för {}", ar.etikett()),
    )
    .await?;
    tx.commit().await?;
    Ok(IngaendeBalansResultat {
        ar_id: ar_val.id,
        ar_etikett: ar_val.etikett(),
        omslutning,
        rader,
    })
}

/// Lägger till en delägare i ett handelsbolag (plats 1–4).
#[allow(clippy::too_many_arguments)]
pub async fn lagg_till_delagare(
    db: &Db,
    ctx: &ForetagCtx,
    plats: u8,
    namn: &str,
    slag: &str,
    nr: &str,
    andel_t: i64,
    andel_n: i64,
) -> Result<Delagare> {
    if !(1..=4).contains(&plats) {
        return Err(Fel::regel("Delägarens plats måste vara 1–4"));
    }
    if !matches!(slag, "person" | "foretag") {
        return Err(Fel::regel("Ogiltigt delägarslag (välj person eller foretag)"));
    }
    if andel_t <= 0 || andel_n <= 0 {
        return Err(Fel::regel("Andelen måste vara större än noll"));
    }
    let mut tx = db.begin_write().await?;
    let res = sqlx::query(
        "INSERT INTO delagare (foretag_id, plats, namn, slag, roll, insats_ore, nr, andel_t, andel_n) \
         VALUES (?, ?, ?, ?, 'bolagsman', 0, ?, ?, ?)",
    )
    .bind(ctx.id())
    .bind(i64::from(plats))
    .bind(namn.trim())
    .bind(slag)
    .bind(nr.trim())
    .bind(andel_t)
    .bind(andel_n)
    .execute(&mut *tx)
    .await?;
    let d: Delagare = sqlx::query_as("SELECT * FROM delagare WHERE id = ?")
        .bind(res.last_insert_rowid())
        .fetch_one(&mut *tx)
        .await?;
    Db::logga_andring(
        &mut tx,
        ctx,
        "Delagare",
        d.id,
        "ny",
        &d.namn,
        &serde_json::json!({"plats": plats, "slag": slag}),
    )
    .await?;
    tx.commit().await?;
    Ok(d)
}

/// Lägger till en delägare i ett kommanditbolag (komplementär eller kommanditdelägare med insatsbelopp).
#[allow(clippy::too_many_arguments)]
pub async fn lagg_till_kb_delagare(
    db: &Db,
    ctx: &ForetagCtx,
    plats: u8,
    namn: &str,
    slag: &str,
    roll: &str,
    insats_ore: Ore,
    nr: &str,
    andel_t: i64,
    andel_n: i64,
) -> Result<Delagare> {
    if !matches!(roll, "komplementar" | "kommanditdelagare") {
        return Err(Fel::regel("Välj roll: komplementar eller kommanditdelagare"));
    }
    if roll == "kommanditdelagare" && insats_ore.raw() <= 0 {
        return Err(Fel::regel("En kommanditdelägare måste ha ett insatsbelopp större än noll"));
    }
    let d = lagg_till_delagare(db, ctx, plats, namn, slag, nr, andel_t, andel_n).await?;
    sqlx::query("UPDATE delagare SET roll = ?, insats_ore = ? WHERE id = ?")
        .bind(roll)
        .bind(insats_ore.raw())
        .bind(d.id)
        .execute(db.pool())
        .await?;
    let uppd: Delagare = sqlx::query_as("SELECT * FROM delagare WHERE id = ?")
        .bind(d.id)
        .fetch_one(db.pool())
        .await?;
    Ok(uppd)
}
