//! Offerter och följesedlar (`dokument` + `dokumentrad`). Bokförs aldrig, låses när de får nummer.

use chrono::{Duration, NaiveDate};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::ctx::ForetagCtx;
use crate::db::{Db, SkrivTx};
use crate::faktura::{self, Faktura, FakturaRad, Kund, NyFakturaRad};
use crate::types::{Fel, Result};

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Dokument {
    pub id: i64,
    pub foretag_id: i64,
    pub slag: String,
    pub nummer: Option<i64>,
    pub kund_id: i64,
    pub datum: Option<String>,
    pub giltig_till: Option<String>,
    pub svar: String,
    pub er_referens: String,
    pub markning: String,
    pub leveransadress: String,
    pub fraktsatt: String,
    pub kolli: String,
    pub vikt: String,
    pub meddelande: String,
    pub fran_id: Option<i64>,
    pub faktura_id: Option<i64>,
    pub kopia: Option<String>,
    pub pdf: String,
    pub skapad: String,
    pub skapad_av_id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct DokumentRad {
    pub id: i64,
    pub dokument_id: i64,
    pub extern_artikel_ref: String,
    pub article_number: String,
    pub stock_location: String,
    pub beskrivning: String,
    pub antal_tusendelar: i64,
    pub enhet: String,
    pub apris_ore: i64,
    pub momssats: i64,
}

impl DokumentRad {
    /// Raden som en fakturarad, så att belopp och moms räknas likadant.
    pub fn som_fakturarad(&self) -> FakturaRad {
        FakturaRad {
            id: self.id,
            faktura_id: 0,
            extern_artikel_ref: self.extern_artikel_ref.clone(),
            article_number: self.article_number.clone(),
            stock_location: self.stock_location.clone(),
            beskrivning: self.beskrivning.clone(),
            antal_tusendelar: self.antal_tusendelar,
            enhet: self.enhet.clone(),
            apris_ore: self.apris_ore,
            momssats: self.momssats,
        }
    }
}

/// Texterna på en offert eller följesedel. Tomt skrivs inte ut.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Dokumenttexter {
    pub er_referens: String,
    pub markning: String,
    pub leveransadress: String,
    pub fraktsatt: String,
    pub kolli: String,
    pub vikt: String,
    pub meddelande: String,
}

/// Ett nytt utkast till en offert eller följesedel.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NyttDokument {
    /// `offert` eller `foljesedel`
    pub slag: String,
    pub kund_id: i64,
    #[serde(default)]
    pub datum: Option<NaiveDate>,
    /// Bara för offerter
    #[serde(default)]
    pub giltig_till: Option<NaiveDate>,
    pub rader: Vec<NyFakturaRad>,
    #[serde(flatten)]
    pub texter: Dokumenttexter,
}

/// Ändringar av ett utkast. Det som är `None` behålls.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UppdateraDokument {
    pub kund_id: Option<i64>,
    /// ÅÅÅÅ-MM-DD. Tom sträng tar bort datumet.
    pub datum: Option<String>,
    /// ÅÅÅÅ-MM-DD, bara för offerter. Tom sträng tar bort datumet.
    pub giltig_till: Option<String>,
    pub er_referens: Option<String>,
    pub markning: Option<String>,
    pub leveransadress: Option<String>,
    pub fraktsatt: Option<String>,
    pub kolli: Option<String>,
    pub vikt: Option<String>,
    pub meddelande: Option<String>,
    pub rader: Option<Vec<NyFakturaRad>>,
}

/// Hur länge en offert gäller om varken offerten eller mallen säger något annat.
const GILTIG_DAGAR: i64 = 30;

fn text(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

fn andrat_datum(nytt: Option<&str>, fore: Option<String>) -> Result<Option<String>> {
    match nytt.map(str::trim) {
        None => Ok(fore),
        Some("") => Ok(None),
        Some(d) => NaiveDate::parse_from_str(d, "%Y-%m-%d")
            .map(|d| Some(text(d)))
            .map_err(|_| Fel::regel("Ogiltigt datum. Skriv ÅÅÅÅ-MM-DD.")),
    }
}

async fn hamta_tx(tx: &mut SkrivTx<'_>, ctx: &ForetagCtx, dokument_id: i64) -> Result<Dokument> {
    sqlx::query_as("SELECT * FROM dokument WHERE id = ? AND foretag_id = ?")
        .bind(dokument_id)
        .bind(ctx.id())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| Fel::saknas("Dokumentet finns inte"))
}

async fn hamta_utkast(tx: &mut SkrivTx<'_>, ctx: &ForetagCtx, dokument_id: i64) -> Result<Dokument> {
    let dok = hamta_tx(tx, ctx, dokument_id).await?;
    if dok.nummer.is_some() {
        return Err(Fel::regel("Dokumentet har fått sitt nummer och kan inte ändras. Gör en kopia i stället."));
    }
    Ok(dok)
}

async fn hamta_kund(tx: &mut SkrivTx<'_>, ctx: &ForetagCtx, kund_id: i64) -> Result<Kund> {
    sqlx::query_as("SELECT * FROM kund WHERE id = ? AND foretag_id = ?")
        .bind(kund_id)
        .bind(ctx.id())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| Fel::saknas("Kunden finns inte"))
}

async fn spara_rader(tx: &mut SkrivTx<'_>, dokument_id: i64, rader: &[NyFakturaRad]) -> Result<()> {
    if rader.is_empty() {
        return Err(Fel::regel("Lägg till minst en rad"));
    }
    for r in rader {
        sqlx::query(
            "INSERT INTO dokumentrad (dokument_id, extern_artikel_ref, beskrivning, antal_tusendelar, enhet, apris_ore, momssats) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(dokument_id)
        .bind(&r.extern_artikel_ref)
        .bind(r.beskrivning.trim())
        .bind(r.antal_tusendelar)
        .bind(r.enhet.trim())
        .bind(r.apris_ore)
        .bind(i64::from(r.momssats))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn nytt_utkast(tx: &mut SkrivTx<'_>, ctx: &ForetagCtx, ny: &NyttDokument) -> Result<i64> {
    if !matches!(ny.slag.as_str(), "offert" | "foljesedel") {
        return Err(Fel::regel("Välj slag: offert eller foljesedel"));
    }
    if ny.giltig_till.is_some() && ny.slag != "offert" {
        return Err(Fel::regel("Bara en offert har ett sista giltighetsdatum"));
    }
    hamta_kund(tx, ctx, ny.kund_id).await?;
    let t = &ny.texter;
    let id = sqlx::query(
        "INSERT INTO dokument (foretag_id, slag, kund_id, datum, giltig_till, er_referens, markning, leveransadress, \
                               fraktsatt, kolli, vikt, meddelande, skapad_av_id) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(ctx.id())
    .bind(&ny.slag)
    .bind(ny.kund_id)
    .bind(ny.datum.map(text))
    .bind(ny.giltig_till.map(text))
    .bind(t.er_referens.trim())
    .bind(t.markning.trim())
    .bind(t.leveransadress.trim())
    .bind(t.fraktsatt.trim())
    .bind(t.kolli.trim())
    .bind(t.vikt.trim())
    .bind(t.meddelande.trim())
    .bind(ctx.actor.user_id)
    .execute(&mut **tx)
    .await?
    .last_insert_rowid();
    Ok(id)
}

/// Ger utkastet nästa nummer i serien och sparar parternas uppgifter som de är nu.
async fn numrera(tx: &mut SkrivTx<'_>, ctx: &ForetagCtx, dok: &Dokument, datum: NaiveDate, giltig_dagar: i64) -> Result<Dokument> {
    let kund = hamta_kund(tx, ctx, dok.kund_id).await?;
    let foretag: crate::foretag::Foretag =
        sqlx::query_as("SELECT * FROM foretag WHERE id = ?").bind(ctx.id()).fetch_one(&mut **tx).await?;
    let offert = dok.slag == "offert";
    let giltig = match &dok.giltig_till {
        Some(g) if offert => Some(g.clone()),
        _ if offert => {
            let sista = Duration::try_days(giltig_dagar).and_then(|dagar| datum.checked_add_signed(dagar));
            Some(text(sista.ok_or_else(|| Fel::regel("Ogiltigt antal dagar"))?))
        }
        _ => None,
    };
    if giltig.as_ref().is_some_and(|g| *g < text(datum)) {
        return Err(Fel::regel("Offerten kan inte sluta gälla före sitt datum"));
    }

    // Säkerställ att mall finns för nummerserie
    sqlx::query("INSERT OR IGNORE INTO mall (foretag_id) VALUES (?)").bind(ctx.id()).execute(&mut **tx).await?;
    let col = if offert { "nasta_offert" } else { "nasta_foljesedel" };
    let (nummer,): (i64,) = sqlx::query_as(&format!("SELECT {col} FROM mall WHERE foretag_id = ?"))
        .bind(ctx.id())
        .fetch_one(&mut **tx)
        .await?;
    sqlx::query(&format!("UPDATE mall SET {col} = {col} + 1 WHERE foretag_id = ?"))
        .bind(ctx.id())
        .execute(&mut **tx)
        .await?;
    let kopia = faktura::uppgifter_nu(tx, &foretag, &kund).await?;
    Ok(sqlx::query_as("UPDATE dokument SET nummer = ?, datum = ?, giltig_till = ?, kopia = ? WHERE id = ? RETURNING *")
        .bind(nummer)
        .bind(text(datum))
        .bind(giltig)
        .bind(kopia.to_string())
        .bind(dok.id)
        .fetch_one(&mut **tx)
        .await?)
}

/// Skapar och numrerar en offert eller följesedel i ett steg.
pub async fn skapa_och_numrera(
    db: &Db,
    ctx: &ForetagCtx,
    slag: &str,
    kund_id: i64,
    datum: NaiveDate,
    giltig_dagar: i64,
    rader: &[NyFakturaRad],
) -> Result<Dokument> {
    let ny = NyttDokument {
        slag: slag.to_string(),
        kund_id,
        datum: Some(datum),
        giltig_till: None,
        rader: rader.to_vec(),
        texter: Dokumenttexter::default(),
    };
    skapa_numrerat(db, ctx, &ny, datum, giltig_dagar).await
}

/// Som [`skapa_och_numrera`], med alla fält.
pub async fn skapa_numrerat(
    db: &Db,
    ctx: &ForetagCtx,
    ny: &NyttDokument,
    datum: NaiveDate,
    giltig_dagar: i64,
) -> Result<Dokument> {
    let mut tx = db.begin_handelse(ctx, "skapa_dokument").await?;
    let id = nytt_utkast(&mut tx, ctx, ny).await?;
    spara_rader(&mut tx, id, &ny.rader).await?;
    let utkast = hamta_tx(&mut tx, ctx, id).await?;
    let dok = numrera(&mut tx, ctx, &utkast, datum, giltig_dagar).await?;
    tx.commit().await?;
    Ok(dok)
}

/// Skapar ett utkast som kan ändras och tas bort tills det får sitt nummer.
pub async fn skapa_utkast(db: &Db, ctx: &ForetagCtx, ny: &NyttDokument) -> Result<Dokument> {
    let mut tx = db.begin_handelse(ctx, "skapa_dokument_utkast").await?;
    let id = nytt_utkast(&mut tx, ctx, ny).await?;
    spara_rader(&mut tx, id, &ny.rader).await?;
    let dok = hamta_tx(&mut tx, ctx, id).await?;
    tx.commit().await?;
    Ok(dok)
}

pub async fn uppdatera_utkast(
    db: &Db,
    ctx: &ForetagCtx,
    dokument_id: i64,
    andring: &UppdateraDokument,
) -> Result<Dokument> {
    let mut tx = db.begin_handelse(ctx, "uppdatera_dokument_utkast").await?;
    let fore = hamta_utkast(&mut tx, ctx, dokument_id).await?;
    if let Some(kund_id) = andring.kund_id {
        hamta_kund(&mut tx, ctx, kund_id).await?;
    }
    if fore.slag != "offert" && andring.giltig_till.as_deref().is_some_and(|g| !g.trim().is_empty()) {
        return Err(Fel::regel("Bara en offert har ett sista giltighetsdatum"));
    }
    let nytt = |ny: &Option<String>, fore: String| ny.as_deref().map_or(fore, |t| t.trim().to_string());
    sqlx::query(
        "UPDATE dokument SET kund_id = ?, datum = ?, giltig_till = ?, er_referens = ?, markning = ?, leveransadress = ?, \
                             fraktsatt = ?, kolli = ?, vikt = ?, meddelande = ? WHERE id = ?",
    )
    .bind(andring.kund_id.unwrap_or(fore.kund_id))
    .bind(andrat_datum(andring.datum.as_deref(), fore.datum)?)
    .bind(andrat_datum(andring.giltig_till.as_deref(), fore.giltig_till)?)
    .bind(nytt(&andring.er_referens, fore.er_referens))
    .bind(nytt(&andring.markning, fore.markning))
    .bind(nytt(&andring.leveransadress, fore.leveransadress))
    .bind(nytt(&andring.fraktsatt, fore.fraktsatt))
    .bind(nytt(&andring.kolli, fore.kolli))
    .bind(nytt(&andring.vikt, fore.vikt))
    .bind(nytt(&andring.meddelande, fore.meddelande))
    .bind(fore.id)
    .execute(&mut *tx)
    .await?;
    if let Some(rader) = &andring.rader {
        sqlx::query("DELETE FROM dokumentrad WHERE dokument_id = ?").bind(fore.id).execute(&mut *tx).await?;
        spara_rader(&mut tx, fore.id, rader).await?;
    }
    let dok = hamta_tx(&mut tx, ctx, dokument_id).await?;
    tx.commit().await?;
    Ok(dok)
}

pub async fn ta_bort_utkast(db: &Db, ctx: &ForetagCtx, dokument_id: i64) -> Result<()> {
    let mut tx = db.begin_handelse(ctx, "ta_bort_dokument_utkast").await?;
    let dok = hamta_utkast(&mut tx, ctx, dokument_id).await?;
    sqlx::query("DELETE FROM dokument WHERE id = ?").bind(dok.id).execute(&mut *tx).await?;
    tx.commit().await
}

/// Ger ett utkast sitt nummer. Utan datum används utkastets, annars dagens.
pub async fn utfarda(
    db: &Db,
    ctx: &ForetagCtx,
    dokument_id: i64,
    datum: Option<NaiveDate>,
) -> Result<(Dokument, Vec<DokumentRad>)> {
    let mut tx = db.begin_handelse(ctx, "utfarda_dokument").await?;
    let utkast = hamta_utkast(&mut tx, ctx, dokument_id).await?;
    let sparat = utkast.datum.as_deref().and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok());
    let datum = datum.or(sparat).unwrap_or_else(crate::types::idag);
    let dagar: Option<i64> = sqlx::query_scalar("SELECT offert_dagar FROM mall WHERE foretag_id = ?")
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?;
    let dok = numrera(&mut tx, ctx, &utkast, datum, dagar.unwrap_or(GILTIG_DAGAR)).await?;
    let rader = sqlx::query_as("SELECT * FROM dokumentrad WHERE dokument_id = ? ORDER BY id")
        .bind(dok.id)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok((dok, rader))
}

/// Sparar kundens svar på en offert: `ja`, `nej` eller `oppen`.
pub async fn svara_pa_offert(db: &Db, ctx: &ForetagCtx, dokument_id: i64, svar: &str) -> Result<Dokument> {
    let svar = match svar {
        "ja" | "nej" => svar,
        "oppen" => "",
        _ => return Err(Fel::regel("Välj svar: ja, nej eller oppen")),
    };
    let mut tx = db.begin_handelse(ctx, "svara_pa_offert").await?;
    let dok = hamta_tx(&mut tx, ctx, dokument_id).await?;
    if dok.slag != "offert" || dok.nummer.is_none() {
        return Err(Fel::regel("Bara en offert som har fått sitt nummer kan få ett svar"));
    }
    if svar == "nej" && dok.faktura_id.is_some() {
        return Err(Fel::konflikt("Offerten har redan blivit en faktura"));
    }
    let dok = sqlx::query_as("UPDATE dokument SET svar = ? WHERE id = ? RETURNING *")
        .bind(svar)
        .bind(dok.id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(dok)
}

/// Gör ett nytt utkast med samma innehåll men utan datum, svar och nummer.
pub async fn kopiera(db: &Db, ctx: &ForetagCtx, dokument_id: i64) -> Result<Dokument> {
    let mut tx = db.begin_handelse(ctx, "kopiera_dokument").await?;
    let fran = hamta_tx(&mut tx, ctx, dokument_id).await?;
    let id = nytt_utkast(&mut tx, ctx, &likadant(&fran, &fran.slag)).await?;
    kopiera_rader(&mut tx, "dokumentrad", "dokument_id", fran.id, id).await?;
    let dok = hamta_tx(&mut tx, ctx, id).await?;
    tx.commit().await?;
    Ok(dok)
}

fn likadant(fran: &Dokument, slag: &str) -> NyttDokument {
    NyttDokument {
        slag: slag.to_string(),
        kund_id: fran.kund_id,
        datum: None,
        giltig_till: None,
        rader: Vec::new(),
        texter: Dokumenttexter {
            er_referens: fran.er_referens.clone(),
            markning: fran.markning.clone(),
            leveransadress: fran.leveransadress.clone(),
            fraktsatt: fran.fraktsatt.clone(),
            kolli: fran.kolli.clone(),
            vikt: fran.vikt.clone(),
            meddelande: fran.meddelande.clone(),
        },
    }
}

/// `tabell` är `dokumentrad` eller `fakturarad`, som har samma kolumner.
async fn kopiera_rader(tx: &mut SkrivTx<'_>, tabell: &str, nyckel: &str, fran: i64, till: i64) -> Result<()> {
    const KOLUMNER: &str =
        "extern_artikel_ref, article_number, stock_location, beskrivning, antal_tusendelar, enhet, apris_ore, momssats";
    sqlx::query(&format!(
        "INSERT INTO dokumentrad (dokument_id, {KOLUMNER}) SELECT ?, {KOLUMNER} FROM {tabell} WHERE {nyckel} = ? ORDER BY id"
    ))
    .bind(till)
    .bind(fran)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Vad en följesedel görs av.
#[derive(Debug, Clone, Copy)]
pub enum Kalla {
    Offert(i64),
    Faktura(i64),
}

/// Gör ett utkast till följesedel av en offert eller faktura och länkar dem.
pub async fn gor_foljesedel(db: &Db, ctx: &ForetagCtx, kalla: Kalla) -> Result<Dokument> {
    let mut tx = db.begin_handelse(ctx, "gor_foljesedel").await?;
    let id = match kalla {
        Kalla::Offert(id) => {
            let fran = hamta_tx(&mut tx, ctx, id).await?;
            if fran.slag != "offert" || fran.nummer.is_none() {
                return Err(Fel::regel("Välj en offert som har fått sitt nummer"));
            }
            let mut ny = likadant(&fran, "foljesedel");
            // Offertens villkor hör inte hemma på följesedeln
            ny.texter.meddelande.clear();
            let id = nytt_utkast(&mut tx, ctx, &ny).await?;
            kopiera_rader(&mut tx, "dokumentrad", "dokument_id", fran.id, id).await?;
            sqlx::query("UPDATE dokument SET fran_id = ? WHERE id = ?").bind(fran.id).bind(id).execute(&mut *tx).await?;
            id
        }
        Kalla::Faktura(id) => {
            let fran: Faktura = sqlx::query_as("SELECT * FROM faktura WHERE id = ? AND foretag_id = ?")
                .bind(id)
                .bind(ctx.id())
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| Fel::saknas("Fakturan finns inte"))?;
            if fran.krediterar_id.is_some() {
                return Err(Fel::regel("En kreditfaktura har ingen leverans"));
            }
            let ny = NyttDokument {
                slag: "foljesedel".into(),
                kund_id: fran.kund_id,
                datum: None,
                giltig_till: None,
                rader: Vec::new(),
                texter: Dokumenttexter { er_referens: fran.er_referens, ..Dokumenttexter::default() },
            };
            let id = nytt_utkast(&mut tx, ctx, &ny).await?;
            kopiera_rader(&mut tx, "fakturarad", "faktura_id", fran.id, id).await?;
            sqlx::query("UPDATE dokument SET faktura_id = ? WHERE id = ?").bind(fran.id).bind(id).execute(&mut *tx).await?;
            id
        }
    };
    let dok = hamta_tx(&mut tx, ctx, id).await?;
    tx.commit().await?;
    Ok(dok)
}

/// Konverterar en offert/följesedel till ett fakturautkast och länkar dem. Utan `betalningsvillkor` gäller kundens,
/// annars företagets.
pub async fn till_faktura(
    db: &Db,
    ctx: &ForetagCtx,
    dokument_id: i64,
    betalningsvillkor: Option<i64>,
) -> Result<Faktura> {
    let mut tx = db.begin_handelse(ctx, "gor_faktura_av_dokument").await?;
    let dok = hamta_tx(&mut tx, ctx, dokument_id).await?;
    if dok.nummer.is_none() {
        return Err(Fel::regel("Dokumentet är ett utkast. Utfärda det innan det blir en faktura."));
    }
    if dok.faktura_id.is_some() {
        return Err(Fel::konflikt("Dokumentet hör redan till en faktura"));
    }
    let villkor = match betalningsvillkor {
        Some(v) if v < 0 => return Err(Fel::regel("Betalningsvillkor kan inte vara negativt")),
        Some(v) => v,
        None => {
            let (v,): (i64,) = sqlx::query_as(
                "SELECT COALESCE(k.betalningsvillkor, f.betalningsvillkor) FROM kund k JOIN foretag f ON f.id = k.foretag_id \
                 WHERE k.id = ?",
            )
            .bind(dok.kund_id)
            .fetch_one(&mut *tx)
            .await?;
            v
        }
    };
    let rader: Vec<DokumentRad> =
        sqlx::query_as("SELECT * FROM dokumentrad WHERE dokument_id = ? ORDER BY id")
            .bind(dok.id)
            .fetch_all(&mut *tx)
            .await?;
    let nya_rader: Vec<NyFakturaRad> = rader
        .into_iter()
        .map(|r| NyFakturaRad {
            beskrivning: r.beskrivning,
            antal_tusendelar: r.antal_tusendelar,
            enhet: r.enhet,
            apris_ore: r.apris_ore,
            momssats: r.momssats as u8,
            extern_artikel_ref: r.extern_artikel_ref,
        })
        .collect();

    let mut faktura = faktura::skapa_utkast_tx(&mut tx, ctx, dok.kund_id, villkor, &nya_rader).await?;
    // Följesedelns datum är leveransdagen, som ska stå på fakturan
    let levererat = dok.datum.filter(|_| dok.slag == "foljesedel");
    if levererat.is_some() || !dok.er_referens.is_empty() {
        faktura = sqlx::query_as("UPDATE faktura SET er_referens = ?, leveransdatum = ? WHERE id = ? RETURNING *")
            .bind(&dok.er_referens)
            .bind(levererat)
            .bind(faktura.id)
            .fetch_one(&mut *tx)
            .await?;
    }
    sqlx::query("UPDATE dokument SET faktura_id = ? WHERE id = ?")
        .bind(faktura.id)
        .bind(dok.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(faktura)
}
