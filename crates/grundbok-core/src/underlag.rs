//! Hantering av kvitton, leverantörsfakturor och bilagor (`underlag`).

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::filstore::{validera_bild, FileStore};
use crate::kontoplan;
use crate::tjanst::{self, NyRad, NyVerifikation, VerifikationMedRader};
use crate::types::{Fel, Ore, Result};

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

    let mut tx = db.begin_write().await?;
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

#[allow(clippy::too_many_arguments)]
fn bygg_underlag_verifikation(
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

    let netto = total_ore - moms_ore;
    let mot = motkonto.unwrap_or(kontoplan::BANK);
    let mut rader = vec![NyRad {
        konto: kostnadskonto,
        ore: netto,
    }];
    if !moms_ore.is_zero() {
        rader.push(NyRad {
            konto: kontoplan::INGAENDE_MOMS,
            ore: moms_ore,
        });
    }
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
    let u: Underlag =
        sqlx::query_as("SELECT * FROM underlag WHERE id = ? AND foretag_id = ?")
            .bind(underlag_id)
            .bind(ctx.id())
            .fetch_optional(db.pool())
            .await?
            .ok_or_else(|| Fel::saknas("Underlaget finns inte"))?;
    let ny_ver = bygg_underlag_verifikation(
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
    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_write().await?;

    let u: Underlag =
        sqlx::query_as("SELECT * FROM underlag WHERE id = ? AND foretag_id = ?")
            .bind(underlag_id)
            .bind(ctx.id())
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| Fel::saknas("Underlaget finns inte"))?;
    let ny_ver = bygg_underlag_verifikation(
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
    // Verifiera att både verifikationen och underlaget tillhör företaget
    let ver_ok: Option<(i64,)> = sqlx::query_as(
        "SELECT v.id FROM verifikation v \
         JOIN rakenskapsar a ON a.id = v.ar_id \
         WHERE v.id = ? AND a.foretag_id = ?",
    )
    .bind(verifikation_id)
    .bind(ctx.id())
    .fetch_optional(db.pool())
    .await?;
    if ver_ok.is_none() {
        return Err(Fel::saknas("Verifikationen finns inte"));
    }

    let u: Underlag = sqlx::query_as("SELECT * FROM underlag WHERE id = ? AND foretag_id = ?")
        .bind(underlag_id)
        .bind(ctx.id())
        .fetch_optional(db.pool())
        .await?
        .ok_or_else(|| Fel::saknas("Underlaget finns inte"))?;

    let mut tx = db.begin_write().await?;
    let res = sqlx::query(
        "INSERT INTO koppling (verifikation_id, underlag_id, skapad_av_id) VALUES (?, ?, ?)",
    )
    .bind(verifikation_id)
    .bind(u.id)
    .bind(ctx.actor.user_id)
    .execute(&mut *tx)
    .await?;
    let kid = res.last_insert_rowid();

    if matches!(u.status.as_str(), "ny" | "klar") {
        sqlx::query("UPDATE underlag SET status = 'bokford' WHERE id = ?")
            .bind(u.id)
            .execute(&mut *tx)
            .await?;
    }
    Db::logga_andring(
        &mut tx,
        ctx,
        "Koppling",
        kid,
        "ny",
        &format!("Verifikation #{verifikation_id} – {}", u.filnamn),
        &serde_json::json!({ "verifikation_id": verifikation_id, "underlag_id": u.id }),
    )
    .await?;
    tx.commit().await?;
    Ok(kid)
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
