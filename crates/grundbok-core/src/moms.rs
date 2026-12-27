//! Momsredovisning: bokföring av momsperiod (låsning av `last_till`) och återkallande.

use std::collections::BTreeMap;

use chrono::{NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::foretag::{alla_konton, ar_for_tx, hamta_foretag};
use crate::kontoplan;
use crate::tjanst::{self, NyRad, NyVerifikation, ProvkorResultat, Verifikation, VerifikationMedRader, VerifikationRad};
use crate::types::{Fel, Ore, Result};

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Momsperiod {
    pub id: i64,
    pub foretag_id: i64,
    pub start: String,
    pub slut: String,
    pub rutor: String,
    pub verifikation_id: Option<i64>,
    pub aterkallad: i64,
    pub skapad: String,
    pub skapad_av_id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MomsperiodProvkor {
    pub start: NaiveDate,
    pub slut: NaiveDate,
    pub rutor: BTreeMap<String, i64>,
    pub verifikation: Option<ProvkorResultat>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MomsperiodResultat {
    pub momsperiod: Momsperiod,
    pub rutor: BTreeMap<String, i64>,
    pub verifikation: Option<VerifikationMedRader>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AterkallaMomsperiodProvkor {
    pub momsperiod_id: i64,
    pub ny_last_till: Option<String>,
    pub verifikation: Option<ProvkorResultat>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AterkallaMomsperiodResultat {
    pub momsperiod: Momsperiod,
    pub ny_last_till: Option<String>,
    pub verifikation: Option<VerifikationMedRader>,
}

fn validera_period(start: NaiveDate, slut: NaiveDate) -> Result<()> {
    if start > slut {
        return Err(Fel::regel("Startdatum måste vara före eller samma som slutdatum"));
    }
    if slut > Utc::now().date_naive() {
        return Err(Fel::regel("Momsperiodens slutdatum ligger i framtiden"));
    }
    Ok(())
}

/// Bygger verifikationen som tömmer momskonton (2610–2649) mot 2650 (och öresutjämning 3740).
async fn bygg_momsverifikation(
    db: &Db,
    foretag_id: i64,
    start: NaiveDate,
    slut: NaiveDate,
    rutor: &BTreeMap<String, i64>,
) -> Result<Option<NyVerifikation>> {
    let rows: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT r.konto_id, SUM(r.ore) as s \
         FROM verifikationrad r \
         JOIN verifikation v ON v.id = r.verifikation_id \
         JOIN rakenskapsar a ON a.id = v.ar_id \
         WHERE a.foretag_id = ? AND v.datum >= ? AND v.datum <= ? \
           AND v.kalla <> 'moms' AND r.konto_id BETWEEN 2610 AND 2649 \
         GROUP BY r.konto_id HAVING s <> 0 \
         ORDER BY r.konto_id",
    )
    .bind(foretag_id)
    .bind(start.format("%Y-%m-%d").to_string())
    .bind(slut.format("%Y-%m-%d").to_string())
    .fetch_all(db.pool())
    .await?;

    if rows.is_empty() {
        return Ok(None);
    }

    let mut rader = Vec::with_capacity(rows.len() + 2);
    let mut summa_ore = 0i64;
    for (konto_id, saldo) in rows {
        rader.push(NyRad {
            konto: konto_id as u16,
            ore: Ore(-saldo),
        });
        summa_ore += -saldo;
    }

    // Ruta 49 är hela kronor att betala (> 0) eller få tillbaka (< 0).
    // På 2650 bokförs belopp att betala i kredit (-), belopp att få tillbaka i debet (+).
    let ruta_49_kr = *rutor.get("49").unwrap_or(&0);
    let konto_2650_ore = -ruta_49_kr * 100;
    if konto_2650_ore != 0 {
        rader.push(NyRad {
            konto: kontoplan::MOMSKONTO,
            ore: Ore(konto_2650_ore),
        });
    }
    let utjamning_ore = -(summa_ore + konto_2650_ore);
    if utjamning_ore != 0 {
        rader.push(NyRad {
            konto: kontoplan::UTJAMNING,
            ore: Ore(utjamning_ore),
        });
    }

    Ok(Some(NyVerifikation {
        datum: slut,
        text: format!("Momsredovisning {} – {}", start, slut),
        motpart: "Skatteverket".to_string(),
        hanvisning: format!("Momsperiod {}–{}", start, slut),
        kalla: "moms".to_string(),
        rader,
        rattar_id: None,
        i_last_period: false,
    }))
}

/// Listar alla momsperioder för ett företag (senaste först).
pub async fn lista(db: &Db, foretag_id: i64) -> Result<Vec<Momsperiod>> {
    let rows: Vec<Momsperiod> = sqlx::query_as(
        "SELECT * FROM momsperiod WHERE foretag_id = ? ORDER BY slut DESC, id DESC",
    )
    .bind(foretag_id)
    .fetch_all(db.pool())
    .await?;
    Ok(rows)
}

/// Provkör bokföring av en momsperiod utan att spara något.
pub async fn provkor_bokfor(
    db: &Db,
    ctx: &ForetagCtx,
    start: NaiveDate,
    slut: NaiveDate,
) -> Result<MomsperiodProvkor> {
    validera_period(start, slut)?;
    let foretag = hamta_foretag(db, ctx.id()).await?;
    if !foretag.momsregistrerad {
        return Err(Fel::regel("Företaget är inte momsregistrerat"));
    }
    let start_s = start.format("%Y-%m-%d").to_string();
    let slut_s = slut.format("%Y-%m-%d").to_string();
    let over: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM momsperiod \
         WHERE foretag_id = ? AND aterkallad = 0 AND start <= ? AND slut >= ? LIMIT 1",
    )
    .bind(ctx.id())
    .bind(&slut_s)
    .bind(&start_s)
    .fetch_optional(db.pool())
    .await?;
    if over.is_some() {
        return Err(Fel::konflikt("Det finns redan en aktiv momsperiod som överlappar datumen"));
    }

    let rutor = tjanst::momsrutor(db, ctx.id(), start, slut).await?;
    let ny_ver = bygg_momsverifikation(db, ctx.id(), start, slut, &rutor).await?;
    let ver_prov = match ny_ver {
        Some(v) => Some(tjanst::provkor(db, ctx, &v).await?),
        None => None,
    };
    Ok(MomsperiodProvkor {
        start,
        slut,
        rutor,
        verifikation: ver_prov,
    })
}

/// Bokför momsredovisningen för `[start, slut]` och låser räkenskapsåret till och med `slut`.
pub async fn bokfor_period(
    db: &Db,
    ctx: &ForetagCtx,
    start: NaiveDate,
    slut: NaiveDate,
) -> Result<MomsperiodResultat> {
    validera_period(start, slut)?;
    let foretag = hamta_foretag(db, ctx.id()).await?;
    if !foretag.momsregistrerad {
        return Err(Fel::regel("Företaget är inte momsregistrerat"));
    }
    let konton = alla_konton(db, ctx.id()).await?;
    let rutor = tjanst::momsrutor(db, ctx.id(), start, slut).await?;
    let ny_ver = bygg_momsverifikation(db, ctx.id(), start, slut, &rutor).await?;
    let rutor_json = serde_json::to_string(&rutor)?;
    let start_s = start.format("%Y-%m-%d").to_string();
    let slut_s = slut.format("%Y-%m-%d").to_string();

    let mut tx = db.begin_write().await?;

    let over: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM momsperiod \
         WHERE foretag_id = ? AND aterkallad = 0 AND start <= ? AND slut >= ? LIMIT 1",
    )
    .bind(ctx.id())
    .bind(&slut_s)
    .bind(&start_s)
    .fetch_optional(&mut *tx)
    .await?;
    if over.is_some() {
        return Err(Fel::konflikt("Det finns redan en aktiv momsperiod som överlappar datumen"));
    }

    let ar = ar_for_tx(&mut tx, ctx.id(), slut).await?;
    if ar.stangt {
        return Err(Fel::regel(format!(
            "Räkenskapsåret {} är avslutat",
            ar.etikett()
        )));
    }

    let ver = match ny_ver {
        Some(ref v) => Some(tjanst::bokfor_tx(&mut tx, &konton, ctx, v).await?),
        None => None,
    };

    let res = sqlx::query(
        "INSERT INTO momsperiod (foretag_id, start, slut, rutor, verifikation_id, aterkallad, skapad_av_id) \
         VALUES (?, ?, ?, ?, ?, 0, ?)",
    )
    .bind(ctx.id())
    .bind(&start_s)
    .bind(&slut_s)
    .bind(&rutor_json)
    .bind(ver.as_ref().map(|v| v.verifikation.id))
    .bind(ctx.actor.user_id)
    .execute(&mut *tx)
    .await?;
    let mp_id = res.last_insert_rowid();

    // Lås perioden till och med `slut` om den inte redan är låst längre fram
    let ska_lasa = match ar.last_till.as_deref() {
        Some(bef) => slut_s.as_str() > bef,
        None => true,
    };
    if ska_lasa {
        sqlx::query("UPDATE rakenskapsar SET last_till = ? WHERE id = ?")
            .bind(&slut_s)
            .bind(ar.id)
            .execute(&mut *tx)
            .await?;
    }

    let mp: Momsperiod = sqlx::query_as("SELECT * FROM momsperiod WHERE id = ?")
        .bind(mp_id)
        .fetch_one(&mut *tx)
        .await?;

    Db::logga_andring(
        &mut tx,
        ctx,
        "Momsperiod",
        mp.id,
        "ny",
        &format!("Momsperiod {}–{}", mp.start, mp.slut),
        &serde_json::json!({ "last_till": slut_s }),
    )
    .await?;

    tx.commit().await?;
    Ok(MomsperiodResultat {
        momsperiod: mp,
        rutor,
        verifikation: ver,
    })
}

async fn berakna_ny_last_till(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    foretag_id: i64,
    ar_start: &str,
    ar_slut: &str,
    exkludera_id: i64,
) -> Result<Option<String>> {
    let (senaste,): (Option<String>,) = sqlx::query_as(
        "SELECT MAX(slut) FROM momsperiod \
         WHERE foretag_id = ? AND aterkallad = 0 AND id <> ? AND slut >= ? AND slut <= ?",
    )
    .bind(foretag_id)
    .bind(exkludera_id)
    .bind(ar_start)
    .bind(ar_slut)
    .fetch_one(&mut **tx)
    .await?;
    Ok(senaste)
}

async fn bygg_aterkallning_ver(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    mp: &Momsperiod,
    datum: Option<NaiveDate>,
) -> Result<Option<NyVerifikation>> {
    let Some(vid) = mp.verifikation_id else {
        return Ok(None);
    };
    let ver: Verifikation = sqlx::query_as("SELECT * FROM verifikation WHERE id = ?")
        .bind(vid)
        .fetch_one(&mut **tx)
        .await?;
    let ver_datum = NaiveDate::parse_from_str(&ver.datum, "%Y-%m-%d")
        .map_err(|_| Fel::regel("Ogiltigt verifikationsdatum"))?;
    let ratt_datum = datum.unwrap_or(ver_datum);
    if ratt_datum < ver_datum {
        return Err(Fel::regel(
            "Återkallandet kan inte ha tidigare datum än momsverifikationen",
        ));
    }
    let gamla_rader: Vec<VerifikationRad> =
        sqlx::query_as("SELECT * FROM verifikationrad WHERE verifikation_id = ? ORDER BY id")
            .bind(ver.id)
            .fetch_all(&mut **tx)
            .await?;

    Ok(Some(NyVerifikation {
        datum: ratt_datum,
        text: format!("Återkallad momsredovisning {} – {}", mp.start, mp.slut),
        motpart: "Skatteverket".to_string(),
        hanvisning: format!("Återkallar momsperiod #{}", mp.id),
        kalla: "moms".to_string(),
        rader: gamla_rader
            .iter()
            .map(|r| NyRad {
                konto: r.konto_id as u16,
                ore: Ore(-r.ore),
            })
            .collect(),
        rattar_id: Some(ver.id),
        i_last_period: false,
    }))
}

/// Provkör återkallande av en momsperiod utan att spara något.
pub async fn provkor_aterkalla(
    db: &Db,
    ctx: &ForetagCtx,
    momsperiod_id: i64,
    datum: Option<NaiveDate>,
) -> Result<AterkallaMomsperiodProvkor> {
    let mut tx = db.begin_write().await?;
    let mp: Momsperiod =
        sqlx::query_as("SELECT * FROM momsperiod WHERE id = ? AND foretag_id = ?")
            .bind(momsperiod_id)
            .bind(ctx.id())
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| Fel::saknas("Momsperioden finns inte"))?;
    if mp.aterkallad != 0 {
        return Err(Fel::konflikt("Momsperioden är redan återkallad"));
    }
    let senare: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM momsperiod \
         WHERE foretag_id = ? AND aterkallad = 0 AND slut > ? LIMIT 1",
    )
    .bind(ctx.id())
    .bind(&mp.slut)
    .fetch_optional(&mut *tx)
    .await?;
    if senare.is_some() {
        return Err(Fel::regel("Återkalla den senaste momsperioden först"));
    }
    let mp_slut = NaiveDate::parse_from_str(&mp.slut, "%Y-%m-%d")
        .map_err(|_| Fel::regel("Ogiltigt slutdatum på momsperioden"))?;
    let ar = ar_for_tx(&mut tx, ctx.id(), mp_slut).await?;
    if ar.stangt {
        return Err(Fel::regel(format!(
            "Räkenskapsåret {} är avslutat",
            ar.etikett()
        )));
    }
    let ny_last_till = berakna_ny_last_till(&mut tx, ctx.id(), &ar.start, &ar.slut, mp.id).await?;
    let ny_ver = bygg_aterkallning_ver(&mut tx, &mp, datum).await?;
    tx.rollback().await?;

    let ver_prov = match ny_ver {
        Some(v) => Some(tjanst::provkor(db, ctx, &v).await?),
        None => None,
    };
    Ok(AterkallaMomsperiodProvkor {
        momsperiod_id: mp.id,
        ny_last_till,
        verifikation: ver_prov,
    })
}

/// Återkallar en momsperiod med en vändande verifikation och backar `last_till` på räkenskapsåret.
pub async fn aterkalla_period(
    db: &Db,
    ctx: &ForetagCtx,
    momsperiod_id: i64,
    datum: Option<NaiveDate>,
) -> Result<AterkallaMomsperiodResultat> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_write().await?;

    let mp: Momsperiod =
        sqlx::query_as("SELECT * FROM momsperiod WHERE id = ? AND foretag_id = ?")
            .bind(momsperiod_id)
            .bind(ctx.id())
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| Fel::saknas("Momsperioden finns inte"))?;
    if mp.aterkallad != 0 {
        return Err(Fel::konflikt("Momsperioden är redan återkallad"));
    }
    let senare: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM momsperiod \
         WHERE foretag_id = ? AND aterkallad = 0 AND slut > ? LIMIT 1",
    )
    .bind(ctx.id())
    .bind(&mp.slut)
    .fetch_optional(&mut *tx)
    .await?;
    if senare.is_some() {
        return Err(Fel::regel("Återkalla den senaste momsperioden först"));
    }

    let mp_slut = NaiveDate::parse_from_str(&mp.slut, "%Y-%m-%d")
        .map_err(|_| Fel::regel("Ogiltigt slutdatum på momsperioden"))?;
    let ar = ar_for_tx(&mut tx, ctx.id(), mp_slut).await?;
    if ar.stangt {
        return Err(Fel::regel(format!(
            "Räkenskapsåret {} är avslutat",
            ar.etikett()
        )));
    }

    let ny_last_till = berakna_ny_last_till(&mut tx, ctx.id(), &ar.start, &ar.slut, mp.id).await?;
    let ny_ver = bygg_aterkallning_ver(&mut tx, &mp, datum).await?;

    // Uppdatera momsperiod och backa låsdatumet innan vändningsverifikationen bokförs
    sqlx::query("UPDATE momsperiod SET aterkallad = 1 WHERE id = ?")
        .bind(mp.id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE rakenskapsar SET last_till = ? WHERE id = ?")
        .bind(&ny_last_till)
        .bind(ar.id)
        .execute(&mut *tx)
        .await?;

    let ver = match ny_ver {
        Some(ref v) => Some(tjanst::bokfor_tx(&mut tx, &konton, ctx, v).await?),
        None => None,
    };

    let uppdaterad: Momsperiod = sqlx::query_as("SELECT * FROM momsperiod WHERE id = ?")
        .bind(mp.id)
        .fetch_one(&mut *tx)
        .await?;

    Db::logga_andring(
        &mut tx,
        ctx,
        "Momsperiod",
        mp.id,
        "andrad",
        &format!("Återkallad momsperiod {}–{}", mp.start, mp.slut),
        &serde_json::json!({ "ny_last_till": ny_last_till }),
    )
    .await?;

    tx.commit().await?;
    Ok(AterkallaMomsperiodResultat {
        momsperiod: uppdaterad,
        ny_last_till,
        verifikation: ver,
    })
}
