//! Hantering av kvitton, leverantörsfakturor och bilagor (`underlag`).

use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::ctx::ForetagCtx;
use crate::db::{Db, SkrivTx};
use crate::filstore::{validera_bild, FileStore};
use crate::kontoplan;
use crate::foretag::{alla_konton, hamta_foretag, Foretag, Konto};
use crate::tjanst::{self, NyRad, NyVerifikation, ProvkorResultat, Verifikation, VerifikationMedRader, VerifikationRad};
use crate::types::{avrunda_kvot, idag, Fel, Metod, Ore, Result};

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Underlag {
    pub id: i64,
    pub foretag_id: i64,
    pub fil: String,
    pub visning: String,
    pub filnamn: String,
    pub mime: String,
    pub sha256: String,
    pub skapad: String,
    pub skapad_av_id: i64,
    pub status: String,
    pub forsok: i64,
    pub leverantor: String,
    pub datum: Option<String>,
    pub forfallodatum: Option<String>,
    pub total_ore: Option<i64>,
    pub moms_ore: i64,
    pub valuta: String,
    pub konto_id: Option<i64>,
    pub betalt_med: String,
    pub bankkonto_id: Option<i64>,
    pub delagare_id: Option<i64>,
    pub utlagg_av_id: Option<i64>,
    pub omvand: String,
    pub beskrivning: String,
    pub egna_rader: Option<String>,
    pub tolkning: Option<String>,
    pub varningar: String,
}

/// Laddar upp ett nytt underlag (kvitto eller leverantörsfaktura) med SHA-256-kontroll.
pub async fn spara(
    db: &Db,
    store: &FileStore,
    ctx: &ForetagCtx,
    filnamn: &str,
    mime: &str,
    data: &[u8],
) -> Result<Underlag> {
    if data.is_empty() {
        return Err(Fel::regel("Filen är tom"));
    }
    if mime.starts_with("image/") {
        validera_bild(data)?;
    }

    let sha = FileStore::sha256_hex(data);
    let finns: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM underlag WHERE foretag_id = ? AND sha256 = ? LIMIT 1")
            .bind(ctx.id())
            .bind(&sha)
            .fetch_optional(db.pool())
            .await?;
    if finns.is_some() {
        return Err(Fel::konflikt("Den här filen är redan uppladdad"));
    }

    let nu = crate::types::idag();
    let safe_name = FileStore::sanitize_filename(filnamn);
    let rel_path = format!(
        "{}/underlag/{}/{:02}/{}_{}",
        ctx.id(),
        nu.year(),
        nu.month(),
        &sha[..12],
        safe_name
    );
    let sparad = store.write_atomic(&rel_path, data)?;

    let mut tx = db.begin_handelse(ctx, "ladda_upp_underlag").await?;
    let res = sqlx::query(
        "INSERT INTO underlag (foretag_id, fil, filnamn, mime, sha256, skapad_av_id, status) \
         VALUES (?, ?, ?, ?, ?, ?, 'ny')",
    )
    .bind(ctx.id())
    .bind(&sparad.rel_path)
    .bind(filnamn.chars().take(200).collect::<String>())
    .bind(mime.chars().take(40).collect::<String>())
    .bind(&sparad.sha256)
    .bind(ctx.actor.user_id)
    .execute(&mut *tx)
    .await?;
    let id = res.last_insert_rowid();

    let u: Underlag = sqlx::query_as("SELECT * FROM underlag WHERE id = ?")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    Db::logga_andring(
        &mut tx,
        ctx,
        "Underlag",
        u.id,
        "ny",
        &u.filnamn,
        &serde_json::json!({"filnamn": u.filnamn}),
    )
    .await?;
    tx.commit().await?;
    Ok(u)
}

/// Raderna för ett köp, utom betalningen. `belopp` är den del av fakturan som bokförs nu, `fore` det som redan är
/// bokfört (så att momsen på delbetalningar tillsammans blir rätt på öret) och `moms_ore` den avlästa momsen på delen.
///
/// Vid omvänd moms räknas momsen ut här. Beloppet förs till inköpskontot för rätt momsruta och tillbaka på 4598, så
/// att kostnaden ligger på valt konto. Är valt konto redan ett konto för rutan behövs inte det.
pub(crate) fn kopsrader(
    konton: &BTreeMap<u16, Konto>,
    momsregistrerad: bool,
    omvand: &str,
    kostnadskonto: u16,
    fore: Ore,
    belopp: Ore,
    moms_ore: Ore,
) -> Result<Vec<NyRad>> {
    let rad = |konto, ore| NyRad { konto, ore: Ore(ore) };
    if omvand.is_empty() {
        let mut rader = vec![rad(kostnadskonto, belopp.raw() - moms_ore.raw())];
        if !moms_ore.is_zero() {
            rader.push(rad(kontoplan::INGAENDE_MOMS, moms_ore.raw()));
        }
        return Ok(rader);
    }
    let (inkopskonto, ingaende) =
        kontoplan::omvand_moms(omvand).ok_or_else(|| Fel::regel(format!("Okänd typ av omvänd moms: {omvand}")))?;
    if !moms_ore.is_zero() {
        return Err(Fel::regel("Ett köp med omvänd moms har ingen moms på fakturan. Sätt momsen till 0."));
    }
    let mut rader = vec![rad(kostnadskonto, belopp.raw())];
    if !momsregistrerad {
        return Ok(rader);
    }
    let ruta = |k: u16| konton.get(&k).map(|k| k.momskod.as_str()).unwrap_or_default();
    match ruta(kostnadskonto) {
        r if r == ruta(inkopskonto) => {}
        "20" | "21" | "22" | "23" | "24" => {
            return Err(Fel::regel(format!(
                "Konto {kostnadskonto} hör till en annan sorts omvänd moms. Välj ett annat konto eller ändra typen."
            )));
        }
        _ => {
            rader.push(rad(inkopskonto, belopp.raw()));
            rader.push(rad(kontoplan::JUSTERING_OMVAND, -belopp.raw()));
        }
    }
    let moms_pa = |ore: i64| avrunda_kvot(i128::from(ore) * 25, 100);
    let moms = moms_pa(fore.raw() + belopp.raw()) - moms_pa(fore.raw());
    if moms != 0 {
        rader.push(rad(kontoplan::UTGAENDE_MOMS_OMVAND, -moms));
        rader.push(rad(ingaende, moms));
    }
    Ok(rader)
}

#[allow(clippy::too_many_arguments)]
fn bygg_underlag_verifikation(
    konton: &BTreeMap<u16, Konto>,
    momsregistrerad: bool,
    u: &Underlag,
    datum: NaiveDate,
    leverantor: &str,
    text: &str,
    kostnadskonto: u16,
    total_ore: Ore,
    moms_ore: Ore,
    motkonto: Option<u16>,
) -> Result<NyVerifikation> {
    if total_ore.raw() <= 0 {
        return Err(Fel::regel("Beloppet måste vara större än noll"));
    }
    if moms_ore.raw() < 0 || moms_ore.raw() >= total_ore.raw() {
        return Err(Fel::regel("Ogiltigt momsbelopp"));
    }
    if u.status == "bokford" {
        return Err(Fel::konflikt("Underlaget är redan bokfört"));
    }

    let mot = motkonto.unwrap_or(kontoplan::BANK);
    let mut rader = kopsrader(konton, momsregistrerad, &u.omvand, kostnadskonto, Ore(0), total_ore, moms_ore)?;
    rader.push(NyRad {
        konto: mot,
        ore: -total_ore,
    });

    Ok(NyVerifikation {
        datum,
        text: text.to_string(),
        motpart: leverantor.to_string(),
        hanvisning: u.filnamn.clone(),
        kalla: "kvitto".to_string(),
        rader,
        rattar_id: None,
        i_last_period: false,
    })
}

/// En leverantörsskuld är bokförd men `obetald`, så statusen räcker inte för att hindra dubbel bokföring.
pub(crate) async fn kontrollera_ej_kopplat(anslutning: &mut sqlx::SqliteConnection, underlag_id: i64) -> Result<()> {
    let kopplat: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM koppling WHERE underlag_id = ? AND makulerad = 0 LIMIT 1")
            .bind(underlag_id)
            .fetch_optional(&mut *anslutning)
            .await?;
    if kopplat.is_some() {
        return Err(Fel::konflikt("Underlaget är redan bokfört"));
    }
    Ok(())
}

/// Provkör bokföring av ett underlag utan att spara något i databasen.
#[allow(clippy::too_many_arguments)]
pub async fn provkor_bokfor_underlag(
    db: &Db,
    ctx: &ForetagCtx,
    underlag_id: i64,
    datum: NaiveDate,
    leverantor: &str,
    text: &str,
    kostnadskonto: u16,
    total_ore: Ore,
    moms_ore: Ore,
    motkonto: Option<u16>,
) -> Result<tjanst::ProvkorResultat> {
    let konton = alla_konton(db, ctx.id()).await?;
    let momsregistrerad = hamta_foretag(db, ctx.id()).await?.momsregistrerad;
    let u: Underlag =
        sqlx::query_as("SELECT * FROM underlag WHERE id = ? AND foretag_id = ?")
            .bind(underlag_id)
            .bind(ctx.id())
            .fetch_optional(db.pool())
            .await?
            .ok_or_else(|| Fel::saknas("Underlaget finns inte"))?;
    let ny_ver = bygg_underlag_verifikation(
        &konton,
        momsregistrerad,
        &u,
        datum,
        leverantor,
        text,
        kostnadskonto,
        total_ore,
        moms_ore,
        motkonto,
    )?;
    {
        let mut anslutning = db.pool().acquire().await?;
        kontrollera_ej_kopplat(&mut anslutning, u.id).await?;
    }
    tjanst::provkor(db, ctx, &ny_ver).await
}

/// Bokför ett underlag och kopplar verifikationen till underlaget i `koppling`.
#[allow(clippy::too_many_arguments)]
pub async fn bokfor_underlag(
    db: &Db,
    ctx: &ForetagCtx,
    underlag_id: i64,
    datum: NaiveDate,
    leverantor: &str,
    text: &str,
    kostnadskonto: u16,
    total_ore: Ore,
    moms_ore: Ore,
    motkonto: Option<u16>,
) -> Result<VerifikationMedRader> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "bokfor_underlag").await?;
    let (momsregistrerad,): (bool,) = sqlx::query_as("SELECT momsregistrerad FROM foretag WHERE id = ?")
        .bind(ctx.id())
        .fetch_one(&mut *tx)
        .await?;

    let u: Underlag =
        sqlx::query_as("SELECT * FROM underlag WHERE id = ? AND foretag_id = ?")
            .bind(underlag_id)
            .bind(ctx.id())
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| Fel::saknas("Underlaget finns inte"))?;
    let ny_ver = bygg_underlag_verifikation(
        &konton,
        momsregistrerad,
        &u,
        datum,
        leverantor,
        text,
        kostnadskonto,
        total_ore,
        moms_ore,
        motkonto,
    )?;

    kontrollera_ej_kopplat(&mut tx, u.id).await?;
    let ver = tjanst::bokfor_tx(&mut tx, &konton, ctx, &ny_ver).await?;

    sqlx::query(
        "INSERT INTO koppling (verifikation_id, underlag_id, skapad_av_id) VALUES (?, ?, ?)",
    )
    .bind(ver.verifikation.id)
    .bind(u.id)
    .bind(ctx.actor.user_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE underlag SET status = 'bokford', leverantor = ?, datum = ?, total_ore = ?, moms_ore = ?, konto_id = ? \
         WHERE id = ?",
    )
    .bind(leverantor.trim())
    .bind(datum.format("%Y-%m-%d").to_string())
    .bind(total_ore.raw())
    .bind(moms_ore.raw())
    .bind(i64::from(kostnadskonto))
    .bind(u.id)
    .execute(&mut *tx)
    .await?;
    crate::betalning::uppdatera_betalstatus_tx(&mut tx, ctx.id(), u.id).await?;
    tx.commit().await?;
    Ok(ver)
}

/// Kopplar ett uppladdat underlag till en befintlig verifikation (låst av BFL-trigger i `koppling`).
pub async fn koppla_till_verifikation(
    db: &Db,
    ctx: &ForetagCtx,
    verifikation_id: i64,
    underlag_id: i64,
) -> Result<i64> {
    let mut tx = db.begin_handelse(ctx, "koppla_underlag").await?;
    let id = koppla_underlag_tx(&mut tx, ctx, verifikation_id, underlag_id).await?;
    tx.commit().await?;
    Ok(id)
}

/// Kopplar underlaget inom en pågående transaktion och loggar det.
pub(crate) async fn koppla_underlag_tx(
    tx: &mut SkrivTx<'_>,
    ctx: &ForetagCtx,
    verifikation_id: i64,
    underlag_id: i64,
) -> Result<i64> {
    // Verifiera att både verifikationen och underlaget tillhör företaget
    let ver_ok: Option<(i64,)> = sqlx::query_as(
        "SELECT v.id FROM verifikation v \
         JOIN rakenskapsar a ON a.id = v.ar_id \
         WHERE v.id = ? AND a.foretag_id = ?",
    )
    .bind(verifikation_id)
    .bind(ctx.id())
    .fetch_optional(&mut **tx)
    .await?;
    if ver_ok.is_none() {
        return Err(Fel::saknas("Verifikationen finns inte"));
    }

    let u: Underlag = sqlx::query_as("SELECT * FROM underlag WHERE id = ? AND foretag_id = ?")
        .bind(underlag_id)
        .bind(ctx.id())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| Fel::saknas("Underlaget finns inte"))?;

    let res = sqlx::query(
        "INSERT INTO koppling (verifikation_id, underlag_id, skapad_av_id) VALUES (?, ?, ?)",
    )
    .bind(verifikation_id)
    .bind(u.id)
    .bind(ctx.actor.user_id)
    .execute(&mut **tx)
    .await?;
    let kid = res.last_insert_rowid();

    if matches!(u.status.as_str(), "ny" | "klar") {
        sqlx::query("UPDATE underlag SET status = 'bokford' WHERE id = ?")
            .bind(u.id)
            .execute(&mut **tx)
            .await?;
    }
    Db::logga_andring(
        tx,
        ctx,
        "Koppling",
        kid,
        "ny",
        &format!("Verifikation #{verifikation_id} – {}", u.filnamn),
        &serde_json::json!({ "verifikation_id": verifikation_id, "underlag_id": u.id }),
    )
    .await?;
    Ok(kid)
}

/// Uppgifter att spara på ett underlag. Fält som utelämnas lämnas orörda.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UnderlagUppgifter {
    #[serde(default)]
    pub leverantor: Option<String>,
    #[serde(default)]
    pub datum: Option<NaiveDate>,
    #[serde(default)]
    pub forfallodatum: Option<NaiveDate>,
    #[serde(default)]
    pub total_ore: Option<Ore>,
    #[serde(default)]
    pub moms_ore: Option<Ore>,
    #[serde(default)]
    pub konto: Option<u16>,
    #[serde(default)]
    pub beskrivning: Option<String>,
    /// Omvänd moms: `eu_tjanst`, `utanfor_eu_tjanst`, `eu_vara` eller `bygg`. Tom sträng tar bort valet.
    #[serde(default)]
    pub omvand: Option<String>,
    /// `true` godkänner underlaget som obetald leverantörsfaktura (kontantmetoden), `false` tar tillbaka godkännandet.
    #[serde(default)]
    pub obetald: Option<bool>,
}

async fn hamta_obokfort(tx: &mut SkrivTx<'_>, ctx: &ForetagCtx, id: i64) -> Result<Underlag> {
    let u: Underlag = sqlx::query_as("SELECT * FROM underlag WHERE id = ? AND foretag_id = ?")
        .bind(id)
        .bind(ctx.id())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| Fel::saknas("Underlaget finns inte"))?;
    if u.status == "bokford" {
        return Err(Fel::konflikt("Underlaget är redan bokfört"));
    }
    kontrollera_ej_kopplat(&mut *tx, u.id).await?;
    Ok(u)
}

/// En avläsning som pågår får inte skriva över det en person just har bestämt.
async fn avbryt_avlasning(tx: &mut SkrivTx<'_>, underlag_id: i64) -> Result<()> {
    sqlx::query(
        "UPDATE avlasning SET status = 'fel', fel = 'Underlaget ändrades av en person under avläsningen' \
         WHERE underlag_id = ? AND status = 'vantar'",
    )
    .bind(underlag_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Sparar uppgifter på ett obokfört underlag utan att bokföra det. Bilagor blir åter underlag som ska bokföras.
pub async fn spara_uppgifter(
    db: &Db,
    ctx: &ForetagCtx,
    underlag_id: i64,
    nya: &UnderlagUppgifter,
) -> Result<Underlag> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "spara_underlag_uppgifter").await?;
    let gammalt = hamta_obokfort(&mut tx, ctx, underlag_id).await?;
    let foretag: Foretag = sqlx::query_as("SELECT * FROM foretag WHERE id = ?")
        .bind(ctx.id())
        .fetch_one(&mut *tx)
        .await?;

    let mut u = gammalt.clone();
    if let Some(v) = &nya.leverantor {
        u.leverantor = v.trim().to_string();
    }
    if let Some(v) = nya.datum {
        u.datum = Some(v.format("%Y-%m-%d").to_string());
    }
    if let Some(v) = nya.forfallodatum {
        u.forfallodatum = Some(v.format("%Y-%m-%d").to_string());
    }
    if let Some(v) = nya.total_ore {
        u.total_ore = Some(v.raw());
    }
    if let Some(v) = nya.moms_ore {
        u.moms_ore = v.raw();
    }
    if let Some(v) = nya.konto {
        if !konton.get(&v).is_some_and(|k| k.aktiv) {
            return Err(Fel::regel(format!("Kontot {v} finns inte eller är inaktivt")));
        }
        u.konto_id = Some(i64::from(v));
    }
    if let Some(v) = &nya.beskrivning {
        u.beskrivning = v.trim().to_string();
    }
    if let Some(v) = &nya.omvand {
        let v = v.trim();
        if !v.is_empty() && kontoplan::omvand_moms(v).is_none() {
            return Err(Fel::regel(format!("Okänd typ av omvänd moms: {v}")));
        }
        u.omvand = v.to_string();
    }

    if !u.omvand.is_empty() && u.moms_ore != 0 {
        return Err(Fel::regel("Ett köp med omvänd moms har ingen moms på fakturan. Sätt momsen till 0."));
    }
    if u.total_ore.is_some_and(|t| t <= 0) {
        return Err(Fel::regel("Beloppet måste vara större än noll"));
    }
    if u.moms_ore < 0 || (u.moms_ore > 0 && u.total_ore.is_none_or(|t| u.moms_ore >= t)) {
        return Err(Fel::regel("Momsen måste vara lägre än totalbeloppet"));
    }
    if u.moms_ore > 0 && !foretag.momsregistrerad {
        return Err(Fel::regel("Företaget är inte momsregistrerat och kan inte dra av moms"));
    }

    let obetald = nya.obetald.unwrap_or(gammalt.status == "obetald");
    if obetald {
        if foretag.bokforingsmetod() == Metod::Faktura {
            return Err(Fel::regel(
                "Vid faktureringsmetoden bokförs en obetald faktura direkt: använd bokfor_underlag med motkonto 2440",
            ));
        }
        if u.leverantor.is_empty() || u.datum.is_none() || u.total_ore.is_none() || u.konto_id.is_none() {
            return Err(Fel::regel(
                "En obetald leverantörsfaktura måste ha leverantör, datum, belopp och konto",
            ));
        }
    }
    u.status = if obetald { "obetald" } else { "klar" }.to_string();

    avbryt_avlasning(&mut tx, u.id).await?;
    // Varningarna gällde de avlästa uppgifterna, som en person nu har gått igenom
    sqlx::query(
        "UPDATE underlag SET status = ?, leverantor = ?, datum = ?, forfallodatum = ?, total_ore = ?, moms_ore = ?, \
         konto_id = ?, beskrivning = ?, omvand = ?, varningar = '[]' WHERE id = ?",
    )
    .bind(&u.status)
    .bind(&u.leverantor)
    .bind(&u.datum)
    .bind(&u.forfallodatum)
    .bind(u.total_ore)
    .bind(u.moms_ore)
    .bind(u.konto_id)
    .bind(&u.beskrivning)
    .bind(&u.omvand)
    .bind(u.id)
    .execute(&mut *tx)
    .await?;
    u.varningar = "[]".to_string();
    logga_uppgifter(&mut tx, ctx, &gammalt, &u).await?;
    tx.commit().await?;
    Ok(u)
}

/// Markerar ett obokfört underlag som bilaga, till exempel ett avtal. En bilaga ska inte bokföras.
pub async fn markera_bilaga(
    db: &Db,
    ctx: &ForetagCtx,
    underlag_id: i64,
    beskrivning: Option<&str>,
) -> Result<Underlag> {
    let mut tx = db.begin_handelse(ctx, "markera_bilaga").await?;
    let u = markera_bilaga_tx(&mut tx, ctx, underlag_id, beskrivning).await?;
    tx.commit().await?;
    Ok(u)
}

pub(crate) async fn markera_bilaga_tx(
    tx: &mut SkrivTx<'_>,
    ctx: &ForetagCtx,
    underlag_id: i64,
    beskrivning: Option<&str>,
) -> Result<Underlag> {
    let gammalt = hamta_obokfort(tx, ctx, underlag_id).await?;
    let mut u = gammalt.clone();
    u.status = "bilaga".to_string();
    if let Some(b) = beskrivning {
        u.beskrivning = b.trim().to_string();
    }
    avbryt_avlasning(tx, u.id).await?;
    sqlx::query("UPDATE underlag SET status = ?, beskrivning = ? WHERE id = ?")
        .bind(&u.status)
        .bind(&u.beskrivning)
        .bind(u.id)
        .execute(&mut **tx)
        .await?;
    logga_uppgifter(tx, ctx, &gammalt, &u).await?;
    Ok(u)
}

/// Skriver de ändrade fälten med gammalt och nytt värde till ändringsloggen.
async fn logga_uppgifter(
    tx: &mut SkrivTx<'_>,
    ctx: &ForetagCtx,
    fore: &Underlag,
    efter: &Underlag,
) -> Result<()> {
    let (fore, efter_json) = (serde_json::to_value(fore)?, serde_json::to_value(efter)?);
    let mut falt = serde_json::Map::new();
    for namn in [
        "status", "leverantor", "datum", "forfallodatum", "total_ore", "moms_ore", "konto_id", "beskrivning",
        "omvand",
    ] {
        if fore[namn] != efter_json[namn] {
            falt.insert(namn.to_string(), serde_json::json!([fore[namn], efter_json[namn]]));
        }
    }
    if falt.is_empty() {
        return Ok(());
    }
    Db::logga_andring(tx, ctx, "Underlag", efter.id, "andrad", &efter.filnamn, &falt.into()).await
}

/// Resultatet när ett kvitto kompletterar ett köp som redan bokförts från banken.
#[derive(Debug, Serialize)]
pub struct Komplettering {
    pub underlag_id: i64,
    pub verifikation_id: i64,
    /// Verifikationen som flyttar momsen (och kostnaden, om kvittot har ett annat konto). `None` om allt redan stämde.
    pub ny: Option<VerifikationMedRader>,
}

/// Kvittot kom efter att köpet bokförts från banken: kopplar ihop dem och bokför momsen.
pub async fn komplettera(
    db: &Db,
    ctx: &ForetagCtx,
    underlag_id: i64,
    verifikation_id: i64,
    datum: Option<NaiveDate>,
) -> Result<Komplettering> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "komplettera_kvitto").await?;
    let ut = komplettera_tx(&mut tx, &konton, ctx, underlag_id, verifikation_id, datum).await?;
    tx.commit().await?;
    Ok(ut)
}

/// Provkör `komplettera` utan att spara något. `None` om ingen ny verifikation behövs.
pub async fn provkor_komplettera(
    db: &Db,
    ctx: &ForetagCtx,
    underlag_id: i64,
    verifikation_id: i64,
    datum: Option<NaiveDate>,
) -> Result<Option<ProvkorResultat>> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "komplettera_kvitto").await?;
    let ut = komplettera_tx(&mut tx, &konton, ctx, underlag_id, verifikation_id, datum).await?;
    tx.rollback().await?;
    ut.ny
        .map(|v| {
            let datum = NaiveDate::parse_from_str(&v.verifikation.datum, "%Y-%m-%d")
                .map_err(|_| Fel::regel("Ogiltigt verifikationsdatum"))?;
            Ok(ProvkorResultat::fran(datum, v, &konton))
        })
        .transpose()
}

async fn komplettera_tx(
    tx: &mut SkrivTx<'_>,
    konton: &BTreeMap<u16, crate::foretag::Konto>,
    ctx: &ForetagCtx,
    underlag_id: i64,
    verifikation_id: i64,
    datum: Option<NaiveDate>,
) -> Result<Komplettering> {
    let u: Underlag = sqlx::query_as("SELECT * FROM underlag WHERE id = ? AND foretag_id = ?")
        .bind(underlag_id)
        .bind(ctx.id())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| Fel::saknas("Underlaget finns inte"))?;
    let ver: Verifikation = sqlx::query_as(
        "SELECT v.* FROM verifikation v JOIN rakenskapsar a ON a.id = v.ar_id WHERE v.id = ? AND a.foretag_id = ?",
    )
    .bind(verifikation_id)
    .bind(ctx.id())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| Fel::saknas("Verifikationen finns inte"))?;

    // Kvittot får redan vara kopplat till just den här verifikationen (koppla_underlag), men inte till någon annan
    let kopplingar: Vec<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT k.verifikation_id, k.underlag_id FROM koppling k LEFT JOIN underlag x ON x.id = k.underlag_id \
         WHERE k.makulerad = 0 AND (k.underlag_id = ?1 OR k.verifikation_id = ?2) \
           AND (x.id IS NULL OR x.id = ?1 OR x.status <> 'bilaga')",
    )
    .bind(u.id)
    .bind(ver.id)
    .fetch_all(&mut **tx)
    .await?;
    let paret = (ver.id, Some(u.id));
    if kopplingar.iter().any(|k| k.1 == Some(u.id) && *k != paret) {
        return Err(Fel::konflikt("Underlaget är redan bokfört"));
    }
    if kopplingar.iter().any(|k| *k != paret) {
        return Err(Fel::konflikt("Verifikationen har redan ett annat underlag"));
    }
    if u.status == "bilaga" {
        return Err(Fel::regel("Underlaget är markerat som bilaga. Spara uppgifterna först."));
    }
    if !u.omvand.is_empty() {
        return Err(Fel::regel("Ett köp med omvänd moms kan inte kompletteras här. Rätta verifikationen i stället."));
    }
    let (rattad,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM verifikation WHERE rattar_id = ?")
        .bind(ver.id)
        .fetch_one(&mut **tx)
        .await?;
    if rattad > 0 || ver.rattar_id.is_some() {
        return Err(Fel::regel("Verifikationen är rättad eller en rättelse"));
    }

    let rader: Vec<VerifikationRad> = sqlx::query_as("SELECT * FROM verifikationrad WHERE verifikation_id = ?")
        .bind(ver.id)
        .fetch_all(&mut **tx)
        .await?;
    let ar_bank = |k: i64| (1900..=1999).contains(&k);
    let bank: i64 = rader.iter().filter(|r| ar_bank(r.konto_id)).map(|r| r.ore).sum();
    let total = u.total_ore.ok_or_else(|| Fel::regel("Spara kvittots belopp först"))?;
    if total <= 0 || bank != -total {
        return Err(Fel::regel(format!(
            "Beloppen skiljer sig: kvittot är på {} kr men {} kr gick från banken",
            Ore(total).decimal_str(),
            Ore(-bank).decimal_str()
        )));
    }
    // Bara rena köp. Skulder, fordringar och redovisad moms hör till andra poster som inte får flyttas härifrån.
    let mut bokfort: BTreeMap<u16, i64> = BTreeMap::new();
    for r in rader.iter().filter(|r| !ar_bank(r.konto_id)) {
        if matches!(r.konto_id, 1510 | 2440 | 2610..=2639 | 2650 | 2893) {
            return Err(Fel::regel(format!("Verifikationen är inte ett köp (konto {})", r.konto_id)));
        }
        *bokfort.entry(r.konto_id as u16).or_insert(0) += r.ore;
    }

    let ar_moms = |k: u16| (2640..=2649).contains(&k);
    let kostnadskonto = match u.konto_id {
        Some(k) => k as u16,
        None => {
            let mut kostnader = bokfort.keys().copied().filter(|&k| !ar_moms(k));
            match (kostnader.next(), kostnader.next()) {
                (Some(k), None) => k,
                _ => return Err(Fel::regel("Köpet är delat på flera konton. Spara kvittots konto först.")),
            }
        }
    };
    let mut skillnad: BTreeMap<u16, i64> = bokfort.into_iter().map(|(k, o)| (k, -o)).collect();
    *skillnad.entry(kostnadskonto).or_insert(0) += total - u.moms_ore;
    *skillnad.entry(kontoplan::INGAENDE_MOMS).or_insert(0) += u.moms_ore;
    skillnad.retain(|_, o| *o != 0);

    if kopplingar.is_empty() {
        koppla_tx(tx, ctx, ver.id, u.id).await?;
    }
    let ny = if skillnad.is_empty() {
        None
    } else {
        let ver_datum = NaiveDate::parse_from_str(&ver.datum, "%Y-%m-%d")
            .map_err(|_| Fel::regel("Ogiltigt verifikationsdatum"))?;
        let datum = match datum {
            Some(d) if d < ver_datum => {
                return Err(Fel::regel("Kompletteringen kan inte ha tidigare datum än köpet"));
            }
            Some(d) => d,
            None => {
                let ar: crate::foretag::Rakenskapsar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?")
                    .bind(ver.ar_id)
                    .fetch_one(&mut **tx)
                    .await?;
                if ar.stangt || ar.last_till.as_deref().is_some_and(|l| ver.datum.as_str() <= l) {
                    idag()
                } else {
                    ver_datum
                }
            }
        };
        let motpart = [&u.leverantor, &ver.motpart, &u.filnamn]
            .into_iter()
            .find(|s| !s.trim().is_empty())
            .cloned()
            .unwrap_or_default();
        let ny = tjanst::bokfor_tx(
            tx,
            konton,
            ctx,
            &NyVerifikation {
                datum,
                text: format!("Kvitto till {}{}: {motpart}", ver.serie, ver.nummer),
                motpart: motpart.clone(),
                hanvisning: u.filnamn.clone(),
                kalla: "kvitto".to_string(),
                rader: skillnad.into_iter().map(|(konto, o)| NyRad { konto, ore: Ore(o) }).collect(),
                rattar_id: None,
                i_last_period: false,
            },
        )
        .await?;
        koppla_tx(tx, ctx, ny.verifikation.id, u.id).await?;
        Some(ny)
    };
    avbryt_avlasning(tx, u.id).await?;
    sqlx::query("UPDATE underlag SET status = 'bokford', konto_id = ?, datum = COALESCE(datum, ?) WHERE id = ?")
        .bind(i64::from(kostnadskonto))
        .bind(&ver.datum)
        .bind(u.id)
        .execute(&mut **tx)
        .await?;
    Ok(Komplettering { underlag_id: u.id, verifikation_id: ver.id, ny })
}

async fn koppla_tx(
    tx: &mut SkrivTx<'_>,
    ctx: &ForetagCtx,
    verifikation_id: i64,
    underlag_id: i64,
) -> Result<()> {
    sqlx::query("INSERT INTO koppling (verifikation_id, underlag_id, skapad_av_id) VALUES (?, ?, ?)")
        .bind(verifikation_id)
        .bind(underlag_id)
        .bind(ctx.actor.user_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Listar alla underlag för ett företag (nyast först).
pub async fn lista(db: &Db, foretag_id: i64) -> Result<Vec<Underlag>> {
    let rows: Vec<Underlag> =
        sqlx::query_as("SELECT * FROM underlag WHERE foretag_id = ? ORDER BY id DESC")
            .bind(foretag_id)
            .fetch_all(db.pool())
            .await?;
    Ok(rows)
}

/// Listar alla aktivt kopplade underlag för en verifikation.
pub async fn for_verifikation(
    db: &Db,
    foretag_id: i64,
    verifikation_id: i64,
) -> Result<Vec<Underlag>> {
    let rows: Vec<Underlag> = sqlx::query_as(
        "SELECT u.* FROM underlag u \
         JOIN koppling k ON k.underlag_id = u.id \
         WHERE k.verifikation_id = ? AND k.makulerad = 0 AND u.foretag_id = ? \
         ORDER BY k.id",
    )
    .bind(verifikation_id)
    .bind(foretag_id)
    .fetch_all(db.pool())
    .await?;
    Ok(rows)
}

/// Hämtar ett underlags filbytes från `FileStore` och verifierar dess SHA-256 mot databasen.
pub async fn hamta_fil(
    db: &Db,
    store: &FileStore,
    foretag_id: i64,
    underlag_id: i64,
) -> Result<(Underlag, Vec<u8>)> {
    let u: Underlag = sqlx::query_as("SELECT * FROM underlag WHERE id = ? AND foretag_id = ?")
        .bind(underlag_id)
        .bind(foretag_id)
        .fetch_optional(db.pool())
        .await?
        .ok_or_else(|| Fel::saknas("Underlaget finns inte"))?;
    let bytes = store.read_verified(&u.fil, Some(&u.sha256))?;
    Ok((u, bytes))
}
