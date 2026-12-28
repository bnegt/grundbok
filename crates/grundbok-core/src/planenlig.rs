//! Planenlig avskrivning och överavskrivning (8850 mot 2150) för handelsbolag och aktiebolag (BFNAR 2016:10).

use std::collections::BTreeMap;

use chrono::Datelike;
use serde::{Deserialize, Serialize};

use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::foretag::Rakenskapsar;
use crate::inventarier::{halvt_prisbasbelopp, Inventarie};
use crate::kontoplan;
use crate::tjanst::{self, NyRad, NyVerifikation, VerifikationMedRader, INTERN};
use crate::types::{avrunda_kvot, Fel, Ore, Result};

pub fn ackumulerat_konto(konto: u16) -> u16 {
    match konto {
        1240 => 1249,
        1250 => 1259,
        _ => 1229,
    }
}

pub fn kostnadskonto(konto: u16) -> u16 {
    match konto {
        1240 => 7834,
        1250 => 7835,
        _ => 7832,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanRad {
    pub inventarie_id: i64,
    pub namn: String,
    pub konto: u16,
    pub anskaffning_ore: Ore,
    pub fore: Ore,
    pub arets: Ore,
    pub kvarvarde: Ore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanenligBerakning {
    pub rader: Vec<PlanRad>,
    pub plan_summa: Ore,
    pub planvarde: Ore,
    pub underlag_skatt: Ore,
    pub skattevarde_huvud: Ore,
    pub overavskrivning_huvud: Ore,
    pub andring_overavskrivning: Ore,
    pub utan_anvandningstid: Vec<i64>,
}

/// Räkenskapsårets längd i månader.
pub fn manader_i_ar(ar: &Rakenskapsar) -> Result<i32> {
    let s = ar.start_date()?;
    let e = ar.slut_date()?;
    Ok((e.year() - s.year()) * 12 + (e.month() as i32 - s.month() as i32) + 1)
}

/// Beräknar planenlig avskrivning per inventarie samt skattemässig överavskrivning (huvudregeln 30 %).
pub async fn berakna(db: &Db, ar: &Rakenskapsar) -> Result<PlanenligBerakning> {
    let manader = manader_i_ar(ar)?;
    let alla: Vec<Inventarie> = sqlx::query_as(
        "SELECT * FROM inventarie WHERE foretag_id = ? AND anskaffad <= ? ORDER BY anskaffad, id",
    )
    .bind(ar.foretag_id)
    .bind(&ar.slut)
    .fetch_all(db.pool())
    .await?;

    let mut rader = Vec::new();
    let mut utan_tid = Vec::new();

    for inv in &alla {
        if !inv.avgang.is_empty() && inv.avgang_datum.as_deref().is_some_and(|d| d <= ar.slut.as_str()) {
            continue;
        }
        let hist: BTreeMap<String, i64> =
            serde_json::from_str(&inv.avskrivningar).unwrap_or_default();
        let ar_key = ar.id.to_string();
        let fore: i64 = hist
            .iter()
            .filter(|(k, _)| *k != &ar_key)
            .map(|(_, &v)| v)
            .sum();
        let kvarvarde_fore = (inv.anskaffning_ore - fore).max(0);
        let arets = if let Some(tid) = inv.anvandningstid.filter(|&t| t > 0) {
            let mut a = avrunda_kvot(
                i128::from(inv.anskaffning_ore) * i128::from(manader),
                i128::from(tid) * 12 * 100,
            ) * 100;
            a = a.min(kvarvarde_fore);
            if kvarvarde_fore - a > 0 && kvarvarde_fore - a < 100 {
                kvarvarde_fore
            } else {
                a
            }
        } else {
            utan_tid.push(inv.id);
            0
        };
        rader.push(PlanRad {
            inventarie_id: inv.id,
            namn: inv.namn.clone(),
            konto: inv.konto_id as u16,
            anskaffning_ore: Ore(inv.anskaffning_ore),
            fore: Ore(fore),
            arets: Ore(arets),
            kvarvarde: Ore(kvarvarde_fore - arets),
        });
    }

    let plan_summa: Ore = rader.iter().map(|r| r.arets).sum();
    let planvarde: Ore = rader.iter().map(|r| r.kvarvarde).sum();

    let ib = tjanst::ingaende(db, ar).await?;
    let ib_plan: i64 = ib
        .iter()
        .filter(|(&k, _)| (1200..=1299).contains(&k))
        .map(|(_, v)| v.raw())
        .sum();
    let ib_over: i64 = -ib.get(&kontoplan::OVERAVSKRIVNING).map_or(0, |o| o.raw());
    let ib_skatt = ib_plan - ib_over;

    let borta = |i: &&Inventarie| !i.avgang.is_empty() && i.avgang_datum.as_ref().is_some_and(|d| *d <= ar.slut);
    let kopt: i64 = alla
        .iter()
        .filter(|i| i.anskaffad >= ar.start && !borta(i))
        .map(|i| i.anskaffning_ore)
        .sum();
    // Ersättningen för det som sålts under året dras av (18 kap. 13 § IL)
    let salt: i64 = alla
        .iter()
        .filter(|i| i.anskaffad < ar.start && borta(i) && i.avgang_datum.as_ref().is_some_and(|d| *d >= ar.start))
        .map(|i| i.ersattning_ore)
        .sum();
    let underlag_skatt = (ib_skatt + kopt - salt).max(0);
    let grans = halvt_prisbasbelopp(ar.slut_date()?.year());
    let skattevarde_huvud = if underlag_skatt <= grans.raw() {
        0
    } else {
        let faktor = (1200 - 30 * i64::from(manader)).max(0);
        (underlag_skatt * faktor + 1199) / 1200
    };
    let over_huvud = ((planvarde.raw() - skattevarde_huvud).max(0) / 100) * 100;
    let andring_over = over_huvud - ib_over;

    Ok(PlanenligBerakning {
        rader,
        plan_summa,
        planvarde,
        underlag_skatt: Ore(underlag_skatt),
        skattevarde_huvud: Ore(skattevarde_huvud),
        overavskrivning_huvud: Ore(over_huvud),
        andring_overavskrivning: Ore(andring_over),
        utan_anvandningstid: utan_tid,
    })
}

/// Bokför planenlig avskrivning + valfri överavskrivning (8850 mot 2150) och sparar per-inventarie-historik.
pub async fn bokfor_ar(
    db: &Db,
    ctx: &ForetagCtx,
    ar: &Rakenskapsar,
    med_overavskrivning: bool,
) -> Result<VerifikationMedRader> {
    let b = berakna(db, ar).await?;
    if !b.utan_anvandningstid.is_empty() {
        return Err(Fel::regel("Ange användningstid (år) på alla inventarier före avskrivning"));
    }

    let mut per_konto: BTreeMap<u16, i64> = BTreeMap::new();
    for r in &b.rader {
        if !r.arets.is_zero() {
            *per_konto.entry(r.konto).or_insert(0) += r.arets.raw();
        }
    }

    let mut vrader = Vec::new();
    for (konto, ore) in per_konto {
        vrader.push(NyRad {
            konto: kostnadskonto(konto),
            ore: Ore(ore),
        });
        vrader.push(NyRad {
            konto: ackumulerat_konto(konto),
            ore: Ore(-ore),
        });
    }
    if med_overavskrivning && !b.andring_overavskrivning.is_zero() {
        vrader.push(NyRad {
            konto: kontoplan::OVERAVSKRIVNING_KOSTNAD,
            ore: b.andring_overavskrivning,
        });
        vrader.push(NyRad {
            konto: kontoplan::OVERAVSKRIVNING,
            ore: -b.andring_overavskrivning,
        });
    }
    if vrader.is_empty() {
        return Err(Fel::regel("Inget att skriva av för räkenskapsåret"));
    }

    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "bokfor_avskrivning_planenlig").await?;
    if crate::inventarier::avskrivning_ar_bokford(&mut tx, ar.id).await? {
        return Err(Fel::konflikt("Årets avskrivning är redan bokförd."));
    }
    let ver = tjanst::bokfor_tx(
        &mut tx,
        &konton,
        ctx,
        &NyVerifikation {
            datum: ar.slut_date()?,
            text: format!("Planenlig avskrivning {}", ar.etikett()),
            motpart: INTERN.to_string(),
            hanvisning: format!("Avskrivning {}", ar.etikett()),
            kalla: "avskrivning".to_string(),
            rader: vrader,
            rattar_id: None,
            i_last_period: true,
        },
    )
    .await?;

    // Uppdatera varje inventaries avskrivningshistorik
    let ar_key = ar.id.to_string();
    for r in &b.rader {
        if r.arets.is_zero() {
            continue;
        }
        let (raw,): (String,) =
            sqlx::query_as("SELECT avskrivningar FROM inventarie WHERE id = ?")
                .bind(r.inventarie_id)
                .fetch_one(&mut *tx)
                .await?;
        let mut hist: BTreeMap<String, i64> = serde_json::from_str(&raw).unwrap_or_default();
        hist.insert(ar_key.clone(), r.arets.raw());
        sqlx::query("UPDATE inventarie SET avskrivningar = ? WHERE id = ?")
            .bind(serde_json::to_string(&hist)?)
            .bind(r.inventarie_id)
            .execute(&mut *tx)
            .await?;
    }

    tx.commit().await?;
    Ok(ver)
}
