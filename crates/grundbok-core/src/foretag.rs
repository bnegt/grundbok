//! Hantering av användare, företag, räkenskapsår, konton och delägare.

use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::auth::{generate_api_key, hash_password};
use crate::ctx::{Actor, ForetagCtx};
use crate::db::{Db, SkrivTx};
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
    spara_anvandare(db, &Actor::new(0, "system", ""), None, anvandarnamn, namn, epost, losenord, false).await
}

/// Som [`skapa_anvandare`], men bara om det inte finns någon användare än.
pub async fn skapa_forsta_anvandare(
    db: &Db,
    anvandarnamn: &str,
    namn: &str,
    epost: &str,
    losenord: &str,
) -> Result<i64> {
    spara_anvandare(db, &Actor::new(0, "system", ""), None, anvandarnamn, namn, epost, losenord, true).await
}

/// Som [`skapa_anvandare`], men `actor` är den som utför det och `foretag_id` företaget hen gör det från.
pub async fn skapa_anvandare_som(
    db: &Db,
    actor: &Actor,
    foretag_id: Option<i64>,
    anvandarnamn: &str,
    namn: &str,
    epost: &str,
    losenord: &str,
) -> Result<i64> {
    spara_anvandare(db, actor, foretag_id, anvandarnamn, namn, epost, losenord, false).await
}

#[allow(clippy::too_many_arguments)]
async fn spara_anvandare(
    db: &Db,
    actor: &Actor,
    foretag_id: Option<i64>,
    anvandarnamn: &str,
    namn: &str,
    epost: &str,
    losenord: &str,
    bara_forsta: bool,
) -> Result<i64> {
    let uname = anvandarnamn.trim();
    if uname.is_empty() {
        return Err(Fel::regel("Ange ett användarnamn"));
    }
    let hash = hash_password(losenord)?;
    let mut tx = db.begin_handelse_utan_foretag(foretag_id, actor, "skapa_anvandare").await?;
    if bara_forsta {
        let (finns,): (bool,) =
            sqlx::query_as("SELECT EXISTS (SELECT 1 FROM anvandare)").fetch_one(&mut *tx).await?;
        if finns {
            return Err(Fel::konflikt("Det finns redan en användare. Logga in i stället."));
        }
    }
    let res = sqlx::query(
        "INSERT INTO anvandare (anvandarnamn, namn, epost, losenord_hash, aktiv) VALUES (?, ?, ?, ?, 1)",
    )
    .bind(uname)
    .bind(namn.trim())
    .bind(epost.trim())
    .bind(hash)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        if e.to_string().contains("UNIQUE") {
            Fel::konflikt("Användarnamnet är redan taget")
        } else {
            Fel::Databas(e)
        }
    })?;
    let id = res.last_insert_rowid();
    let falt = serde_json::json!({ "anvandarnamn": uname });
    Db::logga_andring_utan_foretag(&mut tx, foretag_id, actor, "Anvandare", id, "ny", uname, &falt).await?;
    tx.commit().await?;
    Ok(id)
}

/// Skapar ett nytt företag och gör skaparen till företagsadministratör.
pub async fn skapa_foretag(db: &Db, user_id: i64, data: NyttForetag) -> Result<Foretag> {
    skapa_foretag_som(db, &Actor::new(user_id, "", ""), user_id, data).await
}

/// Som [`skapa_foretag`], men `actor` är den som utför det och `user_id` den som blir administratör.
pub async fn skapa_foretag_som(db: &Db, actor: &Actor, user_id: i64, data: NyttForetag) -> Result<Foretag> {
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
    let (finns,): (bool,) = sqlx::query_as("SELECT EXISTS (SELECT 1 FROM anvandare WHERE id = ? AND aktiv = 1)")
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await?;
    if !finns {
        return Err(Fel::regel(format!("Användare {user_id} finns inte eller är inaktiv")));
    }
    // Händelsen pekar på företaget och skapas före det, så id:t bestäms här och kontrolleras vid commit
    sqlx::query("PRAGMA defer_foreign_keys = ON").execute(&mut *tx).await?;
    let (fid,): (i64,) = sqlx::query_as(
        "SELECT MAX((SELECT COALESCE(MAX(id), 0) FROM foretag), \
                    COALESCE((SELECT seq FROM sqlite_sequence WHERE name = 'foretag'), 0)) + 1",
    )
    .fetch_one(&mut *tx)
    .await?;
    let ctx = ForetagCtx::new(fid, actor.clone());
    let mut tx = SkrivTx::starta(tx, &ctx, "skapa_foretag").await?;
    sqlx::query(
        "INSERT INTO foretag (id, form, metod, ar_borjar, namn, orgnr, momsregistrerad, momsperiod) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(fid)
    .bind(data.form.as_str())
    .bind(data.metod.as_str())
    .bind(i64::from(ar_borjar))
    .bind(data.namn.trim())
    .bind(data.orgnr.trim())
    .bind(i64::from(data.momsregistrerad))
    .bind(&momsperiod)
    .execute(&mut *tx)
    .await?;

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
    let falt = serde_json::json!({ "orgnr": foretag.orgnr, "administrator": user_id });
    Db::logga_andring(&mut tx, &ctx, "Foretag", fid, "ny", &foretag.namn, &falt).await?;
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
    let mut tx = db.begin_handelse(ctx, "skapa_api_nyckel").await?;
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
    .execute(&mut *tx)
    .await?;
    let id = res.last_insert_rowid();
    // Nyckeln och dess hash får aldrig hamna i loggen
    let falt = serde_json::json!({ "prefix": prefix, "ratter": ratter });
    Db::logga_andring(&mut tx, ctx, "ApiNyckel", id, "ny", namn.trim(), &falt).await?;
    tx.commit().await?;
    Ok((id, raw))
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
///
/// Tabellen `konto` delas av alla företag på servern. Egna konton tas bara med för företag som har lagt till
/// eller använt dem.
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

    let mut map = BTreeMap::new();
    let mut dolda = Vec::new();
    for k in bas {
        let nr = k.nummer as u16;
        match gemensamt_konto(k) {
            Some(k) => {
                map.insert(nr, k);
            }
            None => dolda.push(nr),
        }
    }
    if !dolda.is_empty() {
        let anvanda: Vec<(i64,)> = sqlx::query_as(
            "SELECT k.nummer FROM konto k WHERE k.egen = 1 AND ( \
               EXISTS (SELECT 1 FROM kontoval v WHERE v.foretag_id = ?1 AND v.konto_id = k.nummer) \
               OR EXISTS (SELECT 1 FROM bankkonto b WHERE b.foretag_id = ?1 AND b.konto_id = k.nummer) \
               OR EXISTS (SELECT 1 FROM ingaendebalans i JOIN rakenskapsar a ON a.id = i.ar_id \
                          WHERE a.foretag_id = ?1 AND i.konto_id = k.nummer) \
               OR EXISTS (SELECT 1 FROM verifikationrad r JOIN verifikation v ON v.id = r.verifikation_id \
                          JOIN rakenskapsar a ON a.id = v.ar_id WHERE a.foretag_id = ?1 AND r.konto_id = k.nummer))",
        )
        .bind(foretag_id)
        .fetch_all(db.pool())
        .await?;
        for nr in anvanda.into_iter().map(|(n,)| n as u16).filter(|n| dolda.contains(n)) {
            // Namnet i tabellen kan vara ett annat företags. Det egna hämtas ur kontoval nedan.
            map.insert(nr, neutralt_konto(nr));
        }
    }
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

/// Kontot som alla företag får se det, eller `None` om det är något företags eget.
fn gemensamt_konto(k: Konto) -> Option<Konto> {
    if !k.egen {
        return Some(k);
    }
    let def = kontoplan::KONTON.iter().find(|d| i64::from(d.nummer) == k.nummer)?;
    Some(Konto {
        nummer: k.nummer,
        namn: def.namn.to_string(),
        momskod: def.momskod.to_string(),
        kategori: def.kategori.to_string(),
        aktiv: true,
        egen: true,
    })
}

fn neutralt_konto(nummer: u16) -> Konto {
    Konto {
        nummer: i64::from(nummer),
        namn: format!("Eget konto {nummer}"),
        momskod: String::new(),
        kategori: String::new(),
        aktiv: true,
        egen: true,
    }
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
    tx: &mut SkrivTx<'_>,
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

    let idag = crate::types::idag();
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
    tx: &mut SkrivTx<'_>,
    konton: &BTreeMap<u16, Konto>,
    foretag_id: i64,
    ar_id: i64,
    poster: &[(u16, Ore)],
) -> Result<(Rakenskapsar, Vec<IngaendeBalansRad>, Ore)> {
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
            .fetch_optional(&mut **tx)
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
    .fetch_optional(&mut **tx)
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
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "satt_ingaende_balans").await?;
    let (ar, rader, omslutning) =
        validera_ingaende_balans(&mut tx, &konton, ctx.id(), ar_id, poster).await?;
    tx.rollback().await?;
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
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "satt_ingaende_balans").await?;
    let (ar, rader, omslutning) =
        validera_ingaende_balans(&mut tx, &konton, ctx.id(), ar_id, poster).await?;
    let fore: Vec<(i64, i64)> =
        sqlx::query_as("SELECT konto_id, ore FROM ingaendebalans WHERE ar_id = ? ORDER BY konto_id")
            .bind(ar_id)
            .fetch_all(&mut *tx)
            .await?;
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
    let fore: Vec<_> = fore.iter().map(|(konto, ore)| serde_json::json!({ "konto": konto, "ore": ore })).collect();
    let handling = if fore.is_empty() { "ny" } else { "andrad" };
    let falt = serde_json::json!({ "rader": [fore, rader] });
    let namn = format!("Ingående balans {}", ar.etikett());
    Db::logga_andring(&mut tx, ctx, "IngaendeBalans", ar.id, handling, &namn, &falt).await?;
    tx.commit().await?;
    Ok(IngaendeBalansResultat {
        ar_id: ar.id,
        ar_etikett: ar.etikett(),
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
    spara_delagare(db, ctx, plats, namn, slag, "bolagsman", Ore(0), nr, andel_t, andel_n).await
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
    spara_delagare(db, ctx, plats, namn, slag, roll, insats_ore, nr, andel_t, andel_n).await
}

#[allow(clippy::too_many_arguments)]
async fn spara_delagare(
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
    if !(1..=4).contains(&plats) {
        return Err(Fel::regel("Delägarens plats måste vara 1–4"));
    }
    if !matches!(slag, "person" | "foretag") {
        return Err(Fel::regel("Ogiltigt delägarslag (välj person eller foretag)"));
    }
    if andel_t <= 0 || andel_n <= 0 {
        return Err(Fel::regel("Andelen måste vara större än noll"));
    }
    let mut tx = db.begin_handelse(ctx, "lagg_till_delagare").await?;
    let res = sqlx::query(
        "INSERT INTO delagare (foretag_id, plats, namn, slag, roll, insats_ore, nr, andel_t, andel_n) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(ctx.id())
    .bind(i64::from(plats))
    .bind(namn.trim())
    .bind(slag)
    .bind(roll)
    .bind(insats_ore.raw())
    .bind(nr.trim())
    .bind(andel_t)
    .bind(andel_n)
    .execute(&mut *tx)
    .await?;
    let d: Delagare = sqlx::query_as("SELECT * FROM delagare WHERE id = ?")
        .bind(res.last_insert_rowid())
        .fetch_one(&mut *tx)
        .await?;
    let falt = serde_json::json!({ "plats": plats, "slag": slag, "roll": roll, "insats_ore": insats_ore });
    Db::logga_andring(&mut tx, ctx, "Delagare", d.id, "ny", &d.namn, &falt).await?;
    tx.commit().await?;
    Ok(d)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UppdateraForetag {
    pub namn: Option<String>,
    pub orgnr: Option<String>,
    pub momsregnr: Option<String>,
    pub adress: Option<String>,
    pub postnr: Option<String>,
    pub ort: Option<String>,
    pub sate: Option<String>,
    pub i_likvidation: Option<bool>,
    pub epost: Option<String>,
    pub telefon: Option<String>,
    pub bankgiro: Option<String>,
    pub plusgiro: Option<String>,
    pub swish: Option<String>,
    pub iban: Option<String>,
    pub f_skatt: Option<bool>,
    pub momsregistrerad: Option<bool>,
    pub betalningsvillkor: Option<i64>,
    pub verksamhet: Option<String>,
    pub arkivplats: Option<String>,
    pub ovriga_bokforingar: Option<String>,
}

/// De fält som skiljer sig, som `{"falt": [gammalt, nytt]}`.
pub(crate) fn andrade_falt<T: Serialize>(fore: &T, efter: &T) -> Result<serde_json::Value> {
    let (fore, efter) = (serde_json::to_value(fore)?, serde_json::to_value(efter)?);
    let mut ut = serde_json::Map::new();
    for (namn, nytt) in efter.as_object().into_iter().flatten() {
        if fore[namn] != *nytt {
            ut.insert(namn.clone(), serde_json::json!([fore[namn], nytt]));
        }
    }
    Ok(ut.into())
}

/// Uppdaterar företagets uppgifter (adress, betalningsuppgifter m.m.) och loggar ändringen.
pub async fn uppdatera_foretag(
    db: &Db,
    ctx: &ForetagCtx,
    andring: &UppdateraForetag,
) -> Result<Foretag> {
    if let Some(v) = andring.betalningsvillkor {
        if v < 0 {
            return Err(Fel::regel("Betalningsvillkor kan inte vara negativt"));
        }
    }
    if let Some(ref n) = andring.namn {
        if n.trim().is_empty() {
            return Err(Fel::regel("Företagsnamn får inte vara tomt"));
        }
    }

    let mut tx = db.begin_handelse(ctx, "uppdatera_foretag").await?;
    let fore: Foretag = sqlx::query_as("SELECT * FROM foretag WHERE id = ?")
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Företaget finns inte"))?;

    if fore.momsregistrerad && andring.momsregistrerad == Some(false) {
        let (oredovisat,): (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM (SELECT r.konto_id FROM verifikationrad r \
             JOIN verifikation v ON v.id = r.verifikation_id JOIN rakenskapsar a ON a.id = v.ar_id \
             WHERE a.foretag_id = ?1 AND a.stangt = 0 AND v.kalla <> 'moms' AND r.konto_id BETWEEN 2610 AND 2649 \
               AND NOT EXISTS (SELECT 1 FROM momsperiod m WHERE m.foretag_id = ?1 AND m.aterkallad = 0 \
                               AND m.start <= v.datum AND m.slut >= v.datum) \
             GROUP BY r.konto_id HAVING SUM(r.ore) <> 0)",
        )
        .bind(ctx.id())
        .fetch_one(&mut *tx)
        .await?;
        if oredovisat > 0 {
            return Err(Fel::regel(
                "Det finns moms som inte är redovisad. Bokför den sista momsperioden innan momsregistreringen avslutas.",
            ));
        }
    }

    let namn = andring.namn.as_deref().map(str::trim).unwrap_or(&fore.namn);
    let orgnr = andring.orgnr.as_deref().map(str::trim).unwrap_or(&fore.orgnr);
    let momsregnr = andring.momsregnr.as_deref().map(str::trim).unwrap_or(&fore.momsregnr);
    let adress = andring.adress.as_deref().map(str::trim).unwrap_or(&fore.adress);
    let postnr = andring.postnr.as_deref().map(str::trim).unwrap_or(&fore.postnr);
    let ort = andring.ort.as_deref().map(str::trim).unwrap_or(&fore.ort);
    let sate = andring.sate.as_deref().map(str::trim).unwrap_or(&fore.sate);
    let i_likvidation = andring.i_likvidation.unwrap_or(fore.i_likvidation);
    let epost = andring.epost.as_deref().map(str::trim).unwrap_or(&fore.epost);
    let telefon = andring.telefon.as_deref().map(str::trim).unwrap_or(&fore.telefon);
    let bankgiro = andring.bankgiro.as_deref().map(str::trim).unwrap_or(&fore.bankgiro);
    let plusgiro = andring.plusgiro.as_deref().map(str::trim).unwrap_or(&fore.plusgiro);
    let swish = andring.swish.as_deref().map(str::trim).unwrap_or(&fore.swish);
    let iban = andring.iban.as_deref().map(str::trim).unwrap_or(&fore.iban);
    let f_skatt = andring.f_skatt.unwrap_or(fore.f_skatt);
    let momsregistrerad = andring.momsregistrerad.unwrap_or(fore.momsregistrerad);
    let betalningsvillkor = andring.betalningsvillkor.unwrap_or(fore.betalningsvillkor);
    let verksamhet = andring.verksamhet.as_deref().map(str::trim).unwrap_or(&fore.verksamhet);
    let arkivplats = andring.arkivplats.as_deref().map(str::trim).unwrap_or(&fore.arkivplats);
    let ovriga_bokforingar = andring
        .ovriga_bokforingar
        .as_deref()
        .map(str::trim)
        .unwrap_or(&fore.ovriga_bokforingar);

    sqlx::query(
        "UPDATE foretag SET \
         namn = ?, orgnr = ?, momsregnr = ?, adress = ?, postnr = ?, ort = ?, sate = ?, \
         i_likvidation = ?, epost = ?, telefon = ?, bankgiro = ?, plusgiro = ?, swish = ?, \
         iban = ?, f_skatt = ?, momsregistrerad = ?, betalningsvillkor = ?, verksamhet = ?, \
         arkivplats = ?, ovriga_bokforingar = ? \
         WHERE id = ?",
    )
    .bind(namn)
    .bind(orgnr)
    .bind(momsregnr)
    .bind(adress)
    .bind(postnr)
    .bind(ort)
    .bind(sate)
    .bind(i_likvidation)
    .bind(epost)
    .bind(telefon)
    .bind(bankgiro)
    .bind(plusgiro)
    .bind(swish)
    .bind(iban)
    .bind(f_skatt)
    .bind(momsregistrerad)
    .bind(betalningsvillkor)
    .bind(verksamhet)
    .bind(arkivplats)
    .bind(ovriga_bokforingar)
    .bind(ctx.id())
    .execute(&mut *tx)
    .await?;

    let uppd: Foretag = sqlx::query_as("SELECT * FROM foretag WHERE id = ?")
        .bind(ctx.id())
        .fetch_one(&mut *tx)
        .await?;

    let diff = andrade_falt(&fore, &uppd)?;
    Db::logga_andring(&mut tx, ctx, "Foretag", ctx.id(), "andrad", &uppd.namn, &diff).await?;
    tx.commit().await?;
    Ok(uppd)
}

/// Byter bokföringsmetod (`kontant` <-> `faktura`).
/// Tillåts inte om något öppet räkenskapsår redan har bokförda verifikationer.
pub async fn byt_bokforingsmetod(db: &Db, ctx: &ForetagCtx, ny_metod: Metod) -> Result<Foretag> {
    let mut tx = db.begin_handelse(ctx, "byt_bokforingsmetod").await?;
    let fore: Foretag = sqlx::query_as("SELECT * FROM foretag WHERE id = ?")
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Företaget finns inte"))?;

    let ny_str = ny_metod.as_str();
    if fore.metod == ny_str {
        return Ok(fore);
    }

    let (antal_ver,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM verifikation v \
         JOIN rakenskapsar a ON a.id = v.ar_id \
         WHERE a.foretag_id = ? AND a.stangt = 0",
    )
    .bind(ctx.id())
    .fetch_one(&mut *tx)
    .await?;
    if antal_ver > 0 {
        return Err(Fel::regel(
            "Bokföringsmetod kan inte ändras mitt i ett öppet räkenskapsår som redan har verifikationer. Avsluta året först.",
        ));
    }

    // En post som bara finns i reskontran bokförs när den betalas. Byts metoden innan dess blir den aldrig bokförd.
    let (obokforda,): (i64,) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM faktura f \
                 WHERE f.foretag_id = ?1 AND f.nummer IS NOT NULL AND f.krediterar_id IS NULL \
                   AND NOT EXISTS (SELECT 1 FROM koppling k WHERE k.faktura_id = f.id AND k.makulerad = 0) \
                   AND (SELECT COALESCE(SUM(r.antal_tusendelar * r.apris_ore), 0) FROM fakturarad r \
                        JOIN faktura x ON x.id = r.faktura_id \
                        WHERE x.id = f.id OR (x.krediterar_id = f.id AND x.nummer IS NOT NULL)) <> 0) \
              + (SELECT COUNT(*) FROM underlag u \
                 WHERE u.foretag_id = ?1 AND u.status = 'obetald' \
                   AND NOT EXISTS (SELECT 1 FROM koppling k WHERE k.underlag_id = u.id AND k.makulerad = 0))",
    )
    .bind(ctx.id())
    .fetch_one(&mut *tx)
    .await?;
    if obokforda > 0 {
        return Err(Fel::regel(format!(
            "{obokforda} obetalda fakturor är inte bokförda. Bokför betalningarna eller ta upp dem vid bokslut innan metoden byts."
        )));
    }

    sqlx::query("UPDATE foretag SET metod = ? WHERE id = ?")
        .bind(ny_str)
        .bind(ctx.id())
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE rakenskapsar SET metod = ? WHERE foretag_id = ? AND stangt = 0")
        .bind(ny_str)
        .bind(ctx.id())
        .execute(&mut *tx)
        .await?;

    let uppd: Foretag = sqlx::query_as("SELECT * FROM foretag WHERE id = ?")
        .bind(ctx.id())
        .fetch_one(&mut *tx)
        .await?;
    Db::logga_andring(
        &mut tx,
        ctx,
        "Foretag",
        ctx.id(),
        "andrad",
        &uppd.namn,
        &serde_json::json!({ "metod": [fore.metod, ny_str] }),
    )
    .await?;
    tx.commit().await?;
    Ok(uppd)
}

/// Byter momsperiod (`ar`, `kvartal`, `manad`).
/// Tillåts inte om ett öppet räkenskapsår redan har låsta momsperioder.
pub async fn byt_momsperiod(db: &Db, ctx: &ForetagCtx, ny_period: &str) -> Result<Foretag> {
    if !matches!(ny_period, "ar" | "kvartal" | "manad") {
        return Err(Fel::regel("Ogiltig momsperiod. Välj ar, kvartal eller manad."));
    }

    let mut tx = db.begin_handelse(ctx, "byt_momsperiod").await?;
    let fore: Foretag = sqlx::query_as("SELECT * FROM foretag WHERE id = ?")
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Företaget finns inte"))?;

    if fore.momsperiod == ny_period {
        return Ok(fore);
    }

    let (antal_lasta,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM momsperiod m \
         JOIN rakenskapsar a ON a.foretag_id = m.foretag_id \
         WHERE m.foretag_id = ? AND m.aterkallad = 0 AND a.stangt = 0 AND m.slut >= a.start AND m.start <= a.slut",
    )
    .bind(ctx.id())
    .fetch_one(&mut *tx)
    .await?;
    if antal_lasta > 0 {
        return Err(Fel::regel(
            "Momsperiod kan inte ändras mitt i ett räkenskapsår som redan har låsta momsperioder. Återkalla perioden eller byt vid nytt räkenskapsår.",
        ));
    }

    sqlx::query("UPDATE foretag SET momsperiod = ? WHERE id = ?")
        .bind(ny_period)
        .bind(ctx.id())
        .execute(&mut *tx)
        .await?;

    let uppd: Foretag = sqlx::query_as("SELECT * FROM foretag WHERE id = ?")
        .bind(ctx.id())
        .fetch_one(&mut *tx)
        .await?;
    Db::logga_andring(
        &mut tx,
        ctx,
        "Foretag",
        ctx.id(),
        "andrad",
        &uppd.namn,
        &serde_json::json!({ "momsperiod": [fore.momsperiod, ny_period] }),
    )
    .await?;
    tx.commit().await?;
    Ok(uppd)
}

/// Lägger till ett eget konto eller ändrar företagets namn/momskod/aktiv-status på ett konto (`kontoval`).
pub async fn spara_kontoval(
    db: &Db,
    ctx: &ForetagCtx,
    konto: u16,
    namn: &str,
    kategori: Option<&str>,
    momskod: Option<&str>,
    aktiv: Option<bool>,
) -> Result<Konto> {
    if !(1000..=8999).contains(&konto) {
        return Err(Fel::regel("Kontonummer måste ligga mellan 1000 och 8999"));
    }
    let namn = namn.trim();
    if namn.is_empty() {
        return Err(Fel::regel("Kontonamn får inte vara tomt"));
    }
    if let Some(mk) = momskod {
        let mk = mk.trim();
        if !mk.is_empty() && !kontoplan::RUTOR.iter().any(|&(kod, _)| kod == mk) {
            return Err(Fel::regel(format!("Okänd momskod '{mk}'")));
        }
    }

    let mut tx = db.begin_handelse(ctx, "spara_kontoval").await?;
    let befintligt: Option<Konto> = sqlx::query_as("SELECT * FROM konto WHERE nummer = ?")
        .bind(i64::from(konto))
        .fetch_optional(&mut *tx)
        .await?;

    let eget: Option<(String, String, bool)> =
        sqlx::query_as("SELECT kategori, momskod, aktiv FROM kontoval WHERE foretag_id = ? AND konto_id = ?")
            .bind(ctx.id())
            .bind(i64::from(konto))
            .fetch_optional(&mut *tx)
            .await?;

    // Kontoplanen delas av alla företag på servern. Där får bara numret synas, och kontot är inaktivt för de andra.
    if befintligt.is_none() {
        sqlx::query("INSERT INTO konto (nummer, namn, aktiv, egen) VALUES (?, ?, 0, 1)")
            .bind(i64::from(konto))
            .bind(neutralt_konto(konto).namn)
            .execute(&mut *tx)
            .await?;
    }
    let befintligt = befintligt.and_then(gemensamt_konto);
    let handling = if befintligt.is_some() || eget.is_some() { "andrad" } else { "ny" };

    // Det som inte anges behåller företagets eget val, annars kontoplanens
    let egen = befintligt.as_ref().is_none_or(|k| k.egen);
    let (bas_kat, bas_mk, bas_aktiv) = match (eget, befintligt) {
        (Some(e), _) => e,
        (None, Some(k)) => (k.kategori, k.momskod, true),
        (None, None) => (String::new(), String::new(), true),
    };
    let kat = kategori.map(str::trim).unwrap_or(&bas_kat);
    let mk = momskod.map(str::trim).unwrap_or(&bas_mk);
    let akt = aktiv.unwrap_or(bas_aktiv);

    sqlx::query(
        "INSERT INTO kontoval (foretag_id, konto_id, namn, kategori, momskod, aktiv) \
         VALUES (?, ?, ?, ?, ?, ?) \
         ON CONFLICT(foretag_id, konto_id) DO UPDATE SET \
         namn = excluded.namn, kategori = excluded.kategori, momskod = excluded.momskod, aktiv = excluded.aktiv",
    )
    .bind(ctx.id())
    .bind(i64::from(konto))
    .bind(namn)
    .bind(kat)
    .bind(mk)
    .bind(akt)
    .execute(&mut *tx)
    .await?;

    Db::logga_andring(
        &mut tx,
        ctx,
        "Konto",
        i64::from(konto),
        handling,
        namn,
        &serde_json::json!({ "konto": konto, "namn": namn, "kategori": kat, "momskod": mk, "aktiv": akt }),
    )
    .await?;
    tx.commit().await?;

    Ok(Konto {
        nummer: i64::from(konto),
        namn: namn.to_string(),
        momskod: mk.to_string(),
        kategori: kat.to_string(),
        aktiv: akt,
        egen,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Bankkonto {
    pub id: i64,
    pub foretag_id: i64,
    pub konto_id: i64,
    pub kontonr: String,
}

/// Listar företagets bankkonton.
pub async fn lista_bankkonton(db: &Db, foretag_id: i64) -> Result<Vec<Bankkonto>> {
    let rows: Vec<Bankkonto> =
        sqlx::query_as("SELECT * FROM bankkonto WHERE foretag_id = ? ORDER BY konto_id")
            .bind(foretag_id)
            .fetch_all(db.pool())
            .await?;
    Ok(rows)
}

/// Lägger till eller uppdaterar ett bankkonto (1900–1999) för företaget.
pub async fn lagg_till_bankkonto(
    db: &Db,
    ctx: &ForetagCtx,
    konto: u16,
    kontonr: &str,
) -> Result<Bankkonto> {
    if !(1900..=1999).contains(&konto) {
        return Err(Fel::regel("Bankkonto måste vara ett konto i 1900-serien"));
    }
    let kontonr = kontonr.trim();

    let finns = alla_konton(db, ctx.id()).await?.contains_key(&konto);
    let mut tx = db.begin_handelse(ctx, "lagg_till_bankkonto").await?;
    if !finns {
        return Err(Fel::regel(format!(
            "Konto {konto} finns inte i kontoplanen. Lägg till kontot först."
        )));
    }

    let befintligt: Option<Bankkonto> =
        sqlx::query_as("SELECT * FROM bankkonto WHERE foretag_id = ? AND konto_id = ?")
            .bind(ctx.id())
            .bind(i64::from(konto))
            .fetch_optional(&mut *tx)
            .await?;
    let handling = if befintligt.is_some() { "andrad" } else { "ny" };

    sqlx::query(
        "INSERT INTO bankkonto (foretag_id, konto_id, kontonr) VALUES (?, ?, ?) \
         ON CONFLICT(foretag_id, konto_id) DO UPDATE SET kontonr = excluded.kontonr",
    )
    .bind(ctx.id())
    .bind(i64::from(konto))
    .bind(kontonr)
    .execute(&mut *tx)
    .await?;

    let bk: Bankkonto =
        sqlx::query_as("SELECT * FROM bankkonto WHERE foretag_id = ? AND konto_id = ?")
            .bind(ctx.id())
            .bind(i64::from(konto))
            .fetch_one(&mut *tx)
            .await?;
    Db::logga_andring(
        &mut tx,
        ctx,
        "Bankkonto",
        bk.id,
        handling,
        format!("{konto} {kontonr}").trim(),
        &serde_json::json!({ "konto": konto, "kontonr": kontonr }),
    )
    .await?;
    tx.commit().await?;
    Ok(bk)
}

/// Tar bort ett bankkonto från företagets lista över bankkonton.
pub async fn ta_bort_bankkonto(db: &Db, ctx: &ForetagCtx, konto: u16) -> Result<()> {
    let mut tx = db.begin_handelse(ctx, "ta_bort_bankkonto").await?;
    let bk: Bankkonto =
        sqlx::query_as("SELECT * FROM bankkonto WHERE foretag_id = ? AND konto_id = ?")
            .bind(ctx.id())
            .bind(i64::from(konto))
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| Fel::saknas(format!("Bankkonto {konto} finns inte")))?;

    sqlx::query("DELETE FROM bankkonto WHERE id = ?")
        .bind(bk.id)
        .execute(&mut *tx)
        .await?;
    Db::logga_andring(
        &mut tx,
        ctx,
        "Bankkonto",
        bk.id,
        "bort",
        &format!("{konto}"),
        &serde_json::json!({ "konto": konto }),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, FromRow)]
pub struct Mall {
    pub id: i64,
    pub foretag_id: i64,
    pub logotyp: String,
    pub logotyp_bredd: i64,
    pub farg: String,
    pub typsnitt: String,
    pub fylld_tabell: bool,
    pub brevpapper: String,
    pub topp: i64,
    pub visa_fot: bool,
    pub var_referens: String,
    pub fot_text: String,
    pub faktura_inledning: String,
    pub faktura_avslut: String,
    pub offert_rubrik: String,
    pub offert_inledning: String,
    pub offert_avslut: String,
    pub offert_dagar: i64,
    pub offert_underskrift: bool,
    pub foljesedel_rubrik: String,
    pub foljesedel_inledning: String,
    pub foljesedel_avslut: String,
    pub foljesedel_underskrift: bool,
    pub bestallning_rubrik: String,
    pub bestallning_inledning: String,
    pub bestallning_avslut: String,
    pub bestallning_underskrift: bool,
    pub faktura_logotyp: String,
    pub offert_logotyp: String,
    pub foljesedel_logotyp: String,
    pub bestallning_logotyp: String,
    pub val: String,
    pub nasta_offert: i64,
    pub nasta_foljesedel: i64,
    pub visa_qr: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UppdateraMall {
    pub farg: Option<String>,
    pub typsnitt: Option<String>,
    pub fylld_tabell: Option<bool>,
    pub topp: Option<i64>,
    pub visa_fot: Option<bool>,
    pub var_referens: Option<String>,
    pub fot_text: Option<String>,
    pub faktura_inledning: Option<String>,
    pub faktura_avslut: Option<String>,
    pub offert_rubrik: Option<String>,
    pub offert_inledning: Option<String>,
    pub offert_avslut: Option<String>,
    pub offert_dagar: Option<i64>,
    pub offert_underskrift: Option<bool>,
    pub foljesedel_rubrik: Option<String>,
    pub foljesedel_inledning: Option<String>,
    pub foljesedel_avslut: Option<String>,
    pub foljesedel_underskrift: Option<bool>,
    pub visa_qr: Option<bool>,
}

impl Mall {
    /// Det som gäller innan företaget har sparat något. Samma värden som schemats standardvärden.
    fn standard(foretag_id: i64) -> Self {
        Self {
            foretag_id,
            logotyp_bredd: 45,
            farg: "#333333".into(),
            typsnitt: "DejaVuSans".into(),
            topp: 45,
            visa_fot: true,
            offert_rubrik: "Offert".into(),
            offert_dagar: 30,
            offert_underskrift: true,
            foljesedel_rubrik: "Följesedel".into(),
            foljesedel_underskrift: true,
            bestallning_rubrik: "Beställning".into(),
            val: "{}".into(),
            nasta_offert: 1,
            nasta_foljesedel: 1,
            visa_qr: true,
            ..Self::default()
        }
    }
}

/// Hämtar företagets faktura- och dokumentmall, eller standardmallen om ingen är sparad.
pub async fn hamta_mall(db: &Db, foretag_id: i64) -> Result<Mall> {
    let mall: Option<Mall> = sqlx::query_as("SELECT * FROM mall WHERE foretag_id = ?")
        .bind(foretag_id)
        .fetch_optional(db.pool())
        .await?;
    Ok(mall.unwrap_or_else(|| Mall::standard(foretag_id)))
}

/// Uppdaterar företagets faktura- och dokumentmall och loggar ändringen.
pub async fn uppdatera_mall(db: &Db, ctx: &ForetagCtx, andring: &UppdateraMall) -> Result<Mall> {
    let mut tx = db.begin_handelse(ctx, "uppdatera_mall").await?;
    sqlx::query("INSERT OR IGNORE INTO mall (foretag_id) VALUES (?)")
        .bind(ctx.id())
        .execute(&mut *tx)
        .await?;
    let fore: Mall = sqlx::query_as("SELECT * FROM mall WHERE foretag_id = ?")
        .bind(ctx.id())
        .fetch_one(&mut *tx)
        .await?;

    let farg = andring.farg.as_deref().unwrap_or(&fore.farg);
    let typsnitt = andring.typsnitt.as_deref().unwrap_or(&fore.typsnitt);
    let fylld_tabell = andring.fylld_tabell.unwrap_or(fore.fylld_tabell);
    let topp = andring.topp.unwrap_or(fore.topp);
    let visa_fot = andring.visa_fot.unwrap_or(fore.visa_fot);
    let var_referens = andring.var_referens.as_deref().unwrap_or(&fore.var_referens);
    let fot_text = andring.fot_text.as_deref().unwrap_or(&fore.fot_text);
    let faktura_inledning = andring
        .faktura_inledning
        .as_deref()
        .unwrap_or(&fore.faktura_inledning);
    let faktura_avslut = andring.faktura_avslut.as_deref().unwrap_or(&fore.faktura_avslut);
    let offert_rubrik = andring.offert_rubrik.as_deref().unwrap_or(&fore.offert_rubrik);
    let offert_inledning = andring.offert_inledning.as_deref().unwrap_or(&fore.offert_inledning);
    let offert_avslut = andring.offert_avslut.as_deref().unwrap_or(&fore.offert_avslut);
    let offert_dagar = andring.offert_dagar.unwrap_or(fore.offert_dagar);
    let offert_underskrift = andring.offert_underskrift.unwrap_or(fore.offert_underskrift);
    let foljesedel_rubrik = andring
        .foljesedel_rubrik
        .as_deref()
        .unwrap_or(&fore.foljesedel_rubrik);
    let foljesedel_inledning = andring
        .foljesedel_inledning
        .as_deref()
        .unwrap_or(&fore.foljesedel_inledning);
    let foljesedel_avslut = andring
        .foljesedel_avslut
        .as_deref()
        .unwrap_or(&fore.foljesedel_avslut);
    let foljesedel_underskrift = andring
        .foljesedel_underskrift
        .unwrap_or(fore.foljesedel_underskrift);
    let visa_qr = andring.visa_qr.unwrap_or(fore.visa_qr);

    sqlx::query(
        "UPDATE mall SET \
         farg = ?, typsnitt = ?, fylld_tabell = ?, topp = ?, visa_fot = ?, \
         var_referens = ?, fot_text = ?, faktura_inledning = ?, faktura_avslut = ?, \
         offert_rubrik = ?, offert_inledning = ?, offert_avslut = ?, offert_dagar = ?, \
         offert_underskrift = ?, foljesedel_rubrik = ?, foljesedel_inledning = ?, \
         foljesedel_avslut = ?, foljesedel_underskrift = ?, visa_qr = ? \
         WHERE id = ?",
    )
    .bind(farg)
    .bind(typsnitt)
    .bind(fylld_tabell)
    .bind(topp)
    .bind(visa_fot)
    .bind(var_referens)
    .bind(fot_text)
    .bind(faktura_inledning)
    .bind(faktura_avslut)
    .bind(offert_rubrik)
    .bind(offert_inledning)
    .bind(offert_avslut)
    .bind(offert_dagar)
    .bind(offert_underskrift)
    .bind(foljesedel_rubrik)
    .bind(foljesedel_inledning)
    .bind(foljesedel_avslut)
    .bind(foljesedel_underskrift)
    .bind(visa_qr)
    .bind(fore.id)
    .execute(&mut *tx)
    .await?;

    let uppd: Mall = sqlx::query_as("SELECT * FROM mall WHERE id = ?")
        .bind(fore.id)
        .fetch_one(&mut *tx)
        .await?;
    let diff = andrade_falt(&fore, &uppd)?;
    Db::logga_andring(&mut tx, ctx, "Mall", uppd.id, "andrad", "Mall", &diff).await?;
    tx.commit().await?;
    Ok(uppd)
}
