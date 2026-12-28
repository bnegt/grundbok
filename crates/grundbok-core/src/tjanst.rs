//! Bokföringens kärnregler: `bokfor()` är enda vägen in för nya verifikationer.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqliteConnection};

use crate::ctx::ForetagCtx;
use crate::db::{Db, SkrivTx};
use crate::foretag::{alla_konton, ar_for_tx, hamta_foretag, Konto, Rakenskapsar};
use crate::kontoplan;
use crate::types::{avrunda_kvot, Bolagsform, Fel, Ore, Result};

/// 5 kap. 7 § BFL kräver motpart. Interna bokslutsposter använder denna konvention.
pub const INTERN: &str = "Internt, ingen motpart";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NyRad {
    pub konto: u16,
    pub ore: Ore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NyVerifikation {
    pub datum: NaiveDate,
    pub text: String,
    pub motpart: String,
    pub hanvisning: String,
    pub kalla: String,
    pub rader: Vec<NyRad>,
    pub rattar_id: Option<i64>,
    pub i_last_period: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Verifikation {
    pub id: i64,
    pub ar_id: i64,
    pub serie: String,
    pub nummer: i64,
    pub datum: String,
    pub text: String,
    pub motpart: String,
    pub hanvisning: String,
    pub kalla: String,
    pub rattar_id: Option<i64>,
    pub skapad: String,
    pub skapad_av_id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct VerifikationRad {
    pub id: i64,
    pub verifikation_id: i64,
    pub konto_id: i64,
    pub ore: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifikationMedRader {
    pub verifikation: Verifikation,
    pub ar_etikett: String,
    pub nr: String,
    pub omslutning: Ore,
    pub rader: Vec<VerifikationRad>,
}

/// Förhandsgranskning vid provkörning (`provkor()`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProvkorResultat {
    pub datum: NaiveDate,
    pub text: String,
    pub motpart: String,
    pub kalla: String,
    pub omslutning: Ore,
    pub rader: Vec<ProvkorRad>,
}

impl ProvkorResultat {
    /// Visar en verifikation som bokförts i en transaktion som rullas tillbaka.
    pub(crate) fn fran(
        datum: NaiveDate,
        ver: VerifikationMedRader,
        konton: &BTreeMap<u16, Konto>,
    ) -> Self {
        let rader = ver
            .rader
            .iter()
            .map(|r| {
                let konto = r.konto_id as u16;
                ProvkorRad {
                    konto,
                    kontonamn: konton.get(&konto).map(|k| k.namn.clone()).unwrap_or_default(),
                    ore: Ore(r.ore),
                }
            })
            .collect();
        Self {
            datum,
            text: ver.verifikation.text,
            motpart: ver.verifikation.motpart,
            kalla: ver.verifikation.kalla,
            omslutning: ver.omslutning,
            rader,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProvkorRad {
    pub konto: u16,
    pub kontonamn: String,
    pub ore: Ore,
}

fn ar_momsneutral(konton: &BTreeMap<u16, Konto>, nummer: &[u16]) -> bool {
    !nummer.iter().any(|&n| {
        konton.get(&n).is_some_and(|k| !k.momskod.is_empty())
            || matches!(n, kontoplan::MOMSKONTO | 1650 | kontoplan::SKATTEKONTO)
            || (2600..=2699).contains(&n)
            || (1900..=1999).contains(&n)
    })
}

fn validera_indata(
    indata: &NyVerifikation,
    konton: &BTreeMap<u16, Konto>,
) -> Result<Vec<NyRad>> {
    let text = indata.text.trim();
    if text.is_empty() {
        return Err(Fel::regel("Skriv vad verifikationen gäller"));
    }
    let rader: Vec<NyRad> = indata
        .rader
        .iter()
        .filter(|r| !r.ore.is_zero())
        .cloned()
        .collect();
    if rader.len() < 2 {
        return Err(Fel::regel("En verifikation behöver minst två rader med belopp"));
    }
    if indata.motpart.trim().is_empty() {
        return Err(Fel::regel(
            "Fyll i motpart: vem affärshändelsen gäller med. Det krävs av bokföringslagen.",
        ));
    }
    let summa: Ore = rader.iter().map(|r| r.ore).sum();
    if !summa.is_zero() {
        return Err(Fel::regel(format!(
            "Debet och kredit är inte lika. Det skiljer {} kr.",
            summa.abs().kr()
        )));
    }
    if indata.datum > crate::types::idag() {
        return Err(Fel::regel("Datumet ligger i framtiden"));
    }
    for r in &rader {
        let Some(k) = konton.get(&r.konto) else {
            return Err(Fel::regel(format!(
                "Konto {} finns inte i kontoplanen",
                r.konto
            )));
        };
        if !k.aktiv && indata.rattar_id.is_none() {
            return Err(Fel::regel(format!("Konto {} är avstängt", r.konto)));
        }
    }
    Ok(rader)
}

/// Provkör en verifikation utan att spara något i databasen (Princip #5).
///
/// Bokför på riktigt och rullar sedan tillbaka. Därmed gäller exakt samma kontroller som i `bokfor()`,
/// till exempel låst period, avslutat år och år som inte kan skapas.
pub async fn provkor(
    db: &Db,
    ctx: &ForetagCtx,
    indata: &NyVerifikation,
) -> Result<ProvkorResultat> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "bokfor_verifikation").await?;
    let ver = bokfor_tx(&mut tx, &konton, ctx, indata).await?;
    tx.rollback().await?;
    Ok(ProvkorResultat::fran(indata.datum, ver, &konton))
}

/// Bokför en verifikation inom en pågående skrivtransaktion (`BEGIN IMMEDIATE`).
///
/// Används av `bokfor()` samt av sammansatta operationer som `ratta()` för att garantera allt-eller-inget.
pub(crate) async fn bokfor_tx(
    tx: &mut SkrivTx<'_>,
    konton: &BTreeMap<u16, Konto>,
    ctx: &ForetagCtx,
    indata: &NyVerifikation,
) -> Result<VerifikationMedRader> {
    let rader = validera_indata(indata, konton)?;
    // Periodiseringar räknas inte med i momsen och får bokföras i en låst period, så källan är inte fri att välja
    let periodisering = indata.kalla == crate::periodisering::KALLA;
    if periodisering && !indata.i_last_period {
        return Err(Fel::regel("En periodisering bokförs med kommandot bokfor_periodisering"));
    }

    let ar = ar_for_tx(tx, ctx.id(), indata.datum).await?;
    if ar.stangt {
        return Err(Fel::regel(format!(
            "Räkenskapsåret {} är avslutat",
            ar.etikett()
        )));
    }

    let ar_slut = ar.slut_date()?;
    let kontonr: Vec<u16> = rader.iter().map(|r| r.konto).collect();
    let bokslut_ok = (indata.i_last_period
        || (indata.kalla == "bokslut" && indata.datum == ar_slut))
        && ar_momsneutral(konton, &kontonr);
    if let Some(ref last_str) = ar.last_till {
        let last = NaiveDate::parse_from_str(last_str, "%Y-%m-%d")
            .map_err(|_| Fel::regel("Ogiltigt låsdatum"))?;
        if indata.datum <= last && !(indata.kalla == "avskrivning" || periodisering || bokslut_ok) {
            return Err(Fel::regel(format!(
                "Perioden till och med {last_str} är låst. Välj ett senare datum."
            )));
        }
    }

    // Räkna upp verifikationsnummer atomärt under skrivlås
    let nummer = ar.nasta_vernr;
    sqlx::query("UPDATE rakenskapsar SET nasta_vernr = nasta_vernr + 1 WHERE id = ?")
        .bind(ar.id)
        .execute(&mut **tx)
        .await?;

    let text: String = indata.text.trim().chars().take(200).collect();
    let motpart: String = indata.motpart.trim().chars().take(120).collect();
    let hanvisning: String = indata.hanvisning.trim().chars().take(200).collect();

    let res = sqlx::query(
        "INSERT INTO verifikation (ar_id, serie, nummer, datum, text, motpart, hanvisning, kalla, rattar_id, skapad_av_id) \
         VALUES (?, 'A', ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(ar.id)
    .bind(nummer)
    .bind(indata.datum.format("%Y-%m-%d").to_string())
    .bind(&text)
    .bind(&motpart)
    .bind(&hanvisning)
    .bind(&indata.kalla)
    .bind(indata.rattar_id)
    .bind(ctx.actor.user_id)
    .execute(&mut **tx)
    .await?;
    let ver_id = res.last_insert_rowid();

    let mut sparade_rader = Vec::with_capacity(rader.len());
    for r in &rader {
        let r_res = sqlx::query(
            "INSERT INTO verifikationrad (verifikation_id, konto_id, ore) VALUES (?, ?, ?)",
        )
        .bind(ver_id)
        .bind(i64::from(r.konto))
        .bind(r.ore.raw())
        .execute(&mut **tx)
        .await?;
        sparade_rader.push(VerifikationRad {
            id: r_res.last_insert_rowid(),
            verifikation_id: ver_id,
            konto_id: i64::from(r.konto),
            ore: r.ore.raw(),
        });
    }

    let ver: Verifikation = sqlx::query_as("SELECT * FROM verifikation WHERE id = ?")
        .bind(ver_id)
        .fetch_one(&mut **tx)
        .await?;

    let nr = format!("{}-{}{}", ar.etikett(), ver.serie, ver.nummer);

    let omslutning = sparade_rader
        .iter()
        .filter(|r| r.ore > 0)
        .map(|r| Ore(r.ore))
        .sum();
    Ok(VerifikationMedRader {
        verifikation: ver,
        ar_etikett: ar.etikett(),
        nr,
        omslutning,
        rader: sparade_rader,
    })
}

/// Skapar en verifikation i obruten nummerserie (enda vägen in – Princip #2).
pub async fn bokfor(
    db: &Db,
    ctx: &ForetagCtx,
    indata: &NyVerifikation,
) -> Result<VerifikationMedRader> {
    bokfor_med_underlag(db, ctx, indata, &[]).await
}

/// Som [`bokfor`], och kopplar underlagen i samma transaktion. Saknas något av dem bokförs inget.
pub async fn bokfor_med_underlag(
    db: &Db,
    ctx: &ForetagCtx,
    indata: &NyVerifikation,
    underlag_ids: &[i64],
) -> Result<VerifikationMedRader> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "bokfor_verifikation").await?;
    let res = bokfor_tx(&mut tx, &konton, ctx, indata).await?;
    for id in underlag_ids {
        crate::underlag::koppla_underlag_tx(&mut tx, ctx, res.verifikation.id, *id).await?;
    }
    tx.commit().await?;
    Ok(res)
}

fn kan_rattas_statiskt(ver: &Verifikation) -> Option<String> {
    match ver.kalla.as_str() {
        "moms" => {
            return Some(
                "Återkalla momsperioden i stället, under Rapporter → Moms.".to_string(),
            )
        }
        "arsavslut" => return Some("Årsavslutet kan inte rättas.".to_string()),
        crate::periodisering::KALLA => {
            return Some("Ångra periodiseringen i stället, under Bokslut → Periodisering.".to_string())
        }
        "utfardad" => {
            return Some(
                "En utfärdad faktura rättas med en kreditfaktura.".to_string(),
            )
        }
        _ => {}
    }
    if ver.rattar_id.is_some() {
        return Some(
            "Det här är redan en rättelse. Bokför en ny verifikation i stället.".to_string(),
        );
    }
    None
}

pub(crate) async fn kan_rattas_i(conn: &mut SqliteConnection, ver: &Verifikation) -> Result<Option<String>> {
    if let Some(hinder) = kan_rattas_statiskt(ver) {
        return Ok(Some(hinder));
    }
    let redan: Option<(i64,)> = sqlx::query_as("SELECT id FROM verifikation WHERE rattar_id = ? LIMIT 1")
        .bind(ver.id)
        .fetch_optional(&mut *conn)
        .await?;
    if redan.is_some() {
        return Ok(Some("Verifikationen är redan rättad.".to_string()));
    }
    crate::periodisering::rattelsehinder(conn, ver.id).await
}

/// Kontrollerar om en verifikation kan rättas. Returnerar `None` om OK, annars orsaken.
pub async fn kan_rattas(db: &Db, ver: &Verifikation) -> Result<Option<String>> {
    kan_rattas_i(&mut *db.pool().acquire().await?, ver).await
}

/// Rättar en verifikation genom att skapa en vändande verifikation (och valfritt en ny ersättande)
/// i en enda atomär transaktion tillsammans med makulering av kopplingar.
pub async fn ratta(
    db: &Db,
    ctx: &ForetagCtx,
    ver_id: i64,
    datum: Option<NaiveDate>,
    nya_rader: Option<Vec<NyRad>>,
    ny_text: Option<String>,
) -> Result<(VerifikationMedRader, Option<VerifikationMedRader>)> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "ratta_verifikation").await?;

    let ut = ratta_tx(&mut tx, &konton, ctx, ver_id, datum, nya_rader, ny_text).await?;
    tx.commit().await?;
    Ok(ut)
}

/// Visar vändningen och den nya verifikationen från [`ratta`] utan att spara något.
pub async fn provkor_ratta(
    db: &Db,
    ctx: &ForetagCtx,
    ver_id: i64,
    datum: Option<NaiveDate>,
    nya_rader: Option<Vec<NyRad>>,
    ny_text: Option<String>,
) -> Result<(ProvkorResultat, Option<ProvkorResultat>)> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "ratta_verifikation").await?;
    let (vandning, ny) = ratta_tx(&mut tx, &konton, ctx, ver_id, datum, nya_rader, ny_text).await?;
    tx.rollback().await?;
    let visa = |v: VerifikationMedRader| {
        let datum = NaiveDate::parse_from_str(&v.verifikation.datum, "%Y-%m-%d")
            .map_err(|_| Fel::regel("Ogiltigt verifikationsdatum"))?;
        Ok::<_, Fel>(ProvkorResultat::fran(datum, v, &konton))
    };
    Ok((visa(vandning)?, ny.map(visa).transpose()?))
}

/// Som `ratta()`, men inom en pågående transaktion.
pub(crate) async fn ratta_tx(
    tx: &mut SkrivTx<'_>,
    konton: &BTreeMap<u16, Konto>,
    ctx: &ForetagCtx,
    ver_id: i64,
    datum: Option<NaiveDate>,
    nya_rader: Option<Vec<NyRad>>,
    ny_text: Option<String>,
) -> Result<(VerifikationMedRader, Option<VerifikationMedRader>)> {
    let ver: Verifikation = sqlx::query_as(
        "SELECT v.* FROM verifikation v \
         JOIN rakenskapsar a ON a.id = v.ar_id \
         WHERE v.id = ? AND a.foretag_id = ?",
    )
    .bind(ver_id)
    .bind(ctx.id())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| Fel::saknas("Verifikationen finns inte"))?;

    if let Some(hinder) = kan_rattas_i(tx, &ver).await? {
        return Err(Fel::regel(hinder));
    }

    let ar: Rakenskapsar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?")
        .bind(ver.ar_id)
        .fetch_one(&mut **tx)
        .await?;
    let ver_datum = NaiveDate::parse_from_str(&ver.datum, "%Y-%m-%d")
        .map_err(|_| Fel::regel("Ogiltigt verifikationsdatum"))?;
    let ratt_datum = datum.unwrap_or_else(crate::types::idag);
    if ratt_datum < ver_datum {
        return Err(Fel::regel(
            "Rättelsen kan inte ha tidigare datum än verifikationen den rättar",
        ));
    }

    crate::inventarier::aterstall_vid_rattelse(tx, ctx, ver.id, ratt_datum, nya_rader.is_some()).await?;
    let avskrivning = ver.kalla == "avskrivning";
    if avskrivning && nya_rader.is_none() {
        crate::inventarier::glom_avskrivning(tx, &ar, ratt_datum).await?;
    }

    let gamla_rader: Vec<VerifikationRad> =
        sqlx::query_as("SELECT * FROM verifikationrad WHERE verifikation_id = ? ORDER BY id")
            .bind(ver.id)
            .fetch_all(&mut **tx)
            .await?;

    let gamla_agarskulder: Vec<(Option<i64>, String, String, i64)> = sqlx::query_as(
        "SELECT person_id, namn, slag, ore FROM agarskuld WHERE verifikation_id = ? AND foretag_id = ? ORDER BY id",
    )
    .bind(ver.id)
    .bind(ctx.id())
    .fetch_all(&mut **tx)
    .await?;

    let aktiva_kopplingar: Vec<(Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT faktura_id, underlag_id FROM koppling WHERE verifikation_id = ? AND makulerad = 0 ORDER BY id",
    )
    .bind(ver.id)
    .fetch_all(&mut **tx)
    .await?;

    let ver_nr = format!("{}-{}{}", ar.etikett(), ver.serie, ver.nummer);
    let motpart = if ver.motpart.is_empty() {
        INTERN.to_string()
    } else {
        ver.motpart.clone()
    };

    let vandning = bokfor_tx(
        tx,
        konton,
        ctx,
        &NyVerifikation {
            datum: ratt_datum,
            text: format!("Rättelse av {ver_nr}: {}", ver.text),
            motpart: motpart.clone(),
            hanvisning: format!("Rättar {ver_nr}"),
            kalla: "rattelse".to_string(),
            rader: gamla_rader
                .iter()
                .map(|r| NyRad {
                    konto: r.konto_id as u16,
                    ore: Ore(-r.ore),
                })
                .collect(),
            rattar_id: Some(ver.id),
            // En avskrivning får bokföras i en låst momsperiod och därför också vändas där
            i_last_period: avskrivning,
        },
    )
    .await?;

    for (person_id, namn, _slag, ore) in &gamla_agarskulder {
        sqlx::query(
            "INSERT INTO agarskuld (foretag_id, verifikation_id, person_id, namn, slag, ore) \
             VALUES (?, ?, ?, ?, 'rattelse', ?)",
        )
        .bind(ctx.id())
        .bind(vandning.verifikation.id)
        .bind(person_id)
        .bind(namn)
        .bind(-ore)
        .execute(&mut **tx)
        .await?;
    }

    let ny = if let Some(rader) = nya_rader {
        let ersatt = bokfor_tx(
            tx,
            konton,
            ctx,
            &NyVerifikation {
                datum: ratt_datum,
                text: ny_text.unwrap_or_else(|| ver.text.clone()),
                motpart,
                hanvisning: format!("Ersätter {ver_nr}. {}", ver.hanvisning)
                    .trim()
                    .to_string(),
                kalla: ver.kalla.clone(),
                rader,
                rattar_id: None,
                i_last_period: false,
            },
        )
        .await?;
        if let Some((person_id, namn, slag, _)) = gamla_agarskulder.first() {
            let ny_2893: i64 = ersatt
                .rader
                .iter()
                .filter(|r| r.konto_id == i64::from(kontoplan::AGARSKULD))
                .map(|r| r.ore)
                .sum();
            if ny_2893 != 0 {
                let ny_slag = if ny_2893 > 0 {
                    "aterbetalning"
                } else if slag == "lan" {
                    "lan"
                } else {
                    "utlagg"
                };
                sqlx::query(
                    "INSERT INTO agarskuld (foretag_id, verifikation_id, person_id, namn, slag, ore) \
                     VALUES (?, ?, ?, ?, ?, ?)",
                )
                .bind(ctx.id())
                .bind(ersatt.verifikation.id)
                .bind(person_id)
                .bind(namn)
                .bind(ny_slag)
                .bind(ny_2893)
                .execute(&mut **tx)
                .await?;
            }
        }
        Some(ersatt)
    } else {
        None
    };

    // Makulera aktiva kopplingar på den rättade verifikationen i samma transaktion
    sqlx::query("UPDATE koppling SET makulerad = 1 WHERE verifikation_id = ? AND makulerad = 0")
        .bind(ver.id)
        .execute(&mut **tx)
        .await?;

    // Underlagen och perioderna följer med till den ersättande verifikationen
    if let Some(ref ersatt) = ny {
        crate::periodisering::flytta_till(tx, ctx, ver.id, ersatt).await?;
        for (faktura_id, underlag_id) in &aktiva_kopplingar {
            sqlx::query(
                "INSERT INTO koppling (verifikation_id, faktura_id, underlag_id, skapad_av_id) \
                 VALUES (?, ?, ?, ?)",
            )
            .bind(ersatt.verifikation.id)
            .bind(faktura_id)
            .bind(underlag_id)
            .bind(ctx.actor.user_id)
            .execute(&mut **tx)
            .await?;
        }
    } else {
        // Ren vändning: kvitton utan annan aktiv koppling blir åter obokförda
        for underlag_id in aktiva_kopplingar.iter().filter_map(|(_, u)| *u) {
            sqlx::query(
                "UPDATE underlag SET status = 'ny' \
                 WHERE id = ? AND foretag_id = ? AND status = 'bokford' \
                   AND NOT EXISTS (SELECT 1 FROM koppling WHERE underlag_id = ? AND makulerad = 0)",
            )
            .bind(underlag_id)
            .bind(ctx.id())
            .bind(underlag_id)
            .execute(&mut **tx)
            .await?;
        }
    }
    // En rättad betalning öppnar skulden igen
    for underlag_id in aktiva_kopplingar.iter().filter_map(|(_, u)| *u) {
        crate::betalning::uppdatera_betalstatus_tx(tx, ctx.id(), underlag_id).await?;
    }

    // Uppdatera eventuell bankrad: peka på ersättaren eller återställ till 'ny' vid ren vändning
    if let Some(ref ersatt) = ny {
        sqlx::query(
            "UPDATE banktransaktion SET verifikation_id = ? \
             WHERE verifikation_id = ? AND status = 'bokford'",
        )
        .bind(ersatt.verifikation.id)
        .bind(ver.id)
        .execute(&mut **tx)
        .await?;
    } else {
        sqlx::query(
            "UPDATE banktransaktion SET status = 'ny', verifikation_id = NULL \
             WHERE verifikation_id = ? AND status = 'bokford'",
        )
        .bind(ver.id)
        .execute(&mut **tx)
        .await?;
    }

    Ok((vandning, ny))
}

/// Summerar rörelser per konto under ett räkenskapsår (valfritt filtrerat på datum och källor).
pub async fn rorelser(
    db: &Db,
    ar_id: i64,
    fran: Option<NaiveDate>,
    tom: Option<NaiveDate>,
    utom_arsavslut: bool,
) -> Result<BTreeMap<u16, Ore>> {
    let mut sql = String::from(
        "SELECT r.konto_id, SUM(r.ore) as s \
         FROM verifikationrad r \
         JOIN verifikation v ON v.id = r.verifikation_id \
         WHERE v.ar_id = ?",
    );
    if fran.is_some() {
        sql.push_str(" AND v.datum >= ?");
    }
    if tom.is_some() {
        sql.push_str(" AND v.datum <= ?");
    }
    if utom_arsavslut {
        sql.push_str(" AND v.kalla <> 'arsavslut'");
    }
    sql.push_str(" GROUP BY r.konto_id HAVING s <> 0");

    let mut q = sqlx::query_as::<_, (i64, i64)>(&sql).bind(ar_id);
    if let Some(f) = fran {
        q = q.bind(f.format("%Y-%m-%d").to_string());
    }
    if let Some(t) = tom {
        q = q.bind(t.format("%Y-%m-%d").to_string());
    }
    let rows = q.fetch_all(db.pool()).await?;
    Ok(rows
        .into_iter()
        .map(|(k, s)| (k as u16, Ore(s)))
        .collect())
}

/// Föregående räkenskapsår (slutar dagen före `ar.start`).
pub async fn foregaende_ar(db: &Db, ar: &Rakenskapsar) -> Result<Option<Rakenskapsar>> {
    let fore_slut = (ar.start_date()? - chrono::Duration::days(1))
        .format("%Y-%m-%d")
        .to_string();
    let res = sqlx::query_as::<_, Rakenskapsar>(
        "SELECT * FROM rakenskapsar WHERE foretag_id = ? AND slut = ? LIMIT 1",
    )
    .bind(ar.foretag_id)
    .bind(fore_slut)
    .fetch_optional(db.pool())
    .await?;
    Ok(res)
}

/// Ingående balans för ett räkenskapsår (från `ingaendebalans` första året, annars från föregående års UB).
pub async fn ingaende(db: &Db, ar: &Rakenskapsar) -> Result<BTreeMap<u16, Ore>> {
    // Iterativ kedja bakåt för att undvika rekursiv async fn
    let mut kedja = vec![ar.clone()];
    while let Some(fore) = foregaende_ar(db, kedja.last().unwrap()).await? {
        kedja.push(fore);
    }
    kedja.reverse();

    let foretag = hamta_foretag(db, ar.foretag_id).await?;
    let mut ib: BTreeMap<u16, Ore> = BTreeMap::new();

    for (idx, a) in kedja.iter().enumerate() {
        if idx == 0 {
            let rows: Vec<(i64, i64)> =
                sqlx::query_as("SELECT konto_id, ore FROM ingaendebalans WHERE ar_id = ? AND ore <> 0")
                    .bind(a.id)
                    .fetch_all(db.pool())
                    .await?;
            for (k, o) in rows {
                ib.insert(k as u16, Ore(o));
            }
        } else {
            let fore = &kedja[idx - 1];
            let ror = rorelser(db, fore.id, None, None, false).await?;
            let mut ub = ib.clone();
            for (&k, &o) in &ror {
                if k < 3000 {
                    *ub.entry(k).or_insert(Ore::ZERO) += o;
                }
            }
            let kvar: Ore = ror
                .iter()
                .filter(|(&k, _)| k >= 3000)
                .map(|(_, &o)| o)
                .sum();
            let mut ny_ib: BTreeMap<u16, Ore> = BTreeMap::new();
            for (k, o) in ub {
                if o.is_zero() {
                    continue;
                }
                let mal = kapitalkonto(k, foretag.bolagsform());
                *ny_ib.entry(mal).or_insert(Ore::ZERO) += o;
            }
            let delagare = if foretag.bolagsform().har_delagare() && !kvar.is_zero() {
                crate::delagare::alla(&mut *db.pool().acquire().await?, foretag.id).await?
            } else {
                Vec::new()
            };
            if !delagare.is_empty() {
                // Förra året är inte avslutat än, så delägarnas delar är preliminära
                for (plats, ore) in crate::delagare::fordela(fore, &delagare, kvar) {
                    let mal = kontoplan::delagarkonto(plats, "kapital").unwrap_or(kontoplan::EGET_KAPITAL);
                    *ny_ib.entry(mal).or_insert(Ore::ZERO) += ore;
                }
            } else if !kvar.is_zero() {
                let mal = match foretag.bolagsform() {
                    Bolagsform::Ab => kontoplan::FOREGAENDE_RESULTAT,
                    Bolagsform::Enskild | Bolagsform::Hb | Bolagsform::Kb => kontoplan::EGET_KAPITAL,
                };
                *ny_ib.entry(mal).or_insert(Ore::ZERO) += kvar;
            }
            ny_ib.retain(|_, v| !v.is_zero());
            ib = ny_ib;
        }
    }
    Ok(ib)
}

fn kapitalkonto(konto: u16, form: Bolagsform) -> u16 {
    match form {
        Bolagsform::Ab => {
            if konto == kontoplan::ARETS_RESULTAT_AB {
                kontoplan::FOREGAENDE_RESULTAT
            } else {
                konto
            }
        }
        Bolagsform::Enskild | Bolagsform::Hb | Bolagsform::Kb => {
            if (2010..=2049).contains(&konto) {
                (konto / 10) * 10
            } else {
                konto
            }
        }
    }
}

/// Utgående balans för balanskonton (1000–2999).
pub async fn utgaende(db: &Db, ar: &Rakenskapsar) -> Result<BTreeMap<u16, Ore>> {
    let mut ut = ingaende(db, ar).await?;
    for (k, o) in rorelser(db, ar.id, None, None, false).await? {
        if k < 3000 {
            *ut.entry(k).or_insert(Ore::ZERO) += o;
        }
    }
    ut.retain(|_, v| !v.is_zero());
    Ok(ut)
}

/// Årets resultat som det är bokfört inom en pågående skrivtransaktion (vinst är minus, före årsavslut).
pub(crate) async fn resultat_tx(
    conn: &mut SqliteConnection,
    ar_id: i64,
) -> Result<Ore> {
    let (summa,): (i64,) = sqlx::query_as(
        "SELECT COALESCE(SUM(r.ore), 0) \
         FROM verifikationrad r \
         JOIN verifikation v ON v.id = r.verifikation_id \
         WHERE v.ar_id = ? AND v.kalla <> 'arsavslut' AND r.konto_id >= 3000",
    )
    .bind(ar_id)
    .fetch_one(conn)
    .await?;
    Ok(Ore(summa))
}

/// Årets resultat som det är bokfört (vinst är minus, före årsavslut).
pub async fn resultat(db: &Db, ar_id: i64) -> Result<Ore> {
    let ror = rorelser(db, ar_id, None, None, true).await?;
    Ok(ror
        .into_iter()
        .filter(|(k, _)| *k >= 3000)
        .map(|(_, o)| o)
        .sum())
}

/// Beräknar momsdeklarationens rutor (i hela kronor, öretal strukna mot noll enligt 22 kap. 1 § SFF) för en period.
pub async fn momsrutor(
    db: &Db,
    foretag_id: i64,
    fran: NaiveDate,
    tom: NaiveDate,
) -> Result<BTreeMap<String, i64>> {
    let konton = alla_konton(db, foretag_id).await?;
    let mut anslutning = db.pool().acquire().await?;
    momsrutor_fran(&mut anslutning, &konton, foretag_id, fran, tom).await
}

/// Som `momsrutor()`, men läser genom en given anslutning, till exempel en pågående transaktion.
pub(crate) async fn momsrutor_fran(
    anslutning: &mut SqliteConnection,
    konton: &BTreeMap<u16, Konto>,
    foretag_id: i64,
    fran: NaiveDate,
    tom: NaiveDate,
) -> Result<BTreeMap<String, i64>> {
    let rows: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT r.konto_id, SUM(r.ore) as s \
         FROM verifikationrad r \
         JOIN verifikation v ON v.id = r.verifikation_id \
         JOIN rakenskapsar a ON a.id = v.ar_id \
         WHERE a.foretag_id = ? AND v.datum >= ? AND v.datum <= ? AND v.kalla NOT IN ('moms', 'periodisering') \
         GROUP BY r.konto_id",
    )
    .bind(foretag_id)
    .bind(fran.format("%Y-%m-%d").to_string())
    .bind(tom.format("%Y-%m-%d").to_string())
    .fetch_all(&mut *anslutning)
    .await?;

    let mut ore_per_ruta: BTreeMap<String, i64> = BTreeMap::new();
    for (konto_id, summa) in rows {
        if let Some(k) = konton.get(&(konto_id as u16)) {
            if !k.momskod.is_empty() {
                let tecken = if kontoplan::is_debetruta(&k.momskod) {
                    summa
                } else {
                    -summa
                };
                *ore_per_ruta.entry(k.momskod.clone()).or_insert(0) += tecken;
            }
        }
    }

    // Konstaterad momspliktig kundförlust (6351) minskar beskattningsunderlaget i ruta 05;
    // en rättelse av kundförlusten (v.rattar_id -> kalla = 'kundforlust') lägger tillbaka det.
    let (kundforlust_6351,): (Option<i64>,) = sqlx::query_as(
        "SELECT SUM(r.ore) \
         FROM verifikationrad r \
         JOIN verifikation v ON v.id = r.verifikation_id \
         JOIN rakenskapsar a ON a.id = v.ar_id \
         LEFT JOIN verifikation orig ON orig.id = v.rattar_id \
         WHERE a.foretag_id = ? AND v.datum >= ? AND v.datum <= ? \
           AND r.konto_id = ? \
           AND (v.kalla = 'kundforlust' OR orig.kalla = 'kundforlust') \
           AND EXISTS ( \
               SELECT 1 FROM verifikationrad rm \
               WHERE rm.verifikation_id = v.id AND rm.konto_id IN (2611, 2621, 2631) \
           )",
    )
    .bind(foretag_id)
    .bind(fran.format("%Y-%m-%d").to_string())
    .bind(tom.format("%Y-%m-%d").to_string())
    .bind(i64::from(kontoplan::KUNDFORLUST))
    .fetch_one(&mut *anslutning)
    .await?;
    if let Some(kf) = kundforlust_6351 {
        *ore_per_ruta.entry("05".to_string()).or_insert(0) -= kf;
    }

    let mut rutor: BTreeMap<String, i64> = BTreeMap::new();
    for &(kod, _) in kontoplan::RUTOR {
        if kod == "49" {
            continue;
        }
        let ore = *ore_per_ruta.get(kod).unwrap_or(&0);
        // Stryk öretal mot noll (22 kap. 1 § skatteförfarandeförordningen)
        let kr = ore / 100;
        rutor.insert(kod.to_string(), kr);
    }
    let utgaende_moms: i64 = ["10", "11", "12", "30", "31", "32"]
        .iter()
        .map(|k| *rutor.get(*k).unwrap_or(&0))
        .sum();
    let ingaende_moms = *rutor.get("48").unwrap_or(&0);
    rutor.insert("49".to_string(), utgaende_moms - ingaende_moms);
    Ok(rutor)
}

/// Beräknar moms på nettobelopp (heltalsavrundning half-away-from-zero).
pub fn moms_pa(netto: Ore, sats: u8) -> Ore {
    Ore(avrunda_kvot(i128::from(netto.raw()) * i128::from(sats), 100))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifikationRef {
    pub id: i64,
    pub nr: String,
    pub datum: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifikationRadMedNamn {
    pub id: i64,
    pub konto_id: i64,
    pub kontonamn: String,
    pub ore: Ore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifikationDetalj {
    pub verifikation: Verifikation,
    pub ar_etikett: String,
    pub nr: String,
    pub omslutning: Ore,
    pub rader: Vec<VerifikationRadMedNamn>,
    pub underlag: Vec<crate::underlag::Underlag>,
    #[serde(default)]
    pub kopplingar: Vec<crate::underlag::KopplingInfo>,
    pub rattar: Option<VerifikationRef>,
    pub rattas_av: Vec<VerifikationRef>,
    /// Perioderna som är satta på raderna.
    #[serde(default)]
    pub perioder: Vec<crate::periodisering::Periodisering>,
    /// Om raderna får märkas med en period.
    #[serde(default)]
    pub kan_periodiseras: bool,
}

/// En verifikation i en lista.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct VerifikationListrad {
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub verifikation: Verifikation,
    #[sqlx(default)]
    pub nr: String,
    pub omslutning: i64,
    pub antal_underlag: i64,
}

/// Ett belopp i en sökning, till exempel `1 250,50` eller `1250 kr`. Tecknet spelar ingen roll.
fn sokt_belopp(sok: &str) -> Option<i64> {
    let s: String = sok.chars().filter(|c| !c.is_whitespace()).collect();
    let s = s.strip_suffix("kr").unwrap_or(&s);
    let s = s.strip_prefix(['-', '−']).unwrap_or(s);
    let (kronor, oren) = s.split_once([',', '.']).unwrap_or((s, "0"));
    let siffror = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    if !siffror(kronor) || !siffror(oren) || oren.len() > 2 {
        return None;
    }
    let oren = oren.parse::<i64>().ok()? * if oren.len() == 1 { 10 } else { 1 };
    kronor.parse::<i64>().ok()?.checked_mul(100)?.checked_add(oren)
}

#[derive(Debug, Clone, Default)]
pub struct VerifikationFilter {
    /// Söker i text, motpart, hänvisning och nummer, och bland radernas belopp.
    pub sok: Option<String>,
    pub fran: Option<NaiveDate>,
    pub tom: Option<NaiveDate>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// Hämtar en enskild verifikation med dess kontorader, kopplade underlag samt vad den rättar eller rättas av.
pub async fn hamta_verifikation(
    db: &Db,
    foretag_id: i64,
    verifikation_id: i64,
) -> Result<VerifikationDetalj> {
    let ver: Verifikation = sqlx::query_as(
        "SELECT v.* FROM verifikation v \
         JOIN rakenskapsar a ON a.id = v.ar_id \
         WHERE v.id = ? AND a.foretag_id = ?",
    )
    .bind(verifikation_id)
    .bind(foretag_id)
    .fetch_optional(db.pool())
    .await?
    .ok_or_else(|| Fel::saknas(format!("Verifikation {verifikation_id} hittades inte")))?;

    let ar: Rakenskapsar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?")
        .bind(ver.ar_id)
        .fetch_one(db.pool())
        .await?;
    let ar_etikett = ar.etikett();
    let nr = format!("{ar_etikett}-{}{}", ver.serie, ver.nummer);

    let konton = alla_konton(db, foretag_id).await?;
    let ra_rader: Vec<VerifikationRad> = sqlx::query_as(
        "SELECT * FROM verifikationrad WHERE verifikation_id = ? ORDER BY id",
    )
    .bind(ver.id)
    .fetch_all(db.pool())
    .await?;

    let omslutning = Ore(ra_rader.iter().filter(|r| r.ore > 0).map(|r| r.ore).sum());
    let rader = ra_rader
        .into_iter()
        .map(|r| {
            let kontonamn = konton
                .get(&(r.konto_id as u16))
                .map(|k| k.namn.clone())
                .unwrap_or_default();
            VerifikationRadMedNamn {
                id: r.id,
                konto_id: r.konto_id,
                kontonamn,
                ore: Ore(r.ore),
            }
        })
        .collect();

    let underlag = crate::underlag::for_verifikation(db, foretag_id, ver.id).await?;
    let kopplingar = crate::underlag::kopplingar_for_verifikation(db, foretag_id, ver.id).await?;

    let rattar = if let Some(rid) = ver.rattar_id {
        let row: Option<(i64, String, i64, String, String, String, String)> = sqlx::query_as(
            "SELECT v.id, v.serie, v.nummer, v.datum, v.text, a.start, a.slut \
             FROM verifikation v \
             JOIN rakenskapsar a ON a.id = v.ar_id \
             WHERE v.id = ? AND a.foretag_id = ?",
        )
        .bind(rid)
        .bind(foretag_id)
        .fetch_optional(db.pool())
        .await?;
        row.map(|(id, serie, nummer, datum, text, start, slut)| {
            let etikett = ar_etikett_fran_str(&start, &slut);
            VerifikationRef {
                id,
                nr: format!("{etikett}-{serie}{nummer}"),
                datum,
                text,
            }
        })
    } else {
        None
    };

    let rattas_av_rows: Vec<(i64, String, i64, String, String, String, String)> = sqlx::query_as(
        "SELECT v.id, v.serie, v.nummer, v.datum, v.text, a.start, a.slut \
         FROM verifikation v \
         JOIN rakenskapsar a ON a.id = v.ar_id \
         WHERE v.rattar_id = ? AND a.foretag_id = ? \
         ORDER BY v.id",
    )
    .bind(ver.id)
    .bind(foretag_id)
    .fetch_all(db.pool())
    .await?;

    let rattas_av: Vec<VerifikationRef> = rattas_av_rows
        .into_iter()
        .map(|(id, serie, nummer, datum, text, start, slut)| {
            let etikett = ar_etikett_fran_str(&start, &slut);
            VerifikationRef {
                id,
                nr: format!("{etikett}-{serie}{nummer}"),
                datum,
                text,
            }
        })
        .collect();

    let perioder = crate::periodisering::for_verifikation(db, ver.id).await?;
    let kan_periodiseras = crate::periodisering::far_markas(&ver, !rattas_av.is_empty());
    Ok(VerifikationDetalj {
        perioder,
        kan_periodiseras,
        verifikation: ver,
        ar_etikett,
        nr,
        omslutning,
        rader,
        underlag,
        kopplingar,
        rattar,
        rattas_av,
    })
}

/// Samma etikett som [`Rakenskapsar::etikett`]: "2025", eller "2025/26" för ett brutet år.
fn ar_etikett_fran_str(start: &str, slut: &str) -> String {
    let s = start.get(..4).unwrap_or(start);
    match slut.get(..4) {
        Some(e) if e != s => format!("{s}/{}", &slut[2..4]),
        _ => s.to_string(),
    }
}

/// Listar verifikationer för ett räkenskapsår med valfri sökning, datumintervall och sidindelning.
pub async fn lista_verifikationer(
    db: &Db,
    ar_id: i64,
    filter: &VerifikationFilter,
) -> Result<Vec<VerifikationListrad>> {
    let ar: Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?").bind(ar_id).fetch_one(db.pool()).await?;
    let mut qb: sqlx::QueryBuilder<sqlx::Sqlite> =
        sqlx::QueryBuilder::new(
            "SELECT verifikation.*, \
             (SELECT COALESCE(SUM(MAX(ore, 0)), 0) FROM verifikationrad WHERE verifikation_id = verifikation.id) AS omslutning, \
             (SELECT COUNT(*) FROM koppling WHERE verifikation_id = verifikation.id AND makulerad = 0 \
              AND underlag_id IS NOT NULL) AS antal_underlag \
             FROM verifikation WHERE ar_id = ",
        );
    qb.push_bind(ar_id);

    if let Some(fran) = filter.fran {
        qb.push(" AND datum >= ");
        qb.push_bind(fran.format("%Y-%m-%d").to_string());
    }
    if let Some(tom) = filter.tom {
        qb.push(" AND datum <= ");
        qb.push_bind(tom.format("%Y-%m-%d").to_string());
    }
    if let Some(ref raw_sok) = filter.sok {
        let sok = raw_sok.trim();
        if !sok.is_empty() {
            // SQLite gör bara om A–Z till små bokstäver, så å, ä, ö och é måste bytas för sig
            let monster = format!("%{}%", sok.to_lowercase());
            for (i, falt) in ["text", "motpart", "hanvisning", "serie || nummer"].into_iter().enumerate() {
                qb.push(if i == 0 { " AND (" } else { " OR " });
                qb.push(format!(
                    "REPLACE(REPLACE(REPLACE(REPLACE(LOWER({falt}), 'Å', 'å'), 'Ä', 'ä'), 'Ö', 'ö'), 'É', 'é') LIKE "
                ));
                qb.push_bind(monster.clone());
            }
            if let Some(ore) = sokt_belopp(sok) {
                qb.push(" OR id IN (SELECT verifikation_id FROM verifikationrad WHERE ABS(ore) = ");
                qb.push_bind(ore);
                qb.push(")");
            }
            qb.push(")");
        }
    }

    qb.push(" ORDER BY serie, nummer DESC");

    match (filter.limit, filter.offset) {
        (Some(lim), Some(off)) => {
            qb.push(" LIMIT ");
            qb.push_bind(lim.max(0));
            qb.push(" OFFSET ");
            qb.push_bind(off.max(0));
        }
        (Some(lim), None) => {
            qb.push(" LIMIT ");
            qb.push_bind(lim.max(0));
        }
        (None, Some(off)) => {
            qb.push(" LIMIT -1 OFFSET ");
            qb.push_bind(off.max(0));
        }
        (None, None) => {}
    }

    let mut vers: Vec<VerifikationListrad> = qb.build_query_as().fetch_all(db.pool()).await?;
    for v in &mut vers {
        v.nr = format!("{}-{}{}", ar.etikett(), v.verifikation.serie, v.verifikation.nummer);
    }
    Ok(vers)
}
