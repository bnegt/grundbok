//! Förslag från Claude eller externa system (Princip #6: Claude föreslår, en person godkänner).
//!
//! Ett förslag är ett vanligt kommando som ännu inte har körts. När det lämnas körs det på riktigt i en transaktion som
//! rullas tillbaka, och utfallet sparas. Vid godkännandet körs det igen. Blir utfallet något annat än det som visats
//! bokförs inget.

use std::collections::BTreeMap;

use chrono::{NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{FromRow, SqliteConnection};

use crate::command::{betalkalla, Command};
use crate::ctx::ForetagCtx;
use crate::db::{Db, SkrivTx};
use crate::foretag::{alla_konton, Konto};
use crate::tjanst::{self, NyVerifikation, ProvkorResultat, VerifikationMedRader};
use crate::types::{idag, Fel, Result};
use crate::underlag::{self, KvittoBokforing};
use crate::{bank, betalning};

/// Fler förslag än så hinner ingen granska.
const MAX_VANTANDE: i64 = 200;

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Forslag {
    pub id: i64,
    pub foretag_id: i64,
    /// `ny`, `kvitto`, `bank` eller `rattelse`.
    pub slag: String,
    /// Kvittot, bankraden eller verifikationen som förslaget gäller.
    pub objekt: Option<i64>,
    /// Kommandot som körs vid godkännandet, som JSON.
    pub data: String,
    pub motivering: String,
    pub varning: String,
    /// Det som bokförs om förslaget godkänns ([`Utfall`] som JSON).
    pub resultat: String,
    pub fore: Option<String>,
    pub status: String,
    pub skapad: String,
    pub skapad_av_id: i64,
    pub via: String,
    pub nyckel: Option<i64>,
    pub avgjord: Option<String>,
    pub avgjord_av_id: Option<i64>,
    pub svar: String,
    pub verifikation_id: Option<i64>,
}

/// Vad ett förslag leder till.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Utfall {
    pub verifikationer: Vec<ProvkorResultat>,
    /// En verifikation som redan finns och som kvittot eller bankraden kopplas till.
    #[serde(default)]
    pub kopplas_till: Option<i64>,
    /// Kvittots uppgifter före och efter.
    #[serde(default)]
    pub underlag: Option<ForeEfter>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForeEfter {
    pub fore: Value,
    pub efter: Value,
}

/// Svaret när ett förslag har godkänts.
#[derive(Debug, Serialize)]
pub struct Godkannande {
    /// Den sista verifikationen. Saknas om förslaget inte bokförde något, till exempel en obetald faktura.
    #[serde(flatten)]
    pub ver: Option<VerifikationMedRader>,
    pub verifikationer: Vec<VerifikationMedRader>,
    pub forslag: Forslag,
}

/// Kvittofält som ett förslag kan ändra, och som måste vara orörda fram till godkännandet.
const KVITTOFALT: [&str; 16] = [
    "status", "leverantor", "datum", "forfallodatum", "total_ore", "moms_ore", "valuta", "konto_id", "egna_rader",
    "betalt_med", "bankkonto_id", "delagare_id", "utlagg_av_id", "omvand", "beskrivning", "filnamn",
];

/// Slaget och det som förslaget gäller. Bara kommandon som bokför enskilda händelser kan föreslås.
fn galler(cmd: &Command) -> Result<(&'static str, Option<i64>)> {
    Ok(match cmd {
        Command::BokforVerifikation { underlag_ids, .. } if underlag_ids.is_empty() => ("ny", None),
        Command::BokforVerifikation { .. } => {
            return Err(Fel::regel("Föreslå bokfor_underlag för varje kvitto i stället för underlag_ids"));
        }
        Command::BokforUnderlag { underlag_id, .. }
        | Command::SparaUnderlagUppgifter { underlag_id, .. }
        | Command::KompletteraKvitto { underlag_id, .. } => ("kvitto", Some(*underlag_id)),
        Command::BetalaLeverantorsfaktura { bankrad_id: Some(id), .. }
        | Command::BetalaKundfaktura { bankrad_id: Some(id), .. }
        | Command::BokforBankrad { bankrad_id: id, .. }
        | Command::KopplaBankrad { bankrad_id: id, .. } => ("bank", Some(*id)),
        Command::BetalaLeverantorsfaktura { underlag_id, .. } => ("kvitto", Some(*underlag_id)),
        Command::BetalaKundfaktura { .. } => ("ny", None),
        Command::RattaVerifikation { verifikation_id, .. } => ("rattelse", Some(*verifikation_id)),
        annat => return Err(Fel::regel(format!("{} kan inte lämnas som förslag", annat.namn()))),
    })
}

/// Kvittot som kommandot ändrar.
fn kvitto(cmd: &Command) -> Option<i64> {
    match cmd {
        Command::BokforUnderlag { underlag_id, .. }
        | Command::SparaUnderlagUppgifter { underlag_id, .. }
        | Command::KompletteraKvitto { underlag_id, .. }
        | Command::BetalaLeverantorsfaktura { underlag_id, .. } => Some(*underlag_id),
        _ => None,
    }
}

async fn kvittofalt(conn: &mut SqliteConnection, ctx: &ForetagCtx, id: i64) -> Result<Value> {
    let u = serde_json::to_value(underlag::hamta_underlag(conn, ctx, id).await?)?;
    Ok(KVITTOFALT.iter().map(|f| ((*f).to_string(), u[*f].clone())).collect::<serde_json::Map<_, _>>().into())
}

/// Kör kommandot i transaktionen. Ger de nya verifikationerna, och den som finns sedan förut om något kopplades till den.
async fn bokfor(
    tx: &mut SkrivTx<'_>,
    konton: &BTreeMap<u16, Konto>,
    ctx: &ForetagCtx,
    cmd: Command,
) -> Result<(Vec<VerifikationMedRader>, Option<i64>)> {
    let ver = match cmd {
        Command::BokforVerifikation { datum, text, motpart, hanvisning, kalla, rader, .. } => {
            let ny =
                NyVerifikation { datum, text, motpart, hanvisning, kalla, rader, rattar_id: None, i_last_period: false };
            tjanst::bokfor_tx(tx, konton, ctx, &ny).await?
        }
        Command::BokforUnderlag {
            underlag_id,
            datum,
            leverantor,
            text,
            kostnadskonto,
            total_ore,
            moms_ore,
            motkonto,
            bankrad_id,
            rader,
            betalt_med,
            person_id,
            delagare_id,
        } => {
            let k = KvittoBokforing {
                datum,
                leverantor,
                text,
                kostnadskonto,
                total_ore,
                moms_ore,
                motkonto,
                bankrad_id,
                rader,
                betalt_med,
                person_id,
                delagare_id,
            };
            underlag::bokfor_kvitto_tx(tx, konton, ctx, underlag_id, &k).await?
        }
        Command::SparaUnderlagUppgifter { underlag_id, uppgifter } => {
            underlag::spara_uppgifter_tx(tx, konton, ctx, underlag_id, &uppgifter).await?;
            return Ok((Vec::new(), None));
        }
        Command::KompletteraKvitto { underlag_id, verifikation_id, datum } => {
            let k = underlag::komplettera_tx(tx, konton, ctx, underlag_id, verifikation_id, datum).await?;
            return Ok((k.ny.into_iter().collect(), Some(verifikation_id)));
        }
        Command::BetalaKundfaktura { faktura_id, datum, belopp, bankkonto, bankrad_id, slutbetalning } => {
            betalning::betala_kundfaktura_tx(
                tx, konton, ctx, faktura_id, datum, belopp, bankkonto, bankrad_id, slutbetalning,
            )
            .await?
        }
        Command::BetalaLeverantorsfaktura {
            underlag_id,
            datum,
            belopp,
            bankkonto,
            bankrad_id,
            slutbetalning,
            kostnadskonto,
            betalt_med,
            person_id,
            delagare_id,
        } => {
            let kalla = betalkalla(betalt_med.as_deref(), bankkonto, bankrad_id, person_id, delagare_id)?;
            betalning::betala_leverantorsfaktura_fran_tx(
                tx, konton, ctx, underlag_id, datum, belopp, kalla, slutbetalning, kostnadskonto,
            )
            .await?
        }
        Command::BokforBankrad { bankrad_id, motkonto, text, motpart } => {
            bank::bokfor_bankrad_tx(tx, konton, ctx, bankrad_id, motkonto, text.as_deref(), &motpart).await?
        }
        Command::KopplaBankrad { bankrad_id, verifikation_id } => {
            bank::koppla_bankrad_tx(tx, ctx, bankrad_id, verifikation_id).await?;
            return Ok((Vec::new(), Some(verifikation_id)));
        }
        Command::RattaVerifikation { verifikation_id, datum, nya_rader, text } => {
            let (vandning, ny) = tjanst::ratta_tx(tx, konton, ctx, verifikation_id, datum, nya_rader, text).await?;
            return Ok((std::iter::once(vandning).chain(ny).collect(), None));
        }
        annat => return Err(Fel::regel(format!("{} kan inte lämnas som förslag", annat.namn()))),
    };
    Ok((vec![ver], None))
}

/// Kör kommandot och beskriver vad det ledde till.
async fn kor(
    tx: &mut SkrivTx<'_>,
    konton: &BTreeMap<u16, Konto>,
    ctx: &ForetagCtx,
    cmd: Command,
) -> Result<(Vec<VerifikationMedRader>, Utfall)> {
    let kvitto = kvitto(&cmd);
    let fore = match kvitto {
        Some(id) => Some(kvittofalt(tx, ctx, id).await?),
        None => None,
    };
    let (vers, kopplas_till) = bokfor(tx, konton, ctx, cmd).await?;
    let underlag = match (kvitto, fore) {
        (Some(id), Some(fore)) => Some(ForeEfter { fore, efter: kvittofalt(tx, ctx, id).await? }),
        _ => None,
    };
    let verifikationer = vers
        .iter()
        .map(|v| {
            let datum = NaiveDate::parse_from_str(&v.verifikation.datum, "%Y-%m-%d")
                .map_err(|_| Fel::regel("Ogiltigt verifikationsdatum"))?;
            Ok(ProvkorResultat::fran(datum, v.clone(), konton))
        })
        .collect::<Result<_>>()?;
    Ok((vers, Utfall { verifikationer, kopplas_till, underlag }))
}

/// Utfallet i en form som kan jämföras. Kontonamnen räknas inte, de kan ändras utan att bokföringen gör det.
fn jamforbart(u: &Utfall) -> Result<Value> {
    let mut v = serde_json::to_value(u)?;
    for ver in v["verifikationer"].as_array_mut().into_iter().flatten() {
        for rad in ver["rader"].as_array_mut().into_iter().flatten() {
            if let Some(rad) = rad.as_object_mut() {
                rad.remove("kontonamn");
            }
        }
    }
    Ok(v)
}

/// Läser ett sparat förslag. Äldre förslag har en verifikation i stället för ett kommando.
fn las(f: &Forslag) -> Result<(Command, Utfall)> {
    let data: Value = serde_json::from_str(&f.data)?;
    if data.get("command").is_some() {
        return Ok((serde_json::from_value(data)?, serde_json::from_str(&f.resultat)?));
    }
    let gammalt = || Fel::regel("Förslaget är i ett äldre format och kan inte godkännas. Avslå det och lämna ett nytt.");
    if f.slag != "ny" {
        return Err(gammalt());
    }
    let mut payload = data;
    if let Some(o) = payload.as_object_mut() {
        o.remove("rattar_id");
        o.remove("i_last_period");
    }
    let cmd = serde_json::from_value(json!({ "command": "bokfor_verifikation", "payload": payload })).map_err(|_| gammalt())?;
    let ver: ProvkorResultat = serde_json::from_str(&f.resultat).map_err(|_| gammalt())?;
    Ok((cmd, Utfall { verifikationer: vec![ver], kopplas_till: None, underlag: None }))
}

async fn hamta_vantande(conn: &mut SqliteConnection, ctx: &ForetagCtx, id: i64) -> Result<Forslag> {
    let f: Forslag = sqlx::query_as("SELECT * FROM forslag WHERE id = ? AND foretag_id = ?")
        .bind(id)
        .bind(ctx.id())
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| Fel::saknas("Förslaget finns inte"))?;
    if f.status != "vantar" {
        return Err(Fel::konflikt("Förslaget är redan avgjort"));
    }
    Ok(f)
}

/// Visar vad ett förslag skulle leda till, utan att lämna det.
pub async fn provkor(db: &Db, ctx: &ForetagCtx, cmd: Command) -> Result<Utfall> {
    galler(&cmd)?;
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "foresla_bokforing").await?;
    let (_, utfall) = kor(&mut tx, &konton, ctx, cmd).await?;
    tx.rollback().await?;
    Ok(utfall)
}

/// Lämnar ett förslag. Kommandot provkörs direkt, och utfallet sparas så att den som godkänner ser det.
pub async fn foresla(db: &Db, ctx: &ForetagCtx, mut cmd: Command, motivering: &str) -> Result<Forslag> {
    let motivering = motivering.trim();
    if motivering.is_empty() {
        return Err(Fel::regel("Ange en motivering för förslaget"));
    }
    let (slag, objekt) = galler(&cmd)?;
    // Utan datum skulle rättelsen få ett annat datum om den godkänns en senare dag
    if let Command::RattaVerifikation { datum, .. } = &mut cmd {
        datum.get_or_insert_with(idag);
    }
    let data = serde_json::to_string(&cmd)?;
    let kvittots_id = kvitto(&cmd);
    let utfall = provkor(db, ctx, cmd).await?;

    let mut tx = db.begin_handelse(ctx, "foresla_bokforing").await?;
    let (antal,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM forslag WHERE foretag_id = ? AND status = 'vantar'")
        .bind(ctx.id())
        .fetch_one(&mut *tx)
        .await?;
    if antal >= MAX_VANTANDE {
        return Err(Fel::konflikt(format!("Det väntar redan {antal} förslag. De behöver avgöras först.")));
    }
    if let Some(objekt) = objekt {
        let finns: Option<(i64,)> = sqlx::query_as(
            "SELECT id FROM forslag WHERE foretag_id = ? AND status = 'vantar' AND slag = ? AND objekt = ?",
        )
        .bind(ctx.id())
        .bind(slag)
        .bind(objekt)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some((id,)) = finns {
            return Err(Fel::konflikt(format!("Det finns redan ett väntande förslag för den, nummer {id}")));
        }
    }
    let varning = match kvittots_id {
        Some(id) => varningar(&underlag::hamta_underlag(&mut tx, ctx, id).await?.varningar),
        None => String::new(),
    };
    let f: Forslag = sqlx::query_as(
        "INSERT INTO forslag (foretag_id, slag, objekt, data, motivering, varning, resultat, status, skapad_av_id, via) \
         VALUES (?, ?, ?, ?, ?, ?, ?, 'vantar', ?, ?) RETURNING *",
    )
    .bind(ctx.id())
    .bind(slag)
    .bind(objekt)
    .bind(data)
    .bind(motivering)
    .bind(varning)
    .bind(serde_json::to_string(&utfall)?)
    .bind(ctx.actor.user_id)
    .bind(&ctx.actor.via)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(f)
}

/// Avläsningens varningar (`[[fält, text], …]`) som en text.
fn varningar(json: &str) -> String {
    let rader: Vec<(String, String)> = serde_json::from_str(json).unwrap_or_default();
    rader.into_iter().map(|(_, text)| text).collect::<Vec<_>>().join("; ")
}

/// Lämnar ett förslag på en ny verifikation.
pub async fn foresla_ny_verifikation(
    db: &Db,
    ctx: &ForetagCtx,
    indata: &NyVerifikation,
    motivering: &str,
) -> Result<Forslag> {
    let v = indata.clone();
    let cmd = Command::BokforVerifikation {
        datum: v.datum,
        text: v.text,
        motpart: v.motpart,
        hanvisning: v.hanvisning,
        kalla: v.kalla,
        rader: v.rader,
        underlag_ids: Vec::new(),
    };
    foresla(db, ctx, cmd, motivering).await
}

/// Godkänner ett väntande förslag och bokför det. Blir utfallet något annat än det som visats bokförs inget.
pub async fn godkann(db: &Db, ctx: &ForetagCtx, forslag_id: i64, svar: &str) -> Result<Godkannande> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "godkann_forslag").await?;
    let f = hamta_vantande(&mut tx, ctx, forslag_id).await?;
    let (cmd, visat) = las(&f)?;
    let (vers, utfall) = kor(&mut tx, &konton, ctx, cmd).await?;
    if jamforbart(&utfall)? != jamforbart(&visat)? {
        return Err(Fel::konflikt(
            "Bokföringen eller kvittot har ändrats sedan förslaget lämnades, så resultatet blir inte det som visats. \
             Inget bokfördes. Avslå förslaget och lämna ett nytt.",
        ));
    }
    let f = avgor_tx(&mut tx, ctx, f.id, "godkant", svar, vers.last().map(|v| v.verifikation.id).or(utfall.kopplas_till))
        .await?;
    tx.commit().await?;
    Ok(Godkannande { ver: vers.last().cloned(), verifikationer: vers, forslag: f })
}

async fn avgor_tx(
    tx: &mut SkrivTx<'_>,
    ctx: &ForetagCtx,
    id: i64,
    status: &str,
    svar: &str,
    verifikation_id: Option<i64>,
) -> Result<Forslag> {
    Ok(sqlx::query_as(
        "UPDATE forslag SET status = ?, avgjord = ?, avgjord_av_id = ?, svar = ?, verifikation_id = ? WHERE id = ? RETURNING *",
    )
    .bind(status)
    .bind(Utc::now().to_rfc3339())
    .bind(ctx.actor.user_id)
    .bind(svar.trim())
    .bind(verifikation_id)
    .bind(id)
    .fetch_one(&mut **tx)
    .await?)
}

/// Avslår ett väntande förslag.
pub async fn avsla(db: &Db, ctx: &ForetagCtx, forslag_id: i64, svar: &str) -> Result<()> {
    let mut tx = db.begin_handelse(ctx, "avsla_forslag").await?;
    let f = hamta_vantande(&mut tx, ctx, forslag_id).await?;
    avgor_tx(&mut tx, ctx, f.id, "avslaget", svar, None).await?;
    tx.commit().await
}

/// Tar tillbaka ett eget väntande förslag. Bara samma användare på samma väg in (till exempel API) kan göra det.
pub async fn ta_tillbaka(db: &Db, ctx: &ForetagCtx, forslag_id: i64) -> Result<Forslag> {
    let mut tx = db.begin_handelse(ctx, "ta_tillbaka_forslag").await?;
    let f = hamta_vantande(&mut tx, ctx, forslag_id).await?;
    if f.skapad_av_id != ctx.actor.user_id || f.via != ctx.actor.via {
        return Err(Fel::obehorig("Bara den som lämnade förslaget kan ta tillbaka det"));
    }
    let f = avgor_tx(&mut tx, ctx, f.id, "tillbaka", "", None).await?;
    tx.commit().await?;
    Ok(f)
}
