//! Förslag på vad en bankrad är, och på vad som saknas: kvitton till bankköp och regler för återkommande rader.
//!
//! Inget här bokför något. Klienten visar förslagen och skickar sedan det kommando som passar `slag`.

use std::collections::{BTreeMap, HashMap};

use chrono::{Duration, NaiveDate};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::bank::{lista_regler, Banktransaktion, Regel};
use crate::db::Db;
use crate::reskontra::{self, ReskontraPost};
use crate::types::{Fel, Ore, Result};
use crate::underlag::Underlag;

/// Så många dagar före och efter bankraden kan en befintlig verifikation vara bokförd.
const DAGAR_VERIFIKATION: i64 = 10;
/// Så många dagar kan skilja mellan ett kvitto och köpet på banken.
const DAGAR_KVITTO: i64 = 14;
/// En leverantörsfaktura kan betalas långt efter fakturadatumet.
const DAGAR_LEVFAKTURA: i64 = 365;
/// Så många dagar kan skilja mellan de två sidorna av en överföring.
const DAGAR_FLYTT: i64 = 3;
/// Ett kvitto kan vara daterat några dagar efter betalningen.
const DAGAR_FORE: i64 = 5;
/// Bankkostnader, räntor och skatt har inget kvitto.
const UTAN_KVITTO: [i64; 7] = [6570, 8310, 8314, 8410, 8423, 1630, 1650];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Slag {
    /// Redan bokförd. `koppla_bankrad` med `id` som `verifikation_id`.
    Verifikation,
    /// `betala_kundfaktura` med `id` som `faktura_id`.
    Kundfaktura,
    /// `betala_leverantorsfaktura` med `id` som `underlag_id`.
    Leverantorsfaktura,
    /// `bokfor_underlag` med `id` som `underlag_id`.
    Kvitto,
    /// Överföring mellan egna konton. `bokfor_bankrad` med `konto`, och sedan `koppla_bankrad` för den andra raden (`id`).
    Flytt,
    /// En sparad regel (`id`). `bokfor_bankrad` med `konto`.
    Regel,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Forslag {
    pub slag: Slag,
    pub id: i64,
    pub konto: Option<u16>,
    pub text: String,
    /// Hela beloppet stämmer och inget annat av samma slag passar lika bra.
    pub sakert: bool,
    /// Det som är kvar att betala på fakturan.
    pub kvar_ore: Option<Ore>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BankradForslag {
    pub bankrad: Banktransaktion,
    /// Den regel som passar bäst.
    pub regel: Option<Regel>,
    /// Alla förslag, de troligaste först.
    pub forslag: Vec<Forslag>,
}

#[derive(Debug, FromRow)]
struct Rad {
    #[sqlx(flatten)]
    rad: Banktransaktion,
    konto_id: i64,
}

#[derive(Debug, FromRow)]
struct Kandidat {
    id: i64,
    nr: String,
    text: String,
    datum: String,
    konto_id: i64,
    ore: i64,
}

fn dag(s: &str) -> Result<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| Fel::regel(format!("Ogiltigt datum: {s}")))
}

fn passar(regel: &Regel, rad: &Banktransaktion) -> bool {
    regel.riktning == riktning(rad.ore)
        && (regel.ore == 0 || regel.ore == rad.ore.abs())
        && rad.text.to_lowercase().contains(&regel.innehaller.to_lowercase())
}

fn riktning(ore: i64) -> &'static str {
    if ore < 0 {
        "ut"
    } else {
        "in"
    }
}

/// Finns numret i texten, utan att vara en del av ett längre tal?
fn har_nummer(text: &str, nummer: i64) -> bool {
    text.split(|c: char| !c.is_ascii_digit()).any(|t| t.parse() == Ok(nummer))
}

/// Finns motpartens första ord, bortsett från bolagsformen, som ett eget ord i texten?
fn har_namn(text: &str, namn: &str) -> bool {
    let ord = |s: &str| -> Vec<String> {
        s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|o| !o.is_empty()).map(String::from).collect()
    };
    let bolagsform = |o: &str| matches!(o, "ab" | "hb" | "kb");
    ord(namn).iter().find(|o| o.chars().count() >= 2 && !bolagsform(o)).is_some_and(|n| ord(text).contains(n))
}

/// Öppna fakturor oavsett datum.
async fn oppna(db: &Db, foretag_id: i64, slag: &str) -> Result<Vec<ReskontraPost>> {
    let dag = NaiveDate::from_ymd_opt(9999, 12, 31).ok_or_else(|| Fel::regel("Ogiltigt datum"))?;
    reskontra::poster(db, foretag_id, slag, dag).await
}

/// Förslag för bankrader som inte är hanterade. Rader utan förslag tas inte med.
pub async fn foresla(db: &Db, foretag_id: i64) -> Result<Vec<BankradForslag>> {
    let rader: Vec<Rad> = sqlx::query_as(
        "SELECT t.*, i.konto_id FROM banktransaktion t JOIN bankimport i ON i.id = t.imp_id \
         WHERE i.foretag_id = ? AND t.status = 'ny' ORDER BY t.datum, t.id",
    )
    .bind(foretag_id)
    .fetch_all(db.pool())
    .await?;
    if rader.is_empty() {
        return Ok(Vec::new());
    }

    let mut regler = lista_regler(db, foretag_id).await?;
    regler.sort_by_key(|r| (r.ore == 0, std::cmp::Reverse(r.innehaller.chars().count()), r.id));
    let kund = oppna(db, foretag_id, "kund").await?;
    let nummer: HashMap<i64, i64> =
        sqlx::query_as("SELECT id, nummer FROM faktura WHERE foretag_id = ? AND nummer IS NOT NULL")
            .bind(foretag_id)
            .fetch_all(db.pool())
            .await?
            .into_iter()
            .collect();
    let lev = oppna(db, foretag_id, "lev").await?;
    let kvitton: Vec<Underlag> = sqlx::query_as(
        "SELECT * FROM underlag u WHERE foretag_id = ? AND status = 'klar' AND total_ore <> 0 AND datum IS NOT NULL \
           AND betalt_med <> 'privat' AND (konto_id IS NOT NULL OR egna_rader IS NOT NULL) \
           AND NOT EXISTS (SELECT 1 FROM koppling k WHERE k.underlag_id = u.id AND k.makulerad = 0) \
         ORDER BY datum, id",
    )
    .bind(foretag_id)
    .fetch_all(db.pool())
    .await?;
    // Verifikationer på bankkontot som ingen bankrad från samma konto hör till
    let bokforda: Vec<Kandidat> = sqlx::query_as(
        "SELECT v.id, v.serie || v.nummer AS nr, v.text, v.datum, r.konto_id, SUM(r.ore) AS ore \
         FROM verifikation v JOIN rakenskapsar a ON a.id = v.ar_id JOIN verifikationrad r ON r.verifikation_id = v.id \
         WHERE a.foretag_id = ? AND r.konto_id BETWEEN 1900 AND 1999 AND v.rattar_id IS NULL \
           AND v.kalla NOT IN ('arsavslut', 'moms') \
           AND NOT EXISTS (SELECT 1 FROM verifikation x WHERE x.rattar_id = v.id) \
           AND NOT EXISTS (SELECT 1 FROM banktransaktion t JOIN bankimport i ON i.id = t.imp_id \
                           WHERE t.verifikation_id = v.id AND i.konto_id = r.konto_id) \
         GROUP BY v.id, r.konto_id",
    )
    .bind(foretag_id)
    .fetch_all(db.pool())
    .await?;

    let mut ut = Vec::new();
    for Rad { rad, konto_id } in &rader {
        let datum = dag(&rad.datum)?;
        let mut forslag = Vec::new();

        let mut vers = Vec::new();
        for v in bokforda.iter().filter(|v| v.konto_id == *konto_id && v.ore == rad.ore) {
            let dagar = (dag(&v.datum)? - datum).num_days().abs();
            if dagar <= DAGAR_VERIFIKATION {
                vers.push((dagar, v));
            }
        }
        vers.sort_by_key(|(dagar, v)| (*dagar, v.id));
        for (_, v) in &vers {
            forslag.push(Forslag {
                slag: Slag::Verifikation,
                id: v.id,
                konto: None,
                text: format!("Redan bokförd som {}: {}", v.nr, v.text),
                sakert: vers.len() == 1,
                kvar_ore: None,
            });
        }

        if rad.ore > 0 {
            let mut traffar = Vec::new();
            for p in kund.iter().filter(|p| rad.ore <= p.ore.raw() && p.datum <= rad.datum) {
                let nr = nummer.get(&p.id).copied().unwrap_or(0);
                let lika = rad.ore == p.ore.raw();
                // Korta nummer finns i många texter, så de räknas bara när beloppet också stämmer
                let med_nummer = (nr >= 100 || lika) && har_nummer(&rad.text, nr);
                let med_namn = har_namn(&rad.text, &p.motpart);
                if lika || med_nummer || med_namn {
                    traffar.push(((lika, med_nummer, med_namn), p));
                }
            }
            traffar.sort_by_key(|(t, p)| (std::cmp::Reverse(*t), p.id));
            let bast = traffar.first().map(|(t, _)| *t);
            let lika_bra = traffar.iter().filter(|(t, _)| Some(*t) == bast).count();
            for (t, p) in &traffar {
                forslag.push(faktura(Slag::Kundfaktura, p, t.0, t.0 && Some(*t) == bast && lika_bra == 1));
            }
        } else {
            let mut traffar = Vec::new();
            for p in lev.iter().filter(|p| p.ore.raw() == -rad.ore) {
                let dagar = if p.datum.is_empty() { 0 } else { (datum - dag(&p.datum)?).num_days() };
                if (-DAGAR_FORE..=DAGAR_LEVFAKTURA).contains(&dagar) {
                    traffar.push((har_namn(&rad.text, &p.motpart), p));
                }
            }
            traffar.sort_by_key(|(namn, p)| (!namn, p.id));
            let med_namn = traffar.iter().filter(|t| t.0).count();
            for (namn, p) in &traffar {
                let sakert = traffar.len() == 1 || (*namn && med_namn == 1);
                forslag.push(faktura(Slag::Leverantorsfaktura, p, true, sakert));
            }
        }

        let mut passande = Vec::new();
        for u in kvitton.iter().filter(|u| u.total_ore == Some(-rad.ore)) {
            let dagar = (datum - dag(u.datum.as_deref().unwrap_or_default())?).num_days();
            if (-DAGAR_FORE..=DAGAR_KVITTO).contains(&dagar) {
                passande.push((dagar.abs(), u));
            }
        }
        passande.sort_by_key(|(dagar, u)| (*dagar, u.id));
        for (_, u) in &passande {
            let motpart = if u.leverantor.is_empty() { &u.filnamn } else { &u.leverantor };
            forslag.push(Forslag {
                slag: Slag::Kvitto,
                id: u.id,
                konto: None,
                text: format!("Kvitto från {motpart}, {}", u.datum.as_deref().unwrap_or_default()),
                sakert: passande.len() == 1 && matches!(u.varningar.as_str(), "" | "[]"),
                kvar_ore: None,
            });
        }

        let mut flyttar = Vec::new();
        for a in rader.iter().filter(|a| a.konto_id != *konto_id && a.rad.ore == -rad.ore) {
            if (dag(&a.rad.datum)? - datum).abs() <= Duration::days(DAGAR_FLYTT) {
                flyttar.push(a);
            }
        }
        for a in &flyttar {
            forslag.push(Forslag {
                slag: Slag::Flytt,
                id: a.rad.id,
                konto: Some(a.konto_id as u16),
                text: format!("Överföring {} konto {}", if rad.ore < 0 { "till" } else { "från" }, a.konto_id),
                sakert: flyttar.len() == 1,
                kvar_ore: None,
            });
        }

        let mut regel = None;
        for r in regler.iter().filter(|r| r.konto_id != *konto_id && passar(r, rad)) {
            forslag.push(Forslag {
                slag: Slag::Regel,
                id: r.id,
                konto: Some(r.konto_id as u16),
                text: if r.namn.is_empty() { r.innehaller.clone() } else { r.namn.clone() },
                sakert: regel.is_none(),
                kvar_ore: None,
            });
            regel.get_or_insert_with(|| r.clone());
        }

        if !forslag.is_empty() {
            ut.push(BankradForslag { bankrad: rad.clone(), regel, forslag });
        }
    }
    Ok(ut)
}

fn faktura(slag: Slag, p: &ReskontraPost, lika: bool, sakert: bool) -> Forslag {
    let mut text = match slag {
        Slag::Kundfaktura => format!("Betalning av {}, {}", p.referens.to_lowercase(), p.motpart),
        _ => format!("Betalning av faktura från {}, {}", p.motpart, p.datum),
    };
    if !lika {
        text.push_str(&format!(" (del av {} kr)", p.ore.kr()));
    }
    Forslag { slag, id: p.id, konto: None, text, sakert, kvar_ore: Some(p.ore) }
}

/// Ett köp som är bokfört från banken men saknar kvitto.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct KopUtanKvitto {
    pub bankrad_id: i64,
    pub datum: String,
    pub text: String,
    pub ore: i64,
    pub verifikation_id: i64,
    pub verifikation_nr: String,
}

/// Utgifter som är bokförda från banken utan underlag. Utan kvitto finns inget momsavdrag.
pub async fn saknar_kvitto(db: &Db, foretag_id: i64) -> Result<Vec<KopUtanKvitto>> {
    let undantag = UTAN_KVITTO.map(|k| k.to_string()).join(", ");
    Ok(sqlx::query_as(&format!(
        "SELECT t.id AS bankrad_id, t.datum, t.text, t.ore, v.id AS verifikation_id, v.serie || v.nummer AS verifikation_nr \
         FROM banktransaktion t JOIN bankimport i ON i.id = t.imp_id JOIN verifikation v ON v.id = t.verifikation_id \
         WHERE i.foretag_id = ? AND t.status = 'bokford' AND t.ore < 0 AND v.kalla = 'bank' \
           AND NOT EXISTS (SELECT 1 FROM verifikation x WHERE x.rattar_id = v.id) \
           AND NOT EXISTS (SELECT 1 FROM koppling k WHERE k.verifikation_id = v.id AND k.makulerad = 0) \
           AND EXISTS (SELECT 1 FROM verifikationrad r WHERE r.verifikation_id = v.id \
                       AND (r.konto_id >= 3000 OR r.konto_id BETWEEN 1000 AND 1499) AND r.konto_id NOT IN ({undantag})) \
         ORDER BY t.datum DESC, t.id DESC"
    ))
    .bind(foretag_id)
    .fetch_all(db.pool())
    .await?)
}

/// Insättningar som är bokförda från banken utan underlag eller faktura.
/// Tar med intäkter (>= 3000) samt skattekonto och momsfordran (1630, 1650), men utelämnar ränta,
/// överföringar mellan egna bankkonton, egna insättningar och rättade verifikationer.
pub async fn insattningar_utan_underlag(db: &Db, foretag_id: i64) -> Result<Vec<KopUtanKvitto>> {
    Ok(sqlx::query_as(
        "SELECT t.id AS bankrad_id, t.datum, t.text, t.ore, v.id AS verifikation_id, v.serie || v.nummer AS verifikation_nr \
         FROM banktransaktion t JOIN bankimport i ON i.id = t.imp_id JOIN verifikation v ON v.id = t.verifikation_id \
         WHERE i.foretag_id = ? AND t.status = 'bokford' AND t.ore > 0 AND v.kalla = 'bank' \
           AND NOT EXISTS (SELECT 1 FROM verifikation x WHERE x.rattar_id = v.id) \
           AND NOT EXISTS (SELECT 1 FROM koppling k WHERE k.verifikation_id = v.id AND k.makulerad = 0) \
           AND EXISTS (SELECT 1 FROM verifikationrad r WHERE r.verifikation_id = v.id \
                       AND (r.konto_id >= 3000 OR r.konto_id IN (1630, 1650)) \
                       AND r.konto_id NOT BETWEEN 8300 AND 8399 \
                       AND r.konto_id NOT IN (8410, 8423)) \
         ORDER BY t.datum DESC, t.id DESC",
    )
    .bind(foretag_id)
    .fetch_all(db.pool())
    .await?)
}

/// Egna uttag (2013) från banken i enskild firma som saknar ett motsvarande privat betalt köp (2018)
/// med samma belopp (eller summan av upp till 5 köp) inom 30 dagar före eller 7 dagar efter uttaget.
/// Varje köp paras bara ihop med ett uttag, rättade verifikationer räknas inte, och uttag markerade som
/// `privat_uttag = 1` utelämnas.
pub async fn egna_uttag_utan_kop(db: &Db, foretag_id: i64) -> Result<Vec<KopUtanKvitto>> {
    let (form,): (String,) = sqlx::query_as("SELECT form FROM foretag WHERE id = ?")
        .bind(foretag_id)
        .fetch_one(db.pool())
        .await?;
    if form != "enskild" {
        return Ok(Vec::new());
    }

    let uttag: Vec<KopUtanKvitto> = sqlx::query_as(
        "SELECT t.id AS bankrad_id, t.datum, t.text, t.ore, v.id AS verifikation_id, v.serie || v.nummer AS verifikation_nr \
         FROM banktransaktion t JOIN bankimport i ON i.id = t.imp_id JOIN verifikation v ON v.id = t.verifikation_id \
         WHERE i.foretag_id = ? AND t.status = 'bokford' AND t.ore < 0 AND t.privat_uttag = 0 \
           AND NOT EXISTS (SELECT 1 FROM verifikation x WHERE x.rattar_id = v.id) \
           AND EXISTS (SELECT 1 FROM verifikationrad r WHERE r.verifikation_id = v.id AND r.konto_id = 2013 AND r.ore > 0) \
         ORDER BY t.datum ASC, t.id ASC",
    )
    .bind(foretag_id)
    .fetch_all(db.pool())
    .await?;

    if uttag.is_empty() {
        return Ok(Vec::new());
    }

    let kop: Vec<(i64, String, i64)> = sqlx::query_as(
        "SELECT v.id, v.datum, -r.ore \
         FROM verifikation v JOIN rakenskapsar a ON a.id = v.ar_id \
         JOIN verifikationrad r ON r.verifikation_id = v.id \
         WHERE a.foretag_id = ? AND r.konto_id = 2018 AND r.ore < 0 \
           AND NOT EXISTS (SELECT 1 FROM verifikation x WHERE x.rattar_id = v.id) \
           AND EXISTS (SELECT 1 FROM verifikationrad r2 WHERE r2.verifikation_id = v.id \
                       AND (r2.konto_id >= 4000 OR r2.konto_id BETWEEN 1000 AND 1499 OR r2.konto_id = 2641)) \
         ORDER BY v.datum ASC, v.id ASC",
    )
    .bind(foretag_id)
    .fetch_all(db.pool())
    .await?;

    let kop_parsade: Vec<(i64, NaiveDate, i64)> = kop
        .into_iter()
        .filter_map(|(id, dat, ore)| dag(&dat).ok().map(|d| (id, d, ore)))
        .collect();
    let mut anvanda = std::collections::HashSet::new();

    // Pass 1: exakt 1-mot-1 på belopp närmast i tid inom [-30, +7] dagar
    let mut kvar: Vec<(KopUtanKvitto, NaiveDate)> = Vec::new();
    for u in uttag {
        let u_dag = dag(&u.datum)?;
        let belopp = -u.ore;
        let basta = kop_parsade
            .iter()
            .filter(|(id, d, ore)| {
                !anvanda.contains(id) && *ore == belopp && {
                    let diff = (u_dag - *d).num_days();
                    (-7..=30).contains(&diff)
                }
            })
            .min_by_key(|(id, d, _)| ((u_dag - *d).num_days().abs(), *id));
        if let Some((id, _, _)) = basta {
            anvanda.insert(*id);
        } else {
            kvar.push((u, u_dag));
        }
    }

    // Pass 2: uttag som är summan av 2–5 oanvända privata köp inom fönstret
    fn hitta_summa(kandidater: &[(i64, i64)], start: usize, mal: i64, max_antal: usize, valda: &mut Vec<i64>) -> bool {
        if mal == 0 {
            return valda.len() >= 2;
        }
        if mal < 0 || max_antal == 0 || start >= kandidater.len() {
            return false;
        }
        for i in start..kandidater.len() {
            let (id, ore) = kandidater[i];
            if ore <= mal {
                valda.push(id);
                if hitta_summa(kandidater, i + 1, mal - ore, max_antal - 1, valda) {
                    return true;
                }
                valda.pop();
            }
        }
        false
    }

    let mut saknas = Vec::new();
    for (u, u_dag) in kvar {
        let belopp = -u.ore;
        let kandidater: Vec<(i64, i64)> = kop_parsade
            .iter()
            .filter(|(id, d, ore)| {
                !anvanda.contains(id) && *ore < belopp && {
                    let diff = (u_dag - *d).num_days();
                    (-7..=30).contains(&diff)
                }
            })
            .map(|(id, _, ore)| (*id, *ore))
            .collect();
        let mut valda = Vec::new();
        if hitta_summa(&kandidater, 0, belopp, 5, &mut valda) {
            anvanda.extend(valda);
        } else {
            saknas.push(u);
        }
    }

    saknas.reverse(); // senaste först, som övriga listor
    Ok(saknas)
}

/// Bokförda bankköp som troligen är samma köp som kvittot, närmast i tid först. Slutför med `komplettera_kvitto`
/// i stället för att bokföra kvittot en gång till.
pub async fn kop_for_kvitto(db: &Db, foretag_id: i64, underlag_id: i64) -> Result<Vec<KopUtanKvitto>> {
    let u: Underlag = sqlx::query_as("SELECT * FROM underlag WHERE id = ? AND foretag_id = ?")
        .bind(underlag_id)
        .bind(foretag_id)
        .fetch_optional(db.pool())
        .await?
        .ok_or_else(|| Fel::saknas("Underlaget finns inte"))?;
    let (Some(total), Some(datum)) = (u.total_ore, u.datum.as_deref()) else {
        return Ok(Vec::new());
    };
    if matches!(u.status.as_str(), "bokford" | "bilaga") {
        return Ok(Vec::new());
    }
    let datum = dag(datum)?;
    let mut ut = Vec::new();
    for k in saknar_kvitto(db, foretag_id).await?.into_iter().filter(|k| k.ore == -total) {
        let dagar = (dag(&k.datum)? - datum).num_days().abs();
        if dagar <= DAGAR_KVITTO {
            ut.push((dagar, k));
        }
    }
    ut.sort_by_key(|(dagar, k)| (*dagar, k.bankrad_id));
    Ok(ut.into_iter().map(|(_, k)| k).collect())
}

/// Bankrader med liknande text som kommit minst två gånger och inte passar någon regel.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Aterkommande {
    /// Texten som alla raderna börjar med. Passar som `innehaller` i `skapa_bankregel`.
    pub text: String,
    pub riktning: String,
    pub antal: usize,
    /// Beloppet, om det är samma varje gång.
    pub ore: Option<Ore>,
    pub senast: Banktransaktion,
}

pub async fn aterkommande(db: &Db, foretag_id: i64) -> Result<Vec<Aterkommande>> {
    let regler = lista_regler(db, foretag_id).await?;
    let rader: Vec<Banktransaktion> = sqlx::query_as(
        "SELECT t.* FROM banktransaktion t JOIN bankimport i ON i.id = t.imp_id \
         WHERE i.foretag_id = ? AND t.status <> 'ignorerad' ORDER BY t.datum DESC, t.id DESC LIMIT 3000",
    )
    .bind(foretag_id)
    .fetch_all(db.pool())
    .await?;
    let mut grupper: BTreeMap<(String, &str), Vec<Banktransaktion>> = BTreeMap::new();
    for t in rader {
        if regler.iter().any(|r| passar(r, &t)) {
            continue;
        }
        let ord: Vec<String> = t
            .text
            .to_lowercase()
            .split(|c: char| !c.is_alphabetic())
            .filter(|o| !o.is_empty())
            .map(String::from)
            .collect();
        let nyckel = ord.join(" ");
        if nyckel.chars().count() >= 3 {
            grupper.entry((nyckel, riktning(t.ore))).or_default().push(t);
        }
    }
    let mut ut = Vec::new();
    for ((_, riktning), rader) in grupper {
        let Some(senast) = rader.first().filter(|_| rader.len() > 1).cloned() else { continue };
        let tecken: Vec<char> = senast.text.chars().collect();
        let lika = |t: &Banktransaktion| {
            tecken.iter().zip(t.text.chars()).take_while(|(a, b)| a.to_lowercase().eq(b.to_lowercase())).count()
        };
        let antal_tecken = rader.iter().map(lika).min().unwrap_or(0);
        let mut text: String = tecken[..antal_tecken].iter().collect();
        if antal_tecken < tecken.len() || rader.iter().any(|t| t.text.chars().count() != antal_tecken) {
            // Hyra lokal 2026-1 blir Hyra lokal
            text = text.trim_end_matches(|c: char| !c.is_alphabetic()).to_string();
        }
        if text.chars().count() < 3 {
            continue;
        }
        let samma = rader.iter().all(|t| t.ore == senast.ore);
        ut.push(Aterkommande {
            text: text.chars().take(100).collect(),
            riktning: riktning.to_string(),
            antal: rader.len(),
            ore: samma.then(|| Ore(senast.ore.abs())),
            senast,
        });
    }
    ut.sort_by_key(|a| std::cmp::Reverse(a.antal));
    ut.truncate(20);
    Ok(ut)
}
