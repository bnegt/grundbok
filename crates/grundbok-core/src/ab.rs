//! Aktiebolagets regler: bolagsskatt (20,6 %), periodiseringsfond, vinstdisposition/utdelning och ägarskuld (2893).

use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::ctx::ForetagCtx;
use crate::ab_bokslut::{self, avsatt_ar, fondkonto, FONDKONTON};
use crate::db::Db;
use crate::foretag::{ar_for_tx, hamta_foretag, Rakenskapsar};
use crate::ink2;
use crate::kontoplan;
use crate::tjanst::{self, NyRad, NyVerifikation, VerifikationMedRader, INTERN};
use crate::types::{avrunda_kvot, Bolagsform, Fel, Ore, Result};

/// Svensk bolagsskattesats i promille (20,6 % = 206 promille).
pub const BOLAGSSKATT_PROMILLE: i64 = 206;

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct AgarskuldPost {
    pub id: i64,
    pub foretag_id: i64,
    pub verifikation_id: i64,
    pub person_id: Option<i64>,
    pub namn: String,
    pub slag: String,
    pub ore: i64,
}

pub(crate) async fn krav_ab(db: &Db, foretag_id: i64) -> Result<()> {
    let f = hamta_foretag(db, foretag_id).await?;
    if f.bolagsform() != Bolagsform::Ab {
        return Err(Fel::regel("Den här funktionen gäller bara aktiebolag"));
    }
    Ok(())
}

/// Beräknar bolagsskatt (20,6 %) på ett skattemässigt överskott i ören, avrundat till hela kronor.
pub fn berakna_bolagsskatt(skattemassigt_overskott: Ore) -> Ore {
    if skattemassigt_overskott.raw() <= 0 {
        return Ore::ZERO;
    }
    let skatt_kr = avrunda_kvot(
        i128::from(skattemassigt_overskott.raw()) * i128::from(BOLAGSSKATT_PROMILLE),
        100_000,
    );
    Ore(skatt_kr * 100)
}

/// Bokför bolagsskatten på balansdagen (8910 debet mot 2512 kredit). Utan `skatt` räknas den ur INK2.
pub async fn bokfor_bolagsskatt(
    db: &Db,
    ctx: &ForetagCtx,
    ar: &Rakenskapsar,
    skatt: Option<Ore>,
) -> Result<VerifikationMedRader> {
    krav_ab(db, ctx.id()).await?;
    let skatt = match skatt {
        Some(s) if s.raw() <= 0 => return Err(Fel::regel("Bolagsskatten måste vara större än noll")),
        Some(s) => s,
        None => {
            let beraknad = Ore(ink2::berakna(db, ar).await?.beraknad_bolagsskatt_kr * 100);
            if beraknad.is_zero() {
                return Err(Fel::regel("Det skattemässiga resultatet ger ingen bolagsskatt att bokföra"));
            }
            beraknad
        }
    };
    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "ab_bokfor_bolagsskatt").await?;
    if ab_bokslut::skatteverifikation(&mut tx, ar.id).await?.is_some() {
        return Err(Fel::konflikt("Årets bolagsskatt är redan bokförd. Ta bort den med ab_ta_bort_bolagsskatt för att räkna om."));
    }
    let ver = tjanst::bokfor_tx(
        &mut tx,
        &konton,
        ctx,
        &NyVerifikation {
            datum: ar.slut_date()?,
            text: format!("Beräknad bolagsskatt {}", ar.etikett()),
            motpart: INTERN.to_string(),
            hanvisning: format!("Bolagsskatt {}", ar.etikett()),
            kalla: "bokslut".to_string(),
            rader: vec![
                NyRad { konto: kontoplan::BOLAGSSKATT, ore: skatt },
                NyRad { konto: kontoplan::BERAKNAD_SKATT, ore: -skatt },
            ],
            rattar_id: None,
            i_last_period: true,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(ver)
}

/// Högsta avsättning till periodiseringsfond i procent av årets överskott (30 kap. 5 § IL).
pub const PFOND_MAX_PROCENT: i64 = 25;

/// Bokför avsättning till periodiseringsfond (8811 debet mot 2120–2129 kredit, efter årets sista siffra). Nekas om årets samlade
/// avsättning blir högre än 25 % av skattemässigt resultat före avsättning, avrundat nedåt till hela kronor.
pub async fn bokfor_periodiseringsfond(
    db: &Db,
    ctx: &ForetagCtx,
    ar: &Rakenskapsar,
    belopp: Ore,
) -> Result<VerifikationMedRader> {
    krav_ab(db, ctx.id()).await?;
    if belopp.raw() <= 0 {
        return Err(Fel::regel("Avsättningen måste vara större än noll"));
    }
    // En tidigare avsättning samma år har redan sänkt resultatet och läggs därför tillbaka.
    let redan_avsatt = tjanst::rorelser(db, ar.id, None, None, true)
        .await?
        .get(&kontoplan::PFOND_AVSATTNING)
        .copied()
        .unwrap_or(Ore::ZERO);
    let resultat = Ore(ink2::berakna(db, ar).await?.skattemassigt_resultat_kr * 100);
    let underlag = (resultat + redan_avsatt).raw().max(0);
    let hogst = Ore(underlag * PFOND_MAX_PROCENT / 100 / 100 * 100);
    if redan_avsatt + belopp > hogst {
        let redan = if redan_avsatt.is_zero() {
            String::new()
        } else {
            format!(" {} kr är redan avsatt.", redan_avsatt.kr())
        };
        return Err(Fel::regel(format!(
            "Avsättningen är för stor. Högst {PFOND_MAX_PROCENT} % av det skattemässiga resultatet får sättas av, \
             totalt {} kr för {}.{redan}",
            hogst.kr(),
            ar.etikett()
        )));
    }
    tjanst::bokfor(
        db,
        ctx,
        &NyVerifikation {
            datum: ar.slut_date()?,
            text: format!("Avsättning till periodiseringsfond {}", ar.etikett()),
            motpart: INTERN.to_string(),
            hanvisning: format!("Periodiseringsfond {}", ar.etikett()),
            kalla: "bokslut".to_string(),
            rader: vec![
                NyRad { konto: kontoplan::PFOND_AVSATTNING, ore: belopp },
                NyRad { konto: fondkonto(ab_bokslut::slutar(ar)?), ore: -belopp },
            ],
            rattar_id: None,
            i_last_period: true,
        },
    )
    .await
}

/// Det som har återförts under året, per fondkonto. En vändning räknas bort.
pub(crate) async fn aterfort(db: &Db, ar_id: i64) -> Result<BTreeMap<u16, Ore>> {
    let rader: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT r.konto_id, SUM(r.ore) FROM verifikationrad r JOIN verifikation v ON v.id = r.verifikation_id \
         WHERE v.ar_id = ? AND r.konto_id BETWEEN ? AND ? \
           AND EXISTS (SELECT 1 FROM verifikationrad x WHERE x.verifikation_id = v.id AND x.konto_id = ?) \
         GROUP BY r.konto_id",
    )
    .bind(ar_id)
    .bind(i64::from(*FONDKONTON.start()))
    .bind(i64::from(*FONDKONTON.end()))
    .bind(i64::from(kontoplan::PFOND_ATERFORING))
    .fetch_all(db.pool())
    .await?;
    Ok(rader.into_iter().map(|(k, o)| (k as u16, Ore(o))).collect())
}

/// Tidigare års periodiseringsfonder som inte har återförts, per konto, räknat för `ar` och alla senare år.
///
/// Årets egen avsättning räknas inte: den ångras med en rättelse. En återföring av den skulle höja
/// underlaget, så att mer än 25 % gick att sätta av. Senare år räknas med så att samma fond inte
/// kan återföras både ett senare år och i efterhand ett tidigare.
async fn kvar_att_aterfora(db: &Db, ar: &Rakenskapsar) -> Result<BTreeMap<u16, Ore>> {
    let aren: Vec<Rakenskapsar> =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE foretag_id = ? AND start >= ? ORDER BY start")
            .bind(ar.foretag_id)
            .bind(&ar.start)
            .fetch_all(db.pool())
            .await?;
    let mut kvar: Option<BTreeMap<u16, Ore>> = None;
    for a in &aren {
        let ib = tjanst::ingaende(db, a).await?;
        let aterfort = aterfort(db, a.id).await?;
        let i_ar = |konto: u16| {
            let fond = -ib.get(&konto).copied().unwrap_or(Ore::ZERO);
            fond - aterfort.get(&konto).copied().unwrap_or(Ore::ZERO)
        };
        kvar = Some(match kvar {
            None => ib.range(FONDKONTON).map(|(&k, _)| (k, i_ar(k))).collect(),
            Some(m) => m.into_iter().map(|(k, minst)| (k, minst.min(i_ar(k)))).collect(),
        });
    }
    let mut kvar = kvar.unwrap_or_default();
    kvar.retain(|_, o| o.raw() > 0);
    Ok(kvar)
}

/// Bokför återföring av periodiseringsfond (2110–2129 debet mot 8819 kredit). Utan `konto` tas de äldsta först.
/// Nekas om beloppet överstiger det som är kvar från tidigare års avsättningar.
pub async fn aterfor_periodiseringsfond(
    db: &Db,
    ctx: &ForetagCtx,
    ar: &Rakenskapsar,
    belopp: Ore,
    konto: Option<u16>,
) -> Result<VerifikationMedRader> {
    krav_ab(db, ctx.id()).await?;
    if belopp.raw() <= 0 {
        return Err(Fel::regel("Återföringen måste vara större än noll"));
    }
    let slutar = ab_bokslut::slutar(ar)?;
    let mut fonder: Vec<(u16, Ore)> =
        kvar_att_aterfora(db, ar).await?.into_iter().filter(|(k, _)| konto.is_none_or(|v| v == *k)).collect();
    // Ingen fond i den ingående balansen kan vara från det här året
    fonder.sort_by_key(|(k, _)| avsatt_ar(*k, slutar - 1));
    let kvar: Ore = fonder.iter().map(|(_, o)| *o).sum();
    if belopp > kvar {
        let var = konto.map_or("2110–2129".to_string(), |k| k.to_string());
        return Err(Fel::regel(format!(
            "Återföringen är för stor. Det finns {} kr kvar från tidigare års periodiseringsfonder (konto {var}).",
            kvar.kr()
        )));
    }
    let mut rader = Vec::new();
    let mut rest = belopp;
    for (konto, finns) in fonder {
        let tas = finns.min(rest);
        if !tas.is_zero() {
            rader.push(NyRad { konto, ore: tas });
            rest -= tas;
        }
    }
    rader.push(NyRad { konto: kontoplan::PFOND_ATERFORING, ore: -belopp });
    tjanst::bokfor(
        db,
        ctx,
        &NyVerifikation {
            datum: ar.slut_date()?,
            text: format!("Återföring från periodiseringsfond {}", ar.etikett()),
            motpart: INTERN.to_string(),
            hanvisning: format!("Återföring periodiseringsfond {}", ar.etikett()),
            kalla: "bokslut".to_string(),
            rader,
            rattar_id: None,
            i_last_period: true,
        },
    )
    .await
}

/// Fritt eget kapital som redan har tagits i anspråk under året, till exempel genom extra utdelning.
///
/// Räknas per verifikation: flyttar inom fritt eget kapital blir noll, och nya tillskott ökar inte
/// utrymmet, eftersom det utgår från den senaste balansräkningen (17 kap. 3 § ABL).
async fn uttaget_fritt_kapital(db: &Db, ar_id: i64) -> Result<Ore> {
    let per_verifikation: Vec<(i64,)> = sqlx::query_as(
        "SELECT SUM(r.ore) FROM verifikationrad r JOIN verifikation v ON v.id = r.verifikation_id \
         WHERE v.ar_id = ? AND r.konto_id BETWEEN 2090 AND 2099 AND v.kalla <> 'arsavslut' \
           AND v.rattar_id IS NULL AND NOT EXISTS (SELECT 1 FROM verifikation x WHERE x.rattar_id = v.id) \
         GROUP BY v.id HAVING SUM(r.ore) > 0",
    )
    .bind(ar_id)
    .fetch_all(db.pool())
    .await?;
    Ok(per_verifikation.into_iter().map(|(o,)| Ore(o)).sum())
}

/// Bokför årsstämmans vinstdisposition: för över föregående års resultat (2098) till balanserad vinst (2091) och ev. beslutad utdelning (2898).
///
/// Föregående års resultat och fritt eget kapital läses ur bokföringen. En utdelning över fritt eget
/// kapital nekas (17 kap. 3 § ABL). Skickar klienten med `vantat_resultat` måste det stämma.
pub async fn bokfor_vinstdisposition(
    db: &Db,
    ctx: &ForetagCtx,
    stamma_datum: NaiveDate,
    vantat_resultat: Option<Ore>,
    utdelning: Ore,
    ordforande: &str,
    justerare: &str,
) -> Result<VerifikationMedRader> {
    krav_ab(db, ctx.id()).await?;
    if utdelning.raw() < 0 {
        return Err(Fel::regel("Utdelningen kan inte vara negativ"));
    }
    // Året skapas först när något bokförs i det, så transaktionen rullas tillbaka här.
    let ar = {
        let mut tx = db.begin_handelse(ctx, "ab_bokfor_vinstdisposition").await?;
        let ar = ar_for_tx(&mut tx, ctx.id(), stamma_datum).await?;
        tx.rollback().await?;
        ar
    };
    let ib = tjanst::ingaende(db, &ar).await?;
    let ror = tjanst::rorelser(db, ar.id, None, None, true).await?;
    // Kredit är minus i bokföringen, så vinst och fritt kapital får omvänt tecken.
    let pa_2098 = |m: &BTreeMap<u16, Ore>| m.get(&kontoplan::FOREGAENDE_RESULTAT).copied().unwrap_or(Ore::ZERO);
    let foregaende_resultat = -(pa_2098(&ib) + pa_2098(&ror));
    if vantat_resultat.is_some_and(|v| v != foregaende_resultat) {
        return Err(Fel::konflikt(format!(
            "Föregående års resultat är {} kr enligt bokföringen (konto {})",
            foregaende_resultat.kr(),
            kontoplan::FOREGAENDE_RESULTAT
        )));
    }
    let fritt_ingaende: Ore = ib.range(2090..=2099).map(|(_, &o)| -o).sum();
    let fritt = fritt_ingaende - uttaget_fritt_kapital(db, ar.id).await?;
    if utdelning.raw() > fritt.raw().max(0) {
        return Err(Fel::regel(format!(
            "Utdelningen {} kr är större än fritt eget kapital, {} kr (17 kap. 3 § aktiebolagslagen)",
            utdelning.kr(),
            fritt.kr()
        )));
    }
    // foregaende_resultat > 0 = vinst (ligger som kredit / minus på 2098).
    // För att tömma 2098 bokförs debet foregaende_resultat på 2098, kredit utdelning på 2898, och resten på 2091.
    let till_ny_rakning = foregaende_resultat - utdelning;
    let mut rader = vec![NyRad {
        konto: kontoplan::FOREGAENDE_RESULTAT,
        ore: foregaende_resultat,
    }];
    if !utdelning.is_zero() {
        rader.push(NyRad {
            konto: kontoplan::OUTTAGEN_UTDELNING,
            ore: -utdelning,
        });
    }
    if !till_ny_rakning.is_zero() {
        rader.push(NyRad {
            konto: kontoplan::BALANSERAD_VINST,
            ore: -till_ny_rakning,
        });
    }
    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let behandlat = tjanst::foregaende_ar(db, &ar).await?;
    let mut tx = db.begin_handelse(ctx, "ab_bokfor_vinstdisposition").await?;
    let ver = tjanst::bokfor_tx(
        &mut tx,
        &konton,
        ctx,
        &NyVerifikation {
            datum: stamma_datum,
            text: "Vinstdisposition enligt årsstämma".to_string(),
            motpart: INTERN.to_string(),
            hanvisning: "Årsstämma".to_string(),
            kalla: "manuell".to_string(),
            rader,
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await?;
    // Sparas på året som stämman behandlade, till protokollet
    if let Some(a) = behandlat {
        let stamma = ab_bokslut::stamma(stamma_datum, utdelning, &ver, ordforande, justerare);
        ab_bokslut::spara_uppgift(&mut tx, a.id, "stamma", Some(stamma)).await?;
    }
    tx.commit().await?;
    Ok(ver)
}

/// Registrerar ett utlägg, ägarlån eller återbetalning på konto 2893 med per-person-spårning i `agarskuld`.
#[allow(clippy::too_many_arguments)]
pub async fn bokfor_agarskuld(
    db: &Db,
    ctx: &ForetagCtx,
    datum: NaiveDate,
    person_id: Option<i64>,
    namn: &str,
    slag: &str,
    motkonto: u16,
    belopp: Ore,
    text: &str,
) -> Result<(VerifikationMedRader, AgarskuldPost)> {
    krav_ab(db, ctx.id()).await?;
    if !matches!(slag, "utlagg" | "lan" | "aterbetalning") {
        return Err(Fel::regel("Välj slag: utlagg, lan eller aterbetalning"));
    }
    if belopp.raw() <= 0 {
        return Err(Fel::regel("Beloppet måste vara större än noll"));
    }
    // Kredit (minus) på 2893 = bolaget är skyldigt personen; debet (plus) = återbetalning.
    let ore_2893 = if slag == "aterbetalning" { belopp } else { -belopp };
    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "ab_bokfor_agarskuld").await?;

    let ver = tjanst::bokfor_tx(
        &mut tx,
        &konton,
        ctx,
        &NyVerifikation {
            datum,
            text: text.to_string(),
            motpart: namn.to_string(),
            hanvisning: format!("Ägarskuld ({slag})"),
            kalla: "manuell".to_string(),
            rader: vec![
                NyRad { konto: kontoplan::AGARSKULD, ore: ore_2893 },
                NyRad { konto: motkonto, ore: -ore_2893 },
            ],
            rattar_id: None,
            i_last_period: false,
        },
    )
    .await?;

    let res = sqlx::query(
        "INSERT INTO agarskuld (foretag_id, verifikation_id, person_id, namn, slag, ore) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(ctx.id())
    .bind(ver.verifikation.id)
    .bind(person_id)
    .bind(namn.trim())
    .bind(slag)
    .bind(ore_2893.raw())
    .execute(&mut *tx)
    .await?;
    let post: AgarskuldPost = sqlx::query_as("SELECT * FROM agarskuld WHERE id = ?")
        .bind(res.last_insert_rowid())
        .fetch_one(&mut *tx)
        .await?;

    tx.commit().await?;
    Ok((ver, post))
}

/// Summerar bolagets aktuella skuld per person på 2893 (positivt belopp = bolaget är skyldigt personen).
pub async fn agarskuld_saldon(db: &Db, foretag_id: i64) -> Result<Vec<(String, Ore)>> {
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT namn, SUM(ore) as s FROM agarskuld WHERE foretag_id = ? GROUP BY namn HAVING s <> 0 ORDER BY namn",
    )
    .bind(foretag_id)
    .fetch_all(db.pool())
    .await?;
    Ok(rows.into_iter().map(|(n, s)| (n, Ore(-s))).collect())
}

/// Avräknar betald F-skatt (2518) mot beräknad inkomstskatt (2512) på balansdagen.
/// Överskott blir skattefordran (1640), underskott blir skatteskuld (2510).
pub async fn avrakna_fskatt(
    db: &Db,
    ctx: &ForetagCtx,
    ar: &Rakenskapsar,
) -> Result<VerifikationMedRader> {
    krav_ab(db, ctx.id()).await?;
    let ub = tjanst::utgaende(db, ar).await?;
    let fskatt = *ub.get(&kontoplan::BETALD_FSKATT).unwrap_or(&Ore::ZERO); // normalt debet (+)
    let beraknad = *ub.get(&kontoplan::BERAKNAD_SKATT).unwrap_or(&Ore::ZERO); // normalt kredit (-)
    if fskatt.is_zero() && beraknad.is_zero() {
        return Err(Fel::regel("Det finns varken betald F-skatt (2518) eller beräknad skatt (2512) att avräkna"));
    }

    let netto = fskatt + beraknad; // > 0 => fordran (1640 debet), < 0 => skuld (2510 kredit)
    let mut rader = Vec::new();
    if !fskatt.is_zero() {
        rader.push(NyRad { konto: kontoplan::BETALD_FSKATT, ore: -fskatt });
    }
    if !beraknad.is_zero() {
        rader.push(NyRad { konto: kontoplan::BERAKNAD_SKATT, ore: -beraknad });
    }
    if netto.raw() > 0 {
        rader.push(NyRad { konto: kontoplan::SKATTEFORDRAN, ore: netto });
    } else if netto.raw() < 0 {
        rader.push(NyRad { konto: kontoplan::SKATTESKULD, ore: netto });
    }
    tjanst::bokfor(
        db,
        ctx,
        &NyVerifikation {
            datum: ar.slut_date()?,
            text: format!("Avräkning F-skatt mot beräknad skatt {}", ar.etikett()),
            motpart: INTERN.to_string(),
            hanvisning: format!("Skatteavräkning {}", ar.etikett()),
            kalla: "bokslut".to_string(),
            rader,
            rattar_id: None,
            i_last_period: true,
        },
    )
    .await
}
