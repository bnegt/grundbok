//! Finansiella rapporter: resultaträkning, balansräkning, huvudbok, momsrapport och översikt.

use std::collections::BTreeMap;

use chrono::{Datelike, Duration, Months, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::db::Db;
use crate::foretag::{alla_konton, Rakenskapsar};
use crate::tjanst;
use crate::types::{Fel, Ore, Result};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RapportRad {
    pub konto: u16,
    pub namn: String,
    pub ore: Ore,
    /// Beloppet förra räkenskapsåret. Finns bara i en rapport med jämförelse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foregaende: Option<Ore>,
}

/// Dagarna som en rapport gäller, inom ett räkenskapsår.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Period {
    pub fran: NaiveDate,
    pub tom: NaiveDate,
}

impl Period {
    /// Utan datum gäller hela året.
    pub fn inom(ar: &Rakenskapsar, fran: Option<NaiveDate>, tom: Option<NaiveDate>) -> Result<Self> {
        let (start, slut) = (ar.start_date()?, ar.slut_date()?);
        let p = Self { fran: fran.unwrap_or(start), tom: tom.unwrap_or(slut) };
        if p.fran > p.tom {
            return Err(Fel::regel(format!("Periodens första dag, {}, är efter den sista, {}", p.fran, p.tom)));
        }
        if p.fran < start || p.tom > slut {
            return Err(Fel::regel(format!("Perioden {} – {} ligger inte inom räkenskapsåret {start} – {slut}", p.fran, p.tom)));
        }
        Ok(p)
    }

    /// Perioden att jämföra med i förra räkenskapsåret. Hela året jämförs med hela året, och en del av året
    /// med samma dagar året innan. Finns inte alla de dagarna i förra året går det inte att jämföra.
    fn foregaende(self, ar: &Rakenskapsar, fore: &Rakenskapsar) -> Result<Option<Self>> {
        if self == Self::inom(ar, None, None)? {
            return Self::inom(fore, None, None).map(Some);
        }
        let ett_ar_tidigare = |d: NaiveDate| d.checked_sub_months(Months::new(12));
        // Dagen efter flyttas, så att en period som slutar sista februari gör det även ett skottår
        let tom = (self.tom + Duration::days(1)).checked_sub_months(Months::new(12)).map(|d| d - Duration::days(1));
        Ok(ett_ar_tidigare(self.fran).zip(tom).and_then(|(fran, tom)| Self::inom(fore, Some(fran), Some(tom)).ok()))
    }
}

/// Året som en rapport jämförs med. Gäller rapporten en del av året är `start` och `slut` samma dagar året innan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Jamforelsear {
    pub id: i64,
    pub ar: String,
    pub start: String,
    pub slut: String,
    /// Åren är inte lika långa, så beloppen går inte att jämföra rakt av
    pub annan_langd: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResultatJamforelse {
    #[serde(flatten)]
    pub ar: Jamforelsear,
    pub summa_intakter: Ore,
    pub summa_kostnader: Ore,
    pub resultat: Ore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BalansJamforelse {
    #[serde(flatten)]
    pub ar: Jamforelsear,
    pub summa_tillgangar: Ore,
    pub summa_ek_skulder: Ore,
    pub beraknat_resultat: Ore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResultatRapport {
    pub ar: String,
    pub intakter: Vec<RapportRad>,
    pub kostnader: Vec<RapportRad>,
    pub summa_intakter: Ore,
    pub summa_kostnader: Ore,
    /// Vinst är positivt i rapporten (intäkter minus kostnader).
    pub resultat: Ore,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foregaende: Option<ResultatJamforelse>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BalansRapport {
    pub ar: String,
    pub tillgangar: Vec<RapportRad>,
    pub eget_kapital_och_skulder: Vec<RapportRad>,
    pub summa_tillgangar: Ore,
    pub summa_ek_skulder: Ore,
    pub beraknat_resultat: Ore,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foregaende: Option<BalansJamforelse>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HuvudbokPost {
    pub verifikation_id: i64,
    pub nr: String,
    pub datum: String,
    pub text: String,
    pub motpart: String,
    pub ore: Ore,
    pub saldo: Ore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HuvudbokKonto {
    pub konto: u16,
    pub namn: String,
    pub ingaende: Ore,
    pub utgaende: Ore,
    pub poster: Vec<HuvudbokPost>,
}

/// En bokföringsrad i grundboken.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrundbokRad {
    pub konto: u16,
    pub namn: String,
    pub ore: Ore,
}

/// En verifikation i registreringsordning (5 kap. 1 § BFL).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrundbokPost {
    pub verifikation_id: i64,
    pub nr: String,
    pub datum: String,
    pub skapad: String,
    pub text: String,
    pub motpart: String,
    pub hanvisning: String,
    pub kalla: String,
    pub rattar_id: Option<i64>,
    pub omslutning: Ore,
    pub rader: Vec<GrundbokRad>,
}

/// Grundbok i registreringsordning för ett räkenskapsår (5 kap. 1 § BFL).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrundbokRapport {
    pub ar: String,
    pub start: String,
    pub slut: String,
    pub antal: usize,
    pub summa_debet: Ore,
    pub summa_kredit: Ore,
    pub poster: Vec<GrundbokPost>,
}

/// Resultaträkning för ett räkenskapsår (exkl. årsavslutningsverifikation).
pub async fn resultatrapport(db: &Db, ar: &Rakenskapsar) -> Result<ResultatRapport> {
    resultat_i(db, ar, Period::inom(ar, None, None)?).await
}

async fn resultat_i(db: &Db, ar: &Rakenskapsar, period: Period) -> Result<ResultatRapport> {
    let konton = alla_konton(db, ar.foretag_id).await?;
    let ror = tjanst::rorelser(db, ar.id, Some(period.fran), Some(period.tom), true).await?;

    let mut intakter = Vec::new();
    let mut kostnader = Vec::new();
    for (k, ore) in ror {
        if k < 3000 {
            continue;
        }
        let namn = konton.get(&k).map(|c| c.namn.clone()).unwrap_or_default();
        if k < 4000 || (8300..=8399).contains(&k) {
            // Intäkter är kredit (negativa) i bokföringen → visa som positiva i rapporten
            intakter.push(RapportRad { konto: k, namn, ore: -ore, foregaende: None });
        } else {
            kostnader.push(RapportRad { konto: k, namn, ore, foregaende: None });
        }
    }
    let summa_intakter: Ore = intakter.iter().map(|r| r.ore).sum();
    let summa_kostnader: Ore = kostnader.iter().map(|r| r.ore).sum();
    Ok(ResultatRapport {
        ar: ar.etikett(),
        intakter,
        kostnader,
        summa_intakter,
        summa_kostnader,
        resultat: summa_intakter - summa_kostnader,
        foregaende: None,
    })
}

/// Balansräkning per slutet av räkenskapsåret.
pub async fn balansrapport(db: &Db, ar: &Rakenskapsar) -> Result<BalansRapport> {
    balans_per(db, ar, ar.slut_date()?).await
}

/// Balansräkning per en dag i räkenskapsåret, med resultatet från årets början till den dagen.
async fn balans_per(db: &Db, ar: &Rakenskapsar, tom: NaiveDate) -> Result<BalansRapport> {
    let konton = alla_konton(db, ar.foretag_id).await?;
    let mut ub = tjanst::ingaende(db, ar).await?;
    for (k, ore) in tjanst::rorelser(db, ar.id, None, Some(tom), false).await?.range(..3000) {
        *ub.entry(*k).or_insert(Ore::ZERO) += *ore;
    }
    ub.retain(|_, ore| !ore.is_zero());
    let res: Ore = tjanst::rorelser(db, ar.id, None, Some(tom), true).await?.range(3000..).map(|(_, ore)| *ore).sum();

    let mut tillgangar = Vec::new();
    let mut ek_skulder = Vec::new();
    for (k, ore) in ub {
        let namn = konton.get(&k).map(|c| c.namn.clone()).unwrap_or_default();
        if k < 2000 {
            tillgangar.push(RapportRad { konto: k, namn, ore, foregaende: None });
        } else {
            ek_skulder.push(RapportRad { konto: k, namn, ore: -ore, foregaende: None });
        }
    }
    let summa_tillgangar: Ore = tillgangar.iter().map(|r| r.ore).sum();
    let summa_ek_skulder: Ore = ek_skulder.iter().map(|r| r.ore).sum();
    Ok(BalansRapport {
        ar: ar.etikett(),
        tillgangar,
        eget_kapital_och_skulder: ek_skulder,
        summa_tillgangar,
        summa_ek_skulder,
        beraknat_resultat: -res,
        foregaende: None,
    })
}

/// Längden i hela månader och dagar, så att ett skottår är lika långt som ett vanligt år.
fn langd(ar: &Rakenskapsar) -> Result<(i32, i64)> {
    let (start, efter) = (ar.start_date()?, ar.slut_date()? + chrono::Duration::days(1));
    let manader = (efter.year() - start.year()) * 12 + efter.month() as i32 - start.month() as i32;
    Ok((manader, i64::from(efter.day()) - i64::from(start.day())))
}

fn jamforelsear(ar: &Rakenskapsar, period: Period, fore: &Rakenskapsar, dagar: Period) -> Result<Jamforelsear> {
    let hela_aret = period == Period::inom(ar, None, None)?;
    Ok(Jamforelsear {
        id: fore.id,
        ar: fore.etikett(),
        start: dagar.fran.to_string(),
        slut: dagar.tom.to_string(),
        annan_langd: hela_aret && langd(ar)? != langd(fore)?,
    })
}

/// Lägger förra årets belopp på raderna. Konton som bara finns förra året får en egen rad med noll i år.
fn jamfor(rader: &mut Vec<RapportRad>, fore: Vec<RapportRad>) {
    let mut fore: BTreeMap<u16, RapportRad> = fore.into_iter().map(|r| (r.konto, r)).collect();
    for r in rader.iter_mut() {
        r.foregaende = Some(fore.remove(&r.konto).map_or(Ore::ZERO, |f| f.ore));
    }
    rader.extend(fore.into_values().map(|f| RapportRad { ore: Ore::ZERO, foregaende: Some(f.ore), ..f }));
    rader.sort_by_key(|r| r.konto);
}

/// Förra året och dagarna att jämföra med, om de finns.
async fn att_jamfora_med(db: &Db, ar: &Rakenskapsar, period: Period) -> Result<Option<(Rakenskapsar, Period)>> {
    let Some(fore) = tjanst::foregaende_ar(db, ar).await? else { return Ok(None) };
    Ok(period.foregaende(ar, &fore)?.map(|dagar| (fore, dagar)))
}

/// Resultaträkning för perioden. Med `jamfor` står förra året bredvid, om det finns.
pub async fn resultatrapport_period(db: &Db, ar: &Rakenskapsar, period: Period, jamfor_ar: bool) -> Result<ResultatRapport> {
    let mut r = resultat_i(db, ar, period).await?;
    if !jamfor_ar {
        return Ok(r);
    }
    if let Some((fore, dagar)) = att_jamfora_med(db, ar, period).await? {
        let f = resultat_i(db, &fore, dagar).await?;
        jamfor(&mut r.intakter, f.intakter);
        jamfor(&mut r.kostnader, f.kostnader);
        r.foregaende = Some(ResultatJamforelse {
            ar: jamforelsear(ar, period, &fore, dagar)?,
            summa_intakter: f.summa_intakter,
            summa_kostnader: f.summa_kostnader,
            resultat: f.resultat,
        });
    }
    Ok(r)
}

/// Balansräkning per periodens sista dag. Med `jamfor` står förra året bredvid, om det finns.
pub async fn balansrapport_period(db: &Db, ar: &Rakenskapsar, period: Period, jamfor_ar: bool) -> Result<BalansRapport> {
    let mut b = balans_per(db, ar, period.tom).await?;
    if !jamfor_ar {
        return Ok(b);
    }
    if let Some((fore, dagar)) = att_jamfora_med(db, ar, period).await? {
        let f = balans_per(db, &fore, dagar.tom).await?;
        jamfor(&mut b.tillgangar, f.tillgangar);
        jamfor(&mut b.eget_kapital_och_skulder, f.eget_kapital_och_skulder);
        b.foregaende = Some(BalansJamforelse {
            ar: jamforelsear(ar, period, &fore, dagar)?,
            summa_tillgangar: f.summa_tillgangar,
            summa_ek_skulder: f.summa_ek_skulder,
            beraknat_resultat: f.beraknat_resultat,
        });
    }
    Ok(b)
}

/// Huvudbok för en period (valfritt filtrerat på ett specifikt konto). Det ingående saldot är det som gällde
/// när periodens första dag började.
pub async fn huvudbok(
    db: &Db,
    ar: &Rakenskapsar,
    konto_filter: Option<u16>,
    period: Period,
) -> Result<Vec<HuvudbokKonto>> {
    let konton = alla_konton(db, ar.foretag_id).await?;
    let mut ib = tjanst::ingaende(db, ar).await?;
    if period.fran > ar.start_date()? {
        for (k, ore) in tjanst::rorelser(db, ar.id, None, Some(period.fran - Duration::days(1)), false).await? {
            *ib.entry(k).or_insert(Ore::ZERO) += ore;
        }
        ib.retain(|_, ore| !ore.is_zero());
    }
    let (fran, tom) = (period.fran.to_string(), period.tom.to_string());

    type HuvudbokSqlRow = (i64, String, i64, String, String, String, i64, i64);
    type HuvudbokEntry = (i64, String, String, String, String, Ore);
    let rows: Vec<HuvudbokSqlRow> = if let Some(k) = konto_filter {
        sqlx::query_as(
            "SELECT v.id, v.serie, v.nummer, v.datum, v.text, v.motpart, r.konto_id, r.ore \
             FROM verifikationrad r \
             JOIN verifikation v ON v.id = r.verifikation_id \
             WHERE v.ar_id = ? AND v.datum BETWEEN ? AND ? AND r.konto_id = ? \
             ORDER BY v.datum, v.nummer, r.id",
        )
        .bind(ar.id)
        .bind(&fran)
        .bind(&tom)
        .bind(i64::from(k))
        .fetch_all(db.pool())
        .await?
    } else {
        sqlx::query_as(
            "SELECT v.id, v.serie, v.nummer, v.datum, v.text, v.motpart, r.konto_id, r.ore \
             FROM verifikationrad r \
             JOIN verifikation v ON v.id = r.verifikation_id \
             WHERE v.ar_id = ? AND v.datum BETWEEN ? AND ? \
             ORDER BY r.konto_id, v.datum, v.nummer, r.id",
        )
        .bind(ar.id)
        .bind(&fran)
        .bind(&tom)
        .fetch_all(db.pool())
        .await?
    };

    let mut per_konto: BTreeMap<u16, Vec<HuvudbokEntry>> = BTreeMap::new();
    let etikett = ar.etikett();
    for (vid, serie, nummer, datum, text, motpart, konto_id, ore) in rows {
        per_konto.entry(konto_id as u16).or_default().push((
            vid,
            format!("{etikett}-{serie}{nummer}"),
            datum,
            text,
            motpart,
            Ore(ore),
        ));
    }

    // Ta med konton som har ingående balans även utan rörelser
    for &k in ib.keys() {
        if konto_filter.is_none_or(|f| f == k) {
            per_konto.entry(k).or_default();
        }
    }

    let mut ut = Vec::new();
    for (k, rader) in per_konto {
        let ingaende = *ib.get(&k).unwrap_or(&Ore::ZERO);
        let mut saldo = ingaende;
        let mut poster = Vec::with_capacity(rader.len());
        for (vid, nr, datum, text, motpart, ore) in rader {
            saldo += ore;
            poster.push(HuvudbokPost {
                verifikation_id: vid,
                nr,
                datum,
                text,
                motpart,
                ore,
                saldo,
            });
        }
        ut.push(HuvudbokKonto {
            konto: k,
            namn: konton.get(&k).map(|c| c.namn.clone()).unwrap_or_default(),
            ingaende,
            utgaende: saldo,
            poster,
        });
    }
    Ok(ut)
}

/// Grundbok i registreringsordning (5 kap. 1 § BFL) med alla verifikationer, sammanställningsdatum, rader och summor.
pub async fn grundbok(db: &Db, ar: &Rakenskapsar) -> Result<GrundbokRapport> {
    let konton = alla_konton(db, ar.foretag_id).await?;
    let etikett = ar.etikett();

    #[allow(clippy::type_complexity)]
    let verar: Vec<(i64, String, i64, String, String, String, String, String, String, Option<i64>)> = sqlx::query_as(
        "SELECT id, serie, nummer, datum, skapad, text, motpart, hanvisning, kalla, rattar_id \
         FROM verifikation WHERE ar_id = ? ORDER BY serie, nummer, id",
    )
    .bind(ar.id)
    .fetch_all(db.pool())
    .await?;

    let alla_rader: Vec<(i64, i64, i64)> = sqlx::query_as(
        "SELECT r.verifikation_id, r.konto_id, r.ore FROM verifikationrad r \
         JOIN verifikation v ON v.id = r.verifikation_id \
         WHERE v.ar_id = ? ORDER BY r.verifikation_id, r.id",
    )
    .bind(ar.id)
    .fetch_all(db.pool())
    .await?;

    let mut rader_per_ver: BTreeMap<i64, Vec<GrundbokRad>> = BTreeMap::new();
    for (vid, konto_id, ore) in alla_rader {
        let konto = konto_id as u16;
        let namn = konton.get(&konto).map(|c| c.namn.clone()).unwrap_or_default();
        rader_per_ver.entry(vid).or_default().push(GrundbokRad { konto, namn, ore: Ore(ore) });
    }

    let mut summa_debet = Ore::ZERO;
    let mut summa_kredit = Ore::ZERO;
    let mut poster = Vec::with_capacity(verar.len());
    for (id, serie, nummer, datum, skapad, text, motpart, hanvisning, kalla, rattar_id) in verar {
        let rader = rader_per_ver.remove(&id).unwrap_or_default();
        let debet: Ore = rader.iter().filter(|r| r.ore.raw() > 0).map(|r| r.ore).sum();
        let kredit: Ore = rader.iter().filter(|r| r.ore.raw() < 0).map(|r| -r.ore).sum();
        summa_debet += debet;
        summa_kredit += kredit;
        poster.push(GrundbokPost {
            verifikation_id: id,
            nr: format!("{etikett}-{serie}{nummer}"),
            datum,
            skapad,
            text,
            motpart,
            hanvisning,
            kalla,
            rattar_id,
            omslutning: debet,
            rader,
        });
    }

    Ok(GrundbokRapport {
        ar: etikett,
        start: ar.start.clone(),
        slut: ar.slut.clone(),
        antal: poster.len(),
        summa_debet,
        summa_kredit,
        poster,
    })
}

/// Momsrapport för godtyckligt datumintervall.
pub async fn momsrapport(
    db: &Db,
    foretag_id: i64,
    fran: NaiveDate,
    tom: NaiveDate,
) -> Result<BTreeMap<String, i64>> {
    tjanst::momsrutor(db, foretag_id, fran, tom).await
}
