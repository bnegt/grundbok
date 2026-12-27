//! Momsredovisning: bokföring av momsperiod (låsning av `last_till`) och återkallande.

use std::collections::BTreeMap;

use chrono::{Datelike, Duration, NaiveDate};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqliteConnection};

use crate::ctx::ForetagCtx;
use crate::db::{Db, SkrivTx};
use crate::foretag::{alla_konton, ar_for_tx, hamta_foretag, Foretag, Konto, Rakenskapsar};
use crate::kontoplan;
use crate::tjanst::{self, NyRad, NyVerifikation, ProvkorResultat, Verifikation, VerifikationMedRader, VerifikationRad};
use crate::types::{idag, Fel, Ore, Result};

/// Rutorna avrundas var för sig till hela kronor. Skiljer det mer än så här saknar något momskonto ruta.
const STORSTA_UTJAMNING_ORE: i64 = 1_000;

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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MomsperiodVal {
    pub start: NaiveDate,
    pub slut: NaiveDate,
    pub passerad: bool,
    pub redovisad_id: Option<i64>,
}

fn sista_dagen_i_manad(ar: i32, manad: u32) -> NaiveDate {
    let (nasta_ar, nasta_manad) = if manad == 12 {
        (ar + 1, 1)
    } else {
        (ar, manad + 1)
    };
    NaiveDate::from_ymd_opt(nasta_ar, nasta_manad, 1)
        .expect("giltig månad")
        - Duration::days(1)
}

fn validera_period(start: NaiveDate, slut: NaiveDate) -> Result<()> {
    if start > slut {
        return Err(Fel::regel("Startdatum måste vara före eller samma som slutdatum"));
    }
    if slut >= idag() {
        return Err(Fel::regel(format!(
            "Momsperioden är inte slut ännu (slutar {slut})"
        )));
    }
    Ok(())
}

fn ar_giltig_period(momsperiod: &str, ar: &Rakenskapsar, start: NaiveDate, slut: NaiveDate) -> Result<bool> {
    let typ = if momsperiod.is_empty() { "ar" } else { momsperiod };
    match typ {
        "ar" => Ok(start == ar.start_date()? && slut == ar.slut_date()?),
        "kvartal" => Ok(
            start.day() == 1
                && matches!(start.month(), 1 | 4 | 7 | 10)
                && slut == sista_dagen_i_manad(start.year(), start.month() + 2),
        ),
        "manad" => Ok(start.day() == 1 && slut == sista_dagen_i_manad(start.year(), start.month())),
        other => Err(Fel::regel(format!("Okänd momsperiodstyp: {other}"))),
    }
}

/// Listar giltiga momsperioder för ett räkenskapsår utifrån företagets inställning (`manad`, `kvartal`, `ar`).
pub async fn perioder_for_ar(
    db: &Db,
    foretag_id: i64,
    ar: &Rakenskapsar,
) -> Result<Vec<MomsperiodVal>> {
    let foretag = hamta_foretag(db, foretag_id).await?;
    let ar_start = ar.start_date()?;
    let ar_slut = ar.slut_date()?;
    let typ = if foretag.momsperiod.is_empty() {
        "ar"
    } else {
        foretag.momsperiod.as_str()
    };

    let mut intervall: Vec<(NaiveDate, NaiveDate)> = Vec::new();
    match typ {
        "ar" => intervall.push((ar_start, ar_slut)),
        "kvartal" => {
            let mut cur_ar = ar_start.year();
            let mut cur_q = ((ar_start.month() - 1) / 3) * 3 + 1;
            loop {
                let s = NaiveDate::from_ymd_opt(cur_ar, cur_q, 1).expect("giltigt kvartal");
                if s > ar_slut {
                    break;
                }
                let e = sista_dagen_i_manad(cur_ar, cur_q + 2);
                intervall.push((s, e));
                if cur_q == 10 {
                    cur_ar += 1;
                    cur_q = 1;
                } else {
                    cur_q += 3;
                }
            }
        }
        "manad" => {
            let mut cur_ar = ar_start.year();
            let mut cur_m = ar_start.month();
            loop {
                let s = NaiveDate::from_ymd_opt(cur_ar, cur_m, 1).expect("giltig månad");
                if s > ar_slut {
                    break;
                }
                let e = sista_dagen_i_manad(cur_ar, cur_m);
                intervall.push((s, e));
                if cur_m == 12 {
                    cur_ar += 1;
                    cur_m = 1;
                } else {
                    cur_m += 1;
                }
            }
        }
        other => return Err(Fel::regel(format!("Okänd momsperiodstyp: {other}"))),
    }

    let aktiva: Vec<Momsperiod> = sqlx::query_as(
        "SELECT * FROM momsperiod WHERE foretag_id = ? AND aterkallad = 0",
    )
    .bind(foretag_id)
    .fetch_all(db.pool())
    .await?;

    let nu = idag();
    let ut = intervall
        .into_iter()
        .map(|(s, e)| {
            let s_str = s.format("%Y-%m-%d").to_string();
            let e_str = e.format("%Y-%m-%d").to_string();
            let redovisad_id = aktiva
                .iter()
                .find(|m| m.start == s_str && m.slut == e_str)
                .map(|m| m.id);
            MomsperiodVal {
                start: s,
                slut: e,
                passerad: e < nu,
                redovisad_id,
            }
        })
        .collect();
    Ok(ut)
}

/// Bygger verifikationen som tömmer momskonton (2610–2649) mot 2650 (och öresutjämning 3740).
async fn bygg_momsverifikation(
    anslutning: &mut SqliteConnection,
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
    .fetch_all(&mut *anslutning)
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
    if utjamning_ore.abs() > STORSTA_UTJAMNING_ORE {
        return Err(Fel::regel(format!(
            "Momskontona stämmer inte med momsdeklarationens rutor (skiljer {} kr). \
             Kontrollera att alla momskonton 2610–2649 har rätt momskod.",
            Ore(utjamning_ore).abs().kr()
        )));
    }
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

/// Provkör bokföring av en momsperiod: samma väg som `bokfor_period()`, men allt rullas tillbaka.
pub async fn provkor_bokfor(
    db: &Db,
    ctx: &ForetagCtx,
    start: NaiveDate,
    slut: NaiveDate,
) -> Result<MomsperiodProvkor> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "bokfor_momsperiod").await?;
    let r = bokfor_period_tx(&mut tx, &konton, ctx, start, slut).await?;
    tx.rollback().await?;
    Ok(MomsperiodProvkor {
        start,
        slut,
        rutor: r.rutor,
        verifikation: r.verifikation.map(|v| ProvkorResultat::fran(slut, v, &konton)),
    })
}

/// Bokför momsredovisningen för `[start, slut]` och låser räkenskapsåret till och med `slut`.
pub async fn bokfor_period(
    db: &Db,
    ctx: &ForetagCtx,
    start: NaiveDate,
    slut: NaiveDate,
) -> Result<MomsperiodResultat> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "bokfor_momsperiod").await?;
    let r = bokfor_period_tx(&mut tx, &konton, ctx, start, slut).await?;
    tx.commit().await?;
    Ok(r)
}

/// Allt läses under skrivlåset, så att inget hinner bokföras i perioden mellan uträkning och låsning.
async fn bokfor_period_tx(
    tx: &mut SkrivTx<'_>,
    konton: &BTreeMap<u16, Konto>,
    ctx: &ForetagCtx,
    start: NaiveDate,
    slut: NaiveDate,
) -> Result<MomsperiodResultat> {
    validera_period(start, slut)?;
    let foretag: Foretag = sqlx::query_as("SELECT * FROM foretag WHERE id = ?")
        .bind(ctx.id())
        .fetch_one(&mut **tx)
        .await?;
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
    .fetch_optional(&mut **tx)
    .await?;
    if over.is_some() {
        return Err(Fel::konflikt("Det finns redan en aktiv momsperiod som överlappar datumen"));
    }

    let ar = ar_for_tx(tx, ctx.id(), slut).await?;
    if ar.stangt {
        return Err(Fel::regel(format!(
            "Räkenskapsåret {} är avslutat",
            ar.etikett()
        )));
    }
    if !ar_giltig_period(&foretag.momsperiod, &ar, start, slut)? {
        return Err(Fel::regel(format!(
            "Datumen {start_s}–{slut_s} är inte en giltig momsperiod för företagets inställning ({}).",
            if foretag.momsperiod.is_empty() { "ar" } else { &foretag.momsperiod }
        )));
    }
    // Tidigare momsperioder inom räkenskapsåret måste vara redovisade först
    let ar_start = ar.start_date()?;
    if start > ar_start {
        let fore_slut = (start - Duration::days(1)).format("%Y-%m-%d").to_string();
        let fore_finns: Option<(i64,)> = sqlx::query_as(
            "SELECT id FROM momsperiod \
             WHERE foretag_id = ? AND aterkallad = 0 AND slut = ? LIMIT 1",
        )
        .bind(ctx.id())
        .bind(&fore_slut)
        .fetch_optional(&mut **tx)
        .await?;
        if fore_finns.is_none() {
            return Err(Fel::regel(format!(
                "Tidigare momsperiod (t.o.m. {fore_slut}) måste redovisas och låsas först."
            )));
        }
    }

    let rutor = tjanst::momsrutor_fran(tx, konton, ctx.id(), start, slut).await?;
    let rutor_json = serde_json::to_string(&rutor)?;
    let ver = match bygg_momsverifikation(tx, ctx.id(), start, slut, &rutor).await? {
        Some(v) => Some(tjanst::bokfor_tx(tx, konton, ctx, &v).await?),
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
    .execute(&mut **tx)
    .await?;
    let mp_id = res.last_insert_rowid();

    // Lås alla räkenskapsår som perioden berör, om de inte redan är låsta längre fram
    sqlx::query(
        "UPDATE rakenskapsar SET last_till = MIN(slut, ?1) \
         WHERE foretag_id = ?2 AND stangt = 0 AND start <= ?1 AND slut >= ?3 \
           AND (last_till IS NULL OR last_till < MIN(slut, ?1))",
    )
    .bind(&slut_s)
    .bind(ctx.id())
    .bind(&start_s)
    .execute(&mut **tx)
    .await?;

    let mp: Momsperiod = sqlx::query_as("SELECT * FROM momsperiod WHERE id = ?")
        .bind(mp_id)
        .fetch_one(&mut **tx)
        .await?;

    Db::logga_andring(
        tx,
        ctx,
        "Momsperiod",
        mp.id,
        "ny",
        &format!("Momsperiod {}–{}", mp.start, mp.slut),
        &serde_json::json!({ "last_till": slut_s }),
    )
    .await?;

    Ok(MomsperiodResultat {
        momsperiod: mp,
        rutor,
        verifikation: ver,
    })
}

async fn bygg_aterkallning_ver(
    tx: &mut SkrivTx<'_>,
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

/// Provkör återkallande av en momsperiod: samma väg som `aterkalla_period()`, men allt rullas tillbaka.
pub async fn provkor_aterkalla(
    db: &Db,
    ctx: &ForetagCtx,
    momsperiod_id: i64,
    datum: Option<NaiveDate>,
) -> Result<AterkallaMomsperiodProvkor> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "aterkalla_momsperiod").await?;
    let r = aterkalla_period_tx(&mut tx, &konton, ctx, momsperiod_id, datum).await?;
    tx.rollback().await?;
    let verifikation = match r.verifikation {
        Some(v) => {
            let ver_datum = NaiveDate::parse_from_str(&v.verifikation.datum, "%Y-%m-%d")
                .map_err(|_| Fel::regel("Ogiltigt verifikationsdatum"))?;
            Some(ProvkorResultat::fran(ver_datum, v, &konton))
        }
        None => None,
    };
    Ok(AterkallaMomsperiodProvkor {
        momsperiod_id,
        ny_last_till: r.ny_last_till,
        verifikation,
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
    let mut tx = db.begin_handelse(ctx, "aterkalla_momsperiod").await?;
    let r = aterkalla_period_tx(&mut tx, &konton, ctx, momsperiod_id, datum).await?;
    tx.commit().await?;
    Ok(r)
}

async fn aterkalla_period_tx(
    tx: &mut SkrivTx<'_>,
    konton: &BTreeMap<u16, Konto>,
    ctx: &ForetagCtx,
    momsperiod_id: i64,
    datum: Option<NaiveDate>,
) -> Result<AterkallaMomsperiodResultat> {
    let mp: Momsperiod =
        sqlx::query_as("SELECT * FROM momsperiod WHERE id = ? AND foretag_id = ?")
            .bind(momsperiod_id)
            .bind(ctx.id())
            .fetch_optional(&mut **tx)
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
    .fetch_optional(&mut **tx)
    .await?;
    if senare.is_some() {
        return Err(Fel::regel("Återkalla den senaste momsperioden först"));
    }

    let mp_slut = NaiveDate::parse_from_str(&mp.slut, "%Y-%m-%d")
        .map_err(|_| Fel::regel("Ogiltigt slutdatum på momsperioden"))?;
    let ar = ar_for_tx(tx, ctx.id(), mp_slut).await?;
    if ar.stangt {
        return Err(Fel::regel(format!(
            "Räkenskapsåret {} är avslutat",
            ar.etikett()
        )));
    }

    let ny_ver = bygg_aterkallning_ver(tx, &mp, datum).await?;

    // Återkalla perioden och backa låsdatumen innan vändningen bokförs. Kvar blir låset från övriga perioder.
    sqlx::query("UPDATE momsperiod SET aterkallad = 1 WHERE id = ?")
        .bind(mp.id)
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "UPDATE rakenskapsar SET last_till = ( \
             SELECT MAX(MIN(m.slut, rakenskapsar.slut)) FROM momsperiod m \
             WHERE m.foretag_id = rakenskapsar.foretag_id AND m.aterkallad = 0 \
               AND m.start <= rakenskapsar.slut AND m.slut >= rakenskapsar.start) \
         WHERE foretag_id = ? AND stangt = 0 AND start <= ? AND slut >= ?",
    )
    .bind(ctx.id())
    .bind(&mp.slut)
    .bind(&mp.start)
    .execute(&mut **tx)
    .await?;
    let (ny_last_till,): (Option<String>,) =
        sqlx::query_as("SELECT last_till FROM rakenskapsar WHERE id = ?")
            .bind(ar.id)
            .fetch_one(&mut **tx)
            .await?;

    let ver = match ny_ver {
        Some(ref v) => Some(tjanst::bokfor_tx(tx, konton, ctx, v).await?),
        None => None,
    };

    let uppdaterad: Momsperiod = sqlx::query_as("SELECT * FROM momsperiod WHERE id = ?")
        .bind(mp.id)
        .fetch_one(&mut **tx)
        .await?;

    Db::logga_andring(
        tx,
        ctx,
        "Momsperiod",
        mp.id,
        "andrad",
        &format!("Återkallad momsperiod {}–{}", mp.start, mp.slut),
        &serde_json::json!({ "ny_last_till": ny_last_till }),
    )
    .await?;

    Ok(AterkallaMomsperiodResultat {
        momsperiod: uppdaterad,
        ny_last_till,
        verifikation: ver,
    })
}
