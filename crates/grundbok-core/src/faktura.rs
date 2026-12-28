//! Kunder, kundfakturor, kreditfakturor, reskontra och betal-QR (Swish / UsingQR).

use std::collections::BTreeMap;

use chrono::{Duration, NaiveDate, Utc};
use qrcode::QrCode;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::ctx::ForetagCtx;
use crate::db::{Db, SkrivTx};
use crate::foretag::{alla_konton, Foretag, Mall};
use crate::kontoplan;
use crate::tjanst::{self, NyRad, NyVerifikation, VerifikationMedRader};
use crate::types::{avrunda_kvot, Fel, Metod, Ore, Result};

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Kund {
    pub id: i64,
    pub foretag_id: i64,
    pub namn: String,
    pub orgnr: String,
    pub momsregnr: String,
    pub referens: String,
    pub adress: String,
    pub postnr: String,
    pub ort: String,
    pub land: String,
    pub epost: String,
    pub betalningsvillkor: Option<i64>,
    pub aktiv: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Faktura {
    pub id: i64,
    pub foretag_id: i64,
    pub nummer: Option<i64>,
    pub kund_id: i64,
    pub krediterar_id: Option<i64>,
    pub datum: Option<String>,
    pub leveransdatum: Option<String>,
    pub betalningsvillkor: i64,
    pub forfallodatum: Option<String>,
    pub er_referens: String,
    pub meddelande: String,
    pub momsfritt: String,
    pub momstext: String,
    pub kopia: Option<String>,
    pub pdf: String,
    pub pdf_sha256: String,
    pub skapad: String,
    pub skapad_av_id: i64,
    pub utfardad: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct FakturaRad {
    pub id: i64,
    pub faktura_id: i64,
    pub extern_artikel_ref: String,
    pub article_number: String,
    pub stock_location: String,
    pub beskrivning: String,
    pub antal_tusendelar: i64,
    pub enhet: String,
    pub apris_ore: i64,
    pub momssats: i64,
}

impl FakturaRad {
    pub fn netto(&self) -> Ore {
        Ore(avrunda_kvot(
            i128::from(self.antal_tusendelar) * i128::from(self.apris_ore),
            1000,
        ))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FakturaSummor {
    pub netto: Ore,
    pub moms: Ore,
    pub total: Ore,
    pub satser: Vec<(u8, Ore, Ore)>,
}

pub fn fakturasummor(rader: &[FakturaRad]) -> FakturaSummor {
    let mut per_sats: BTreeMap<u8, Ore> = BTreeMap::new();
    for r in rader {
        *per_sats.entry(r.momssats as u8).or_insert(Ore::ZERO) += r.netto();
    }
    let mut satser = Vec::new();
    let mut netto = Ore::ZERO;
    let mut moms = Ore::ZERO;
    for (&sats, &n) in per_sats.iter().rev() {
        let m = tjanst::moms_pa(n, sats);
        netto += n;
        moms += m;
        satser.push((sats, n, m));
    }
    FakturaSummor {
        netto,
        moms,
        total: netto + moms,
        satser,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NyFakturaRad {
    pub beskrivning: String,
    pub antal_tusendelar: i64,
    pub enhet: String,
    pub apris_ore: i64,
    pub momssats: u8,
    #[serde(default)]
    pub extern_artikel_ref: String,
}

/// Skapar en kund.
pub async fn skapa_kund(
    db: &Db,
    ctx: &ForetagCtx,
    namn: &str,
    adress: &str,
    ort: &str,
    orgnr: &str,
) -> Result<Kund> {
    if namn.trim().is_empty() {
        return Err(Fel::regel("Ange kundens namn"));
    }
    let mut tx = db.begin_handelse(ctx, "skapa_kund").await?;
    let res = sqlx::query(
        "INSERT INTO kund (foretag_id, namn, adress, ort, orgnr) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(ctx.id())
    .bind(namn.trim())
    .bind(adress.trim())
    .bind(ort.trim())
    .bind(orgnr.trim())
    .execute(&mut *tx)
    .await?;
    let k: Kund = sqlx::query_as("SELECT * FROM kund WHERE id = ?")
        .bind(res.last_insert_rowid())
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(k)
}

/// Texter på en faktura. Tomt betyder att raden inte skrivs ut.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Fakturatexter {
    #[serde(default)]
    pub er_referens: String,
    #[serde(default)]
    pub meddelande: String,
    /// Varför fakturan är utan moms
    #[serde(default)]
    pub momstext: String,
    /// När varan eller tjänsten levererades, om det inte är på fakturadagen
    #[serde(default)]
    pub leveransdatum: Option<NaiveDate>,
}

/// Skapar ett fakturautkast (kan ändras tills det utfärdas).
pub async fn skapa_utkast(
    db: &Db,
    ctx: &ForetagCtx,
    kund_id: i64,
    betalningsvillkor: i64,
    rader: &[NyFakturaRad],
) -> Result<Faktura> {
    skapa_utkast_med_texter(db, ctx, kund_id, betalningsvillkor, rader, &Fakturatexter::default()).await
}

/// Som [`skapa_utkast`], med referens, meddelande och momstext.
pub async fn skapa_utkast_med_texter(
    db: &Db,
    ctx: &ForetagCtx,
    kund_id: i64,
    betalningsvillkor: i64,
    rader: &[NyFakturaRad],
    texter: &Fakturatexter,
) -> Result<Faktura> {
    if betalningsvillkor < 0 {
        return Err(Fel::regel("Betalningsvillkor kan inte vara negativt"));
    }
    let mut tx = db.begin_handelse(ctx, "skapa_faktura_utkast").await?;
    let f = skapa_utkast_tx(&mut tx, ctx, kund_id, betalningsvillkor, rader).await?;
    let f = sqlx::query_as(
        "UPDATE faktura SET er_referens = ?, meddelande = ?, momstext = ?, leveransdatum = ? WHERE id = ? RETURNING *",
    )
        .bind(texter.er_referens.trim())
        .bind(texter.meddelande.trim())
        .bind(texter.momstext.trim())
        .bind(texter.leveransdatum.map(|d| d.format("%Y-%m-%d").to_string()))
        .bind(f.id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(f)
}

pub(crate) async fn skapa_utkast_tx(
    tx: &mut SkrivTx<'_>,
    ctx: &ForetagCtx,
    kund_id: i64,
    betalningsvillkor: i64,
    rader: &[NyFakturaRad],
) -> Result<Faktura> {
    if rader.is_empty() {
        return Err(Fel::regel("Lägg till minst en fakturarad"));
    }
    let _kund: Kund = sqlx::query_as("SELECT * FROM kund WHERE id = ? AND foretag_id = ?")
        .bind(kund_id)
        .bind(ctx.id())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| Fel::saknas("Kunden finns inte"))?;

    let res = sqlx::query(
        "INSERT INTO faktura (foretag_id, kund_id, betalningsvillkor, skapad_av_id) VALUES (?, ?, ?, ?)",
    )
    .bind(ctx.id())
    .bind(kund_id)
    .bind(betalningsvillkor)
    .bind(ctx.actor.user_id)
    .execute(&mut **tx)
    .await?;
    let fid = res.last_insert_rowid();

    for r in rader {
        sqlx::query(
            "INSERT INTO fakturarad (faktura_id, extern_artikel_ref, beskrivning, antal_tusendelar, enhet, apris_ore, momssats) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(fid)
        .bind(&r.extern_artikel_ref)
        .bind(r.beskrivning.trim())
        .bind(r.antal_tusendelar)
        .bind(r.enhet.trim())
        .bind(r.apris_ore)
        .bind(i64::from(r.momssats))
        .execute(&mut **tx)
        .await?;
    }
    let f: Faktura = sqlx::query_as("SELECT * FROM faktura WHERE id = ?")
        .bind(fid)
        .fetch_one(&mut **tx)
        .await?;
    Ok(f)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UppdateraKund {
    pub namn: Option<String>,
    pub orgnr: Option<String>,
    pub momsregnr: Option<String>,
    pub referens: Option<String>,
    pub adress: Option<String>,
    pub postnr: Option<String>,
    pub ort: Option<String>,
    pub land: Option<String>,
    pub epost: Option<String>,
    pub betalningsvillkor: Option<i64>,
    pub aktiv: Option<bool>,
}

/// Uppdaterar en befintlig kund och loggar ändringen.
pub async fn uppdatera_kund(
    db: &Db,
    ctx: &ForetagCtx,
    kund_id: i64,
    andring: &UppdateraKund,
) -> Result<Kund> {
    let mut tx = db.begin_handelse(ctx, "uppdatera_kund").await?;
    let kund = andra_kund_i(&mut tx, ctx, kund_id, andring).await?;
    tx.commit().await?;
    Ok(kund)
}

pub(crate) async fn andra_kund_i(
    tx: &mut SkrivTx<'_>,
    ctx: &ForetagCtx,
    kund_id: i64,
    andring: &UppdateraKund,
) -> Result<Kund> {
    if let Some(ref n) = andring.namn {
        if n.trim().is_empty() {
            return Err(Fel::regel("Kundens namn får inte vara tomt"));
        }
    }
    if let Some(v) = andring.betalningsvillkor {
        if v < 0 {
            return Err(Fel::regel("Betalningsvillkor kan inte vara negativt"));
        }
    }

    let fore: Kund = sqlx::query_as("SELECT * FROM kund WHERE id = ? AND foretag_id = ?")
        .bind(kund_id)
        .bind(ctx.id())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| Fel::saknas("Kunden finns inte"))?;

    let namn = andring.namn.as_deref().map(str::trim).unwrap_or(&fore.namn);
    let orgnr = andring.orgnr.as_deref().map(str::trim).unwrap_or(&fore.orgnr);
    let momsregnr = andring.momsregnr.as_deref().map(str::trim).unwrap_or(&fore.momsregnr);
    let referens = andring.referens.as_deref().map(str::trim).unwrap_or(&fore.referens);
    let adress = andring.adress.as_deref().map(str::trim).unwrap_or(&fore.adress);
    let postnr = andring.postnr.as_deref().map(str::trim).unwrap_or(&fore.postnr);
    let ort = andring.ort.as_deref().map(str::trim).unwrap_or(&fore.ort);
    let land = andring.land.as_deref().map(str::trim).unwrap_or(&fore.land);
    let epost = andring.epost.as_deref().map(str::trim).unwrap_or(&fore.epost);
    let betalningsvillkor = andring.betalningsvillkor.or(fore.betalningsvillkor);
    let aktiv = andring.aktiv.unwrap_or(fore.aktiv);

    sqlx::query(
        "UPDATE kund SET \
         namn = ?, orgnr = ?, momsregnr = ?, referens = ?, adress = ?, \
         postnr = ?, ort = ?, land = ?, epost = ?, betalningsvillkor = ?, aktiv = ? \
         WHERE id = ?",
    )
    .bind(namn)
    .bind(orgnr)
    .bind(momsregnr)
    .bind(referens)
    .bind(adress)
    .bind(postnr)
    .bind(ort)
    .bind(land)
    .bind(epost)
    .bind(betalningsvillkor)
    .bind(aktiv)
    .bind(fore.id)
    .execute(&mut **tx)
    .await?;

    let uppd: Kund = sqlx::query_as("SELECT * FROM kund WHERE id = ?")
        .bind(fore.id)
        .fetch_one(&mut **tx)
        .await?;
    Ok(uppd)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UppdateraFakturaUtkast {
    pub kund_id: Option<i64>,
    pub betalningsvillkor: Option<i64>,
    pub er_referens: Option<String>,
    pub meddelande: Option<String>,
    pub momsfritt: Option<String>,
    pub momstext: Option<String>,
    /// ÅÅÅÅ-MM-DD. Tom sträng tar bort datumet.
    pub leveransdatum: Option<String>,
    pub rader: Option<Vec<NyFakturaRad>>,
}

/// Ändrar ett fakturautkast (huvud och/eller rader). Utfärdade fakturor är låsta och nekas.
pub async fn uppdatera_utkast(
    db: &Db,
    ctx: &ForetagCtx,
    faktura_id: i64,
    andring: &UppdateraFakturaUtkast,
) -> Result<Faktura> {
    if let Some(ref rader) = andring.rader {
        if rader.is_empty() {
            return Err(Fel::regel("Lägg till minst en fakturarad"));
        }
    }
    if let Some(v) = andring.betalningsvillkor {
        if v < 0 {
            return Err(Fel::regel("Betalningsvillkor kan inte vara negativt"));
        }
    }

    let mut tx = db.begin_handelse(ctx, "uppdatera_faktura_utkast").await?;
    let fore: Faktura = sqlx::query_as("SELECT * FROM faktura WHERE id = ? AND foretag_id = ?")
        .bind(faktura_id)
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Fakturan finns inte"))?;
    if fore.nummer.is_some() {
        return Err(Fel::regel(
            "En utfärdad faktura kan inte ändras. Skapa en kreditfaktura i stället.",
        ));
    }

    let kund_id = match andring.kund_id {
        Some(kid) => {
            let finns: Option<(i64,)> =
                sqlx::query_as("SELECT id FROM kund WHERE id = ? AND foretag_id = ?")
                    .bind(kid)
                    .bind(ctx.id())
                    .fetch_optional(&mut *tx)
                    .await?;
            if finns.is_none() {
                return Err(Fel::saknas("Kunden finns inte"));
            }
            kid
        }
        None => fore.kund_id,
    };
    let betalningsvillkor = andring.betalningsvillkor.unwrap_or(fore.betalningsvillkor);
    let er_referens = andring
        .er_referens
        .as_deref()
        .map(str::trim)
        .unwrap_or(&fore.er_referens);
    let meddelande = andring
        .meddelande
        .as_deref()
        .map(str::trim)
        .unwrap_or(&fore.meddelande);
    let momsfritt = andring
        .momsfritt
        .as_deref()
        .map(str::trim)
        .unwrap_or(&fore.momsfritt);
    let momstext = andring
        .momstext
        .as_deref()
        .map(str::trim)
        .unwrap_or(&fore.momstext);
    let leveransdatum = match andring.leveransdatum.as_deref().map(str::trim) {
        None => fore.leveransdatum.clone(),
        Some("") => None,
        Some(d) => {
            let d = NaiveDate::parse_from_str(d, "%Y-%m-%d")
                .map_err(|_| Fel::regel("Ogiltigt leveransdatum. Skriv ÅÅÅÅ-MM-DD."))?;
            Some(d.format("%Y-%m-%d").to_string())
        }
    };

    sqlx::query(
        "UPDATE faktura SET \
         kund_id = ?, betalningsvillkor = ?, er_referens = ?, meddelande = ?, momsfritt = ?, momstext = ?, \
         leveransdatum = ? \
         WHERE id = ?",
    )
    .bind(kund_id)
    .bind(betalningsvillkor)
    .bind(er_referens)
    .bind(meddelande)
    .bind(momsfritt)
    .bind(momstext)
    .bind(leveransdatum)
    .bind(fore.id)
    .execute(&mut *tx)
    .await?;

    if let Some(ref rader) = andring.rader {
        sqlx::query("DELETE FROM fakturarad WHERE faktura_id = ?")
            .bind(fore.id)
            .execute(&mut *tx)
            .await?;
        for r in rader {
            sqlx::query(
                "INSERT INTO fakturarad (faktura_id, extern_artikel_ref, beskrivning, antal_tusendelar, enhet, apris_ore, momssats) \
                 VALUES (?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(fore.id)
            .bind(&r.extern_artikel_ref)
            .bind(r.beskrivning.trim())
            .bind(r.antal_tusendelar)
            .bind(r.enhet.trim())
            .bind(r.apris_ore)
            .bind(i64::from(r.momssats))
            .execute(&mut *tx)
            .await?;
        }
    }

    let uppd: Faktura = sqlx::query_as("SELECT * FROM faktura WHERE id = ?")
        .bind(fore.id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(uppd)
}

/// Tar bort ett fakturautkast. Utfärdade fakturor är låsta och nekas.
pub async fn ta_bort_utkast(db: &Db, ctx: &ForetagCtx, faktura_id: i64) -> Result<()> {
    let mut tx = db.begin_handelse(ctx, "ta_bort_faktura_utkast").await?;
    let fore: Faktura = sqlx::query_as("SELECT * FROM faktura WHERE id = ? AND foretag_id = ?")
        .bind(faktura_id)
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Fakturan finns inte"))?;
    if fore.nummer.is_some() {
        return Err(Fel::regel("En utfärdad faktura kan inte tas bort."));
    }

    sqlx::query("DELETE FROM faktura WHERE id = ?")
        .bind(fore.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Säljarens och köparens uppgifter och mallen, som de är när fakturan eller dokumentet får sitt nummer.
pub(crate) async fn uppgifter_nu(tx: &mut SkrivTx<'_>, foretag: &Foretag, kund: &Kund) -> Result<serde_json::Value> {
    let mall: Option<Mall> =
        sqlx::query_as("SELECT * FROM mall WHERE foretag_id = ?").bind(foretag.id).fetch_optional(&mut **tx).await?;
    Ok(serde_json::json!({
        "foretag": {
            "namn": foretag.namn, "orgnr": foretag.orgnr, "momsregnr": foretag.momsregnr,
            "adress": foretag.adress, "postnr": foretag.postnr, "ort": foretag.ort, "sate": foretag.sate,
            "epost": foretag.epost, "telefon": foretag.telefon, "f_skatt": foretag.f_skatt,
            "bankgiro": foretag.bankgiro, "plusgiro": foretag.plusgiro, "swish": foretag.swish, "iban": foretag.iban,
        },
        "kund": kund,
        "mall": mall.unwrap_or_else(|| Mall::standard(foretag.id)),
    }))
}

/// Uppgifterna att skriva ut: de sparade i `kopia` när de finns, annars dagens. En utfärdad faktura ändras
/// därför inte när kunden eller företaget byter adress.
pub fn uppgifter_vid_utfardandet(foretag: Foretag, kund: Kund, kopia: Option<&str>) -> (Foretag, Kund) {
    fn med_sparade<T: Serialize + serde::de::DeserializeOwned>(nu: T, sparade: &serde_json::Value) -> T {
        let Ok(mut v) = serde_json::to_value(&nu) else { return nu };
        // Äldre kopior saknar postnumret. Då används dagens adress hel, i stället för en blandning.
        let hel_adress = sparade.get("postnr").is_some();
        for (namn, varde) in sparade.as_object().into_iter().flatten() {
            if !hel_adress && matches!(namn.as_str(), "adress" | "ort") {
                continue;
            }
            if let Some(plats) = v.get_mut(namn).filter(|p| std::mem::discriminant(*p) == std::mem::discriminant(varde)) {
                *plats = varde.clone();
            }
        }
        serde_json::from_value(v).unwrap_or(nu)
    }
    let sparat: serde_json::Value = kopia.and_then(|k| serde_json::from_str(k).ok()).unwrap_or_default();
    (med_sparade(foretag, &sparat["foretag"]), med_sparade(kund, &sparat["kund"]))
}

/// En faktura som fått sitt nummer, och hur den bokfördes. Vid kontantmetoden bokförs den oftast först när den betalas.
pub(crate) struct Utfardad {
    pub faktura: Faktura,
    pub rader: Vec<FakturaRad>,
    pub verifikation: Option<VerifikationMedRader>,
}

/// Utfärdar en faktura: ger nästa fakturanummer (låser raden via BFL-trigger) och bokför mot 1510
/// vid faktureringsmetoden – allt inom en enda atomär skrivtransaktion.
pub async fn utfarda(db: &Db, ctx: &ForetagCtx, faktura_id: i64, datum: NaiveDate) -> Result<Faktura> {
    Ok(utfarda_med_verifikation(db, ctx, faktura_id, datum).await?.faktura)
}

pub(crate) async fn utfarda_med_verifikation(
    db: &Db,
    ctx: &ForetagCtx,
    faktura_id: i64,
    datum: NaiveDate,
) -> Result<Utfardad> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "utfarda_faktura").await?;

    let foretag: Foretag = sqlx::query_as("SELECT * FROM foretag WHERE id = ?")
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Företaget finns inte"))?;

    let f: Faktura = sqlx::query_as("SELECT * FROM faktura WHERE id = ? AND foretag_id = ?")
        .bind(faktura_id)
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Fakturan finns inte"))?;
    if f.nummer.is_some() {
        return Err(Fel::konflikt("Fakturan är redan utfärdad"));
    }

    let kund: Kund = sqlx::query_as("SELECT * FROM kund WHERE id = ?")
        .bind(f.kund_id)
        .fetch_one(&mut *tx)
        .await?;
    let rader: Vec<FakturaRad> =
        sqlx::query_as("SELECT * FROM fakturarad WHERE faktura_id = ? ORDER BY id")
            .bind(f.id)
            .fetch_all(&mut *tx)
            .await?;
    if rader.is_empty() {
        return Err(Fel::regel("Fakturan saknar rader"));
    }

    let nummer = foretag.nasta_fakturanr;
    sqlx::query("UPDATE foretag SET nasta_fakturanr = nasta_fakturanr + 1 WHERE id = ?")
        .bind(ctx.id())
        .execute(&mut *tx)
        .await?;

    let forfallodatum = datum + Duration::days(f.betalningsvillkor);
    let kopia = uppgifter_nu(&mut tx, &foretag, &kund).await?;
    let nu = Utc::now().to_rfc3339();

    sqlx::query(
        "UPDATE faktura SET nummer = ?, datum = ?, forfallodatum = ?, kopia = ?, utfardad = ? WHERE id = ?",
    )
    .bind(nummer)
    .bind(datum.format("%Y-%m-%d").to_string())
    .bind(forfallodatum.format("%Y-%m-%d").to_string())
    .bind(kopia.to_string())
    .bind(&nu)
    .bind(f.id)
    .execute(&mut *tx)
    .await?;

    let utfardad: Faktura = sqlx::query_as("SELECT * FROM faktura WHERE id = ?")
        .bind(f.id)
        .fetch_one(&mut *tx)
        .await?;

    // Vid faktureringsmetoden bokförs kundfordran direkt mot 1510 i samma transaktion
    let mut verifikation = None;
    if foretag.bokforingsmetod() == Metod::Faktura {
        let summor = fakturasummor(&rader);
        let mut vrader = vec![NyRad {
            konto: kontoplan::KUNDFORDRAN,
            ore: summor.total,
        }];
        for (sats, netto, moms) in summor.satser {
            let (fk, mk) = kontoplan::forsaljningskonton(sats).unwrap_or((3004, 2611));
            vrader.push(NyRad {
                konto: fk,
                ore: -netto,
            });
            if !moms.is_zero() {
                vrader.push(NyRad {
                    konto: mk,
                    ore: -moms,
                });
            }
        }
        let ver = tjanst::bokfor_tx(
            &mut tx,
            &konton,
            ctx,
            &NyVerifikation {
                datum,
                text: format!("Faktura {nummer} till {}", kund.namn),
                motpart: kund.namn.clone(),
                hanvisning: format!("Faktura {nummer}"),
                kalla: "utfardad".to_string(),
                rader: vrader,
                rattar_id: None,
                i_last_period: false,
            },
        )
        .await?;
        sqlx::query(
            "INSERT INTO koppling (verifikation_id, faktura_id, skapad_av_id) VALUES (?, ?, ?)",
        )
        .bind(ver.verifikation.id)
        .bind(utfardad.id)
        .bind(ctx.actor.user_id)
        .execute(&mut *tx)
        .await?;
        verifikation = Some(ver);
    }

    tx.commit().await?;
    Ok(Utfardad { faktura: utfardad, rader, verifikation })
}

/// Fakturans rader tillsammans med raderna på dess utfärdade kreditfakturor, alltså det som återstår av den.
/// Med `dag` räknas bara kreditfakturor till och med det datumet.
pub(crate) async fn rader_efter_kredit(
    anslutning: &mut sqlx::SqliteConnection,
    faktura_id: i64,
    dag: Option<&str>,
) -> Result<Vec<FakturaRad>> {
    let rader = sqlx::query_as(
        "SELECT r.* FROM fakturarad r JOIN faktura f ON f.id = r.faktura_id \
         WHERE f.id = ?1 \
            OR (f.krediterar_id = ?1 AND f.nummer IS NOT NULL AND (?2 IS NULL OR f.datum <= ?2)) \
         ORDER BY r.id",
    )
    .bind(faktura_id)
    .bind(dag)
    .fetch_all(&mut *anslutning)
    .await?;
    Ok(rader)
}

/// Skapar och utfärdar en kreditfaktura kopplad till en utfärdad originalfaktura (hel eller partiell),
/// bokför krediteringen mot 1510 vid faktureringsmetoden och kopplar verifikationen till båda fakturorna.
pub async fn kreditera(
    db: &Db,
    ctx: &ForetagCtx,
    original_id: i64,
    datum: NaiveDate,
    rader: Option<&[NyFakturaRad]>,
    meddelande: &str,
) -> Result<Faktura> {
    Ok(kreditera_med_verifikation(db, ctx, original_id, datum, rader, meddelande).await?.faktura)
}

pub(crate) async fn kreditera_med_verifikation(
    db: &Db,
    ctx: &ForetagCtx,
    original_id: i64,
    datum: NaiveDate,
    rader: Option<&[NyFakturaRad]>,
    meddelande: &str,
) -> Result<Utfardad> {
    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "kreditera_faktura").await?;

    let foretag: crate::foretag::Foretag =
        sqlx::query_as("SELECT * FROM foretag WHERE id = ?")
            .bind(ctx.id())
            .fetch_one(&mut *tx)
            .await?;

    let orig: Faktura = sqlx::query_as("SELECT * FROM faktura WHERE id = ? AND foretag_id = ?")
        .bind(original_id)
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Originalfakturan finns inte"))?;
    let Some(orig_nr) = orig.nummer else {
        return Err(Fel::regel("Originalfakturan är inte utfärdad ännu"));
    };
    if orig.krediterar_id.is_some() {
        return Err(Fel::regel("En kreditfaktura kan inte krediteras"));
    }
    let datum_s = datum.format("%Y-%m-%d").to_string();
    if orig.datum.as_deref().is_some_and(|d| datum_s.as_str() < d) {
        return Err(Fel::regel("Kreditfakturan kan inte ha tidigare datum än fakturan den krediterar"));
    }

    let kund: Kund = sqlx::query_as("SELECT * FROM kund WHERE id = ?")
        .bind(orig.kund_id)
        .fetch_one(&mut *tx)
        .await?;
    let orig_rader: Vec<FakturaRad> =
        sqlx::query_as("SELECT * FROM fakturarad WHERE faktura_id = ? ORDER BY id")
            .bind(orig.id)
            .fetch_all(&mut *tx)
            .await?;

    let medd = if meddelande.trim().is_empty() {
        format!("Krediterar faktura {orig_nr}")
    } else {
        meddelande.trim().to_string()
    };

    // Skapa kreditfakturan som utkast först så att rader kan läggas till innan numret låser den
    let ins = sqlx::query(
        "INSERT INTO faktura (foretag_id, kund_id, krediterar_id, betalningsvillkor, meddelande, momsfritt, momstext, skapad_av_id) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(ctx.id())
    .bind(orig.kund_id)
    .bind(orig.id)
    .bind(orig.betalningsvillkor)
    .bind(&medd)
    .bind(&orig.momsfritt)
    .bind(&orig.momstext)
    .bind(ctx.actor.user_id)
    .execute(&mut *tx)
    .await?;
    let kid = ins.last_insert_rowid();

    match rader {
        Some(custom) => {
            if custom.is_empty() {
                return Err(Fel::regel("Lägg till minst en kreditrad"));
            }
            for r in custom {
                let apris = -r.apris_ore; // en rabattrad byter också tecken
                sqlx::query(
                    "INSERT INTO fakturarad (faktura_id, extern_artikel_ref, beskrivning, antal_tusendelar, enhet, apris_ore, momssats) \
                     VALUES (?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(kid)
                .bind(&r.extern_artikel_ref)
                .bind(r.beskrivning.trim())
                .bind(r.antal_tusendelar)
                .bind(r.enhet.trim())
                .bind(apris)
                .bind(i64::from(r.momssats))
                .execute(&mut *tx)
                .await?;
            }
        }
        None => {
            for r in &orig_rader {
                let apris = -r.apris_ore; // en rabattrad byter också tecken
                sqlx::query(
                    "INSERT INTO fakturarad (faktura_id, extern_artikel_ref, article_number, stock_location, beskrivning, antal_tusendelar, enhet, apris_ore, momssats) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(kid)
                .bind(&r.extern_artikel_ref)
                .bind(&r.article_number)
                .bind(&r.stock_location)
                .bind(&r.beskrivning)
                .bind(r.antal_tusendelar)
                .bind(&r.enhet)
                .bind(apris)
                .bind(r.momssats)
                .execute(&mut *tx)
                .await?;
            }
        }
    }

    let kredit_rader: Vec<FakturaRad> =
        sqlx::query_as("SELECT * FROM fakturarad WHERE faktura_id = ? ORDER BY id")
            .bind(kid)
            .fetch_all(&mut *tx)
            .await?;

    // Summan av alla kreditfakturor får aldrig överstiga originalet, räknat för varje momssats
    let mut kvar: BTreeMap<u8, i64> = BTreeMap::new();
    let mut fran_borjan: BTreeMap<u8, i64> = BTreeMap::new();
    for r in &orig_rader {
        *fran_borjan.entry(r.momssats as u8).or_insert(0) += r.netto().raw();
    }
    for r in rader_efter_kredit(&mut tx, orig.id, None).await?.iter().chain(&kredit_rader) {
        *kvar.entry(r.momssats as u8).or_insert(0) += r.netto().raw();
    }
    for (sats, kvar) in kvar {
        let ursprung = fran_borjan.get(&sats).copied().unwrap_or(0);
        if !(ursprung.min(0)..=ursprung.max(0)).contains(&kvar) {
            return Err(Fel::regel(format!(
                "Krediteringen överstiger det som återstår av faktura {orig_nr} med {sats} % moms"
            )));
        }
    }

    let nummer = foretag.nasta_fakturanr;
    sqlx::query("UPDATE foretag SET nasta_fakturanr = nasta_fakturanr + 1 WHERE id = ?")
        .bind(ctx.id())
        .execute(&mut *tx)
        .await?;

    let forfallodatum = datum + Duration::days(orig.betalningsvillkor);
    let mut kopia = uppgifter_nu(&mut tx, &foretag, &kund).await?;
    kopia["krediterar_nummer"] = orig_nr.into();
    let nu = Utc::now().to_rfc3339();

    sqlx::query(
        "UPDATE faktura SET nummer = ?, datum = ?, forfallodatum = ?, kopia = ?, utfardad = ? WHERE id = ?",
    )
    .bind(nummer)
    .bind(datum.format("%Y-%m-%d").to_string())
    .bind(forfallodatum.format("%Y-%m-%d").to_string())
    .bind(kopia.to_string())
    .bind(&nu)
    .bind(kid)
    .execute(&mut *tx)
    .await?;

    let utfardad: Faktura = sqlx::query_as("SELECT * FROM faktura WHERE id = ?")
        .bind(kid)
        .fetch_one(&mut *tx)
        .await?;

    // Vid kontantmetoden ligger fakturan på 1510 om den togs upp som fordran vid ett bokslut
    let (kvar_1510,): (i64,) = sqlx::query_as(
        "SELECT COALESCE(SUM(r.ore), 0) FROM verifikationrad r \
         JOIN koppling k ON k.verifikation_id = r.verifikation_id \
         WHERE k.faktura_id = ? AND k.makulerad = 0 AND r.konto_id = ?",
    )
    .bind(orig.id)
    .bind(i64::from(kontoplan::KUNDFORDRAN))
    .fetch_one(&mut *tx)
    .await?;

    let mut verifikation = None;
    if foretag.bokforingsmetod() == Metod::Faktura || kvar_1510 > 0 {
        let ny_ver = bygg_kredit_verifikation(&utfardad, orig_nr, &kund.namn, &kredit_rader, datum);
        let ver = tjanst::bokfor_tx(&mut tx, &konton, ctx, &ny_ver).await?;
        // Koppla kreditverifikationen till både kreditfakturan och originalfakturan (så reskontran regleras)
        sqlx::query(
            "INSERT INTO koppling (verifikation_id, faktura_id, skapad_av_id) VALUES (?, ?, ?)",
        )
        .bind(ver.verifikation.id)
        .bind(utfardad.id)
        .bind(ctx.actor.user_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO koppling (verifikation_id, faktura_id, skapad_av_id) VALUES (?, ?, ?)",
        )
        .bind(ver.verifikation.id)
        .bind(orig.id)
        .bind(ctx.actor.user_id)
        .execute(&mut *tx)
        .await?;
        verifikation = Some(ver);
    }

    tx.commit().await?;
    Ok(Utfardad { faktura: utfardad, rader: kredit_rader, verifikation })
}

/// Bygger verifikationen för en utfärdad kreditfaktura mot 1510, intäkts- och momskonton.
pub(crate) fn bygg_kredit_verifikation(
    kredit: &Faktura,
    orig_nr: i64,
    kund_namn: &str,
    kredit_rader: &[FakturaRad],
    datum: NaiveDate,
) -> NyVerifikation {
    let nummer = kredit.nummer.unwrap_or(0);
    let summor = fakturasummor(kredit_rader);
    let mut vrader = vec![NyRad {
        konto: kontoplan::KUNDFORDRAN,
        ore: summor.total, // negativt -> kredit 1510
    }];
    for (sats, netto, moms) in summor.satser {
        let (fk, mk) = kontoplan::forsaljningskonton(sats).unwrap_or((3004, 2611));
        vrader.push(NyRad {
            konto: fk,
            ore: -netto, // positivt -> debet intäkt
        });
        if !moms.is_zero() {
            vrader.push(NyRad {
                konto: mk,
                ore: -moms, // positivt -> debet utgående moms
            });
        }
    }
    NyVerifikation {
        datum,
        text: format!("Kreditfaktura {nummer} (avser faktura {orig_nr}) till {kund_namn}"),
        motpart: kund_namn.to_string(),
        hanvisning: format!("Kreditfaktura {nummer} / Faktura {orig_nr}"),
        kalla: "utfardad".to_string(),
        rader: vrader,
        rattar_id: None,
        i_last_period: false,
    }
}

/// Genererar UsingQR-payload (för bankgiro/plusgiro) eller Swish-QR (endast 123-nummer) som SVG.
pub fn betal_qr_svg(payload: &str) -> Result<String> {
    let code = QrCode::new(payload.as_bytes())
        .map_err(|e| Fel::regel(format!("Kunde inte skapa QR-kod: {e}")))?;
    Ok(code.render::<qrcode::render::svg::Color>().build())
}

/// Bygger Swish-sträng för företagsnummer som börjar med 123.
pub fn swish_payload(swish_nr: &str, belopp: Ore, meddelande: &str) -> Option<String> {
    let digits: String = swish_nr.chars().filter(|c| c.is_ascii_digit()).collect();
    if !digits.starts_with("123") || digits.len() != 10 || belopp.raw() <= 0 {
        return None;
    }
    Some(format!(
        "C{digits};{};{};0",
        belopp.decimal_str().replace('.', ","),
        meddelande.chars().take(50).collect::<String>()
    ))
}
