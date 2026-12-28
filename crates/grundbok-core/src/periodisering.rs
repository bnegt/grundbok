//! Periodisering över årsskiftet: kostnader och intäkter som hör till ett annat år än det de bokförts i.
//!
//! En verifikation ändras aldrig. Perioden sparas bredvid raden, och vid bokslutet flyttas den del som hör
//! till ett annat år till ett interimskonto (17xx eller 29xx). Den återförs den första dagen nästa år.
//! Räcker perioden över flera år räknas det som återstår ut på nytt vid varje bokslut.

use std::collections::BTreeMap;

use chrono::{Datelike, Duration, NaiveDate};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqliteConnection};

use crate::ctx::ForetagCtx;
use crate::db::{Db, SkrivTx};
use crate::foretag::{alla_konton, hamta_foretag, Konto, Rakenskapsar};
use crate::tjanst::{self, NyRad, NyVerifikation, ProvkorResultat, Verifikation, VerifikationMedRader};
use crate::types::{avrunda_kvot, Bolagsform, Fel, Ore, Result};

/// `verifikation.kalla` för periodiseringar, deras återföringar och när de ångras. De räknas inte med i momsen.
pub const KALLA: &str = "periodisering";

/// Övriga förutbetalda kostnader och upplupna intäkter.
const OVRIG_TILLGANG: u16 = 1790;
/// Övriga upplupna kostnader och förutbetalda intäkter.
const OVRIG_SKULD: u16 = 2990;

/// Verifikationer som redan är bokslutsposter eller rättelser. Deras rader periodiseras inte.
const EJ_KALLOR: &[&str] = &["arsavslut", "moms", "avskrivning", "rattelse", KALLA];

/// Perioden som en verifikationsrad gäller.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Periodisering {
    pub id: i64,
    pub foretag_id: i64,
    pub rad_id: i64,
    pub fran: NaiveDate,
    pub tom: NaiveDate,
    pub skapad: String,
    pub skapad_av_id: i64,
}

/// När en post behöver periodiseras, och var det står.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grans {
    /// Poster under beloppet behöver inte periodiseras.
    pub ore: Ore,
    /// Om poster från gränsen och uppåt ska vara valda från början.
    pub forvald: bool,
    pub forklaring: String,
    pub kalla: String,
}

/// En märkt rad som delvis hör till ett annat år.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Forslag {
    pub periodisering_id: i64,
    pub verifikation_id: i64,
    pub nr: String,
    pub datum: NaiveDate,
    pub text: String,
    pub konto: u16,
    pub kontonamn: String,
    /// Radens belopp. Debet är plus.
    pub ore: Ore,
    pub fran: NaiveDate,
    pub tom: NaiveDate,
    /// Beloppet på interimskontot. Plus är en tillgång (17xx), minus en skuld (29xx).
    pub periodiseras: Ore,
    pub interimskonto: u16,
    pub vald: bool,
}

/// En periodisering som är bokförd på bokslutsdagen.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Bokning {
    pub id: i64,
    pub ar_id: i64,
    pub interimskonto: u16,
    pub ore: Ore,
    pub verifikation_id: i64,
    pub aterforing_id: Option<i64>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Oversikt {
    pub ar_id: i64,
    pub grans: Grans,
    pub forslag: Vec<Forslag>,
    /// Årets bokförda periodiseringar.
    pub bokforda: Vec<Bokning>,
    /// Förra årets periodiseringar som inte har återförts i år.
    pub att_aterfora: Vec<Bokning>,
}

/// En post som användaren har valt att bokföra.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Val {
    pub periodisering_id: i64,
    /// Ett annat interimskonto än det föreslagna.
    #[serde(default)]
    pub interimskonto: Option<u16>,
}

fn dag(ar: i32, manad: u32, dag: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(ar, manad, dag).expect("giltigt datum")
}

/// Bokföringsnämndens gräns för när en post behöver periodiseras.
///
/// - Aktiebolag, K2: BFNAR 2016:10 punkt 2.4. 7 000 kr för år som börjar efter 2025-12-31 (BFNAR 2025:2),
///   annars 5 000 kr. Återkommande utgifter: punkt 7.9.
/// - Handels- och kommanditbolag, årsbokslut: BFNAR 2017:3 punkt 2.4. 7 000 kr för år som börjar efter
///   2026-12-31, och får användas för år som slutar 2026-12-31 eller senare (BFNAR 2026:1), annars 5 000 kr.
///   Återkommande utgifter: punkt 6.9.
/// - Enskild firma, förenklat årsbokslut: BFNAR 2006:1 punkt 6.59 och 6.72. Bara förskott på mer än
///   5 000 kr där leveransen eller arbetet inte har börjat.
pub fn grans(form: Bolagsform, ar: &Rakenskapsar) -> Result<Grans> {
    let aterkommande = |punkt: &str| {
        format!(
            "Utgifter som kommer varje år och varierar högst 20 procent behöver inte heller periodiseras, \
             utom löner och andra personalkostnader (punkt {punkt})."
        )
    };
    Ok(match form {
        Bolagsform::Ab => {
            let kr = if ar.start_date()? > dag(2025, 12, 31) { 7_000 } else { 5_000 };
            Grans {
                ore: Ore(kr * 100),
                forvald: true,
                forklaring: format!(
                    "Med K2 behöver en inkomst eller utgift under {} kr inte periodiseras. Från gränsen och uppåt ska den det. {} \
                     Använder bolaget K3 gäller andra regler.",
                    tusental(kr), aterkommande("7.9")
                ),
                kalla: "BFNAR 2016:10 (K2), punkt 2.4".into(),
            }
        }
        Bolagsform::Hb | Bolagsform::Kb => {
            let nya = ar.start_date()? > dag(2026, 12, 31);
            let kr = if nya { 7_000 } else { 5_000 };
            let tidigt = if !nya && ar.slut_date()? >= dag(2026, 12, 31) {
                " Bolaget får använda den nya gränsen 7 000 kr redan det här året."
            } else {
                ""
            };
            Grans {
                ore: Ore(kr * 100),
                forvald: true,
                forklaring: format!(
                    "En inkomst eller utgift under {} kr behöver inte periodiseras. Från gränsen och uppåt ska den det.{tidigt} {}",
                    tusental(kr), aterkommande("6.9")
                ),
                kalla: "BFNAR 2017:3 (årsbokslut), punkt 2.4".into(),
            }
        }
        Bolagsform::Enskild => Grans {
            ore: Ore(500_000),
            forvald: false,
            forklaring: "Med förenklat årsbokslut behöver du oftast inte periodisera. Det gäller bara förskott på mer än 5 000 kr \
                 utan moms, där leveransen eller arbetet inte har börjat. En försäkring som löper över årsskiftet dras av i sin \
                 helhet när den betalas. Gör du ett vanligt årsbokslut gäller samma regler som för handelsbolag."
                .into(),
            kalla: "BFNAR 2006:1 (förenklat årsbokslut), punkt 6.59 och 6.72".into(),
        },
    })
}

fn tusental(kr: i64) -> String {
    format!("{} {:03}", kr / 1000, kr % 1000)
}

fn ar_manadsslut(d: NaiveDate) -> bool {
    d.succ_opt().is_none_or(|n| n.day() == 1)
}

fn manader(fran: NaiveDate, tom: NaiveDate) -> i64 {
    i64::from((tom.year() - fran.year()) * 12 + tom.month() as i32 - fran.month() as i32 + 1)
}

/// Hur mycket av beloppet som hör till tiden till och med `slut`.
///
/// Hela månader väger lika mycket. Börjar eller slutar perioden mitt i en månad räknas dagar i stället.
pub fn andel_till(ore: Ore, fran: NaiveDate, tom: NaiveDate, slut: NaiveDate) -> Ore {
    if slut < fran {
        return Ore::ZERO;
    }
    if slut >= tom {
        return ore;
    }
    let (del, hela) = if fran.day() == 1 && ar_manadsslut(tom) && ar_manadsslut(slut) {
        (manader(fran, slut), manader(fran, tom))
    } else {
        ((slut - fran).num_days() + 1, (tom - fran).num_days() + 1)
    };
    Ore(avrunda_kvot(i128::from(ore.raw()) * i128::from(del), i128::from(hela)))
}

/// Interimskontot för posten. Ett särskilt konto väljs bara om företaget använder det.
fn foreslaget_konto(konto: u16, belopp: Ore, konton: &BTreeMap<u16, Konto>) -> u16 {
    let tillgang = belopp.raw() > 0;
    let sarskilt = match (tillgang, konto) {
        (true, 5010..=5019) => 1710,
        (true, 5200..=5299 | 5615) => 1720,
        (true, 6310..=6319) => 1730,
        (true, 8400..=8499) => 1740,
        (true, 3910..=3919) => 1750,
        (true, 8300..=8399) => 1760,
        (false, 7000..=7299) => 2910,
        (false, 7500..=7599) => 2940,
        (false, 8400..=8499) => 2960,
        (false, 3000..=3999 | 8300..=8399) => 2970,
        _ => 0,
    };
    match konton.get(&sarskilt) {
        Some(k) if k.aktiv => sarskilt,
        _ if tillgang => OVRIG_TILLGANG,
        _ => OVRIG_SKULD,
    }
}

async fn hamta_ar(conn: &mut SqliteConnection, foretag_id: i64, ar_id: i64) -> Result<Rakenskapsar> {
    sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ? AND foretag_id = ?")
        .bind(ar_id)
        .bind(foretag_id)
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| Fel::saknas("Räkenskapsåret finns inte"))
}

/// Året som slutar dagen före `ar`.
async fn foregaende(conn: &mut SqliteConnection, ar: &Rakenskapsar) -> Result<Option<Rakenskapsar>> {
    let slut = ar.start_date()? - Duration::days(1);
    Ok(sqlx::query_as("SELECT * FROM rakenskapsar WHERE foretag_id = ? AND slut = ?")
        .bind(ar.foretag_id)
        .bind(slut.to_string())
        .fetch_optional(conn)
        .await?)
}

const GALLANDE: &str = "SELECT b.*, v.text FROM periodiseringsbokning b JOIN verifikation v ON v.id = b.verifikation_id \
     WHERE b.angrad = 0 AND b.foretag_id = ? AND b.ar_id = ?";

async fn bokforda(conn: &mut SqliteConnection, ar: &Rakenskapsar) -> Result<Vec<Bokning>> {
    Ok(sqlx::query_as(&format!("{GALLANDE} ORDER BY b.id")).bind(ar.foretag_id).bind(ar.id).fetch_all(conn).await?)
}

/// Förra årets periodiseringar som ännu inte har återförts.
pub(crate) async fn att_aterfora(conn: &mut SqliteConnection, ar: &Rakenskapsar) -> Result<Vec<Bokning>> {
    let Some(forra) = foregaende(conn, ar).await? else { return Ok(Vec::new()) };
    Ok(sqlx::query_as(&format!("{GALLANDE} AND b.aterforing_id IS NULL ORDER BY b.id"))
        .bind(ar.foretag_id)
        .bind(forra.id)
        .fetch_all(conn)
        .await?)
}

#[derive(FromRow)]
struct MarktRad {
    id: i64,
    rad_id: i64,
    fran: NaiveDate,
    tom: NaiveDate,
    konto_id: u16,
    ore: Ore,
    verifikation_id: i64,
    datum: NaiveDate,
    text: String,
    motpart: String,
    serie: String,
    nummer: i64,
    ar_id: i64,
}

/// Det som ska flyttas vid årets slut, för märkta rader som inte redan är bokförda för året.
async fn berakna(
    conn: &mut SqliteConnection,
    konton: &BTreeMap<u16, Konto>,
    grans: &Grans,
    ar: &Rakenskapsar,
) -> Result<Vec<(MarktRad, Forslag)>> {
    let (start, slut) = (ar.start_date()?, ar.slut_date()?);
    let forra = foregaende(conn, ar).await?.map(|a| a.id);
    // En rad från ett tidigare år är med bara om den periodiserades även förra året. Annars är den redan
    // tagen i sin helhet, och ett avdrag i år skulle räknas av från fel års kostnad.
    let rader: Vec<MarktRad> = sqlx::query_as(
        "SELECT p.id, p.rad_id, p.fran, p.tom, r.konto_id, r.ore, r.verifikation_id, \
                v.datum, v.text, v.motpart, v.serie, v.nummer, v.ar_id \
         FROM periodisering p \
         JOIN verifikationrad r ON r.id = p.rad_id \
         JOIN verifikation v ON v.id = r.verifikation_id \
         WHERE p.foretag_id = ?1 \
           AND NOT EXISTS (SELECT 1 FROM verifikation x WHERE x.rattar_id = v.id) \
           AND NOT EXISTS (SELECT 1 FROM periodiseringsbokning b WHERE b.rad_id = r.id AND b.ar_id = ?2 AND b.angrad = 0) \
           AND (v.datum >= ?3 OR EXISTS (SELECT 1 FROM periodiseringsbokning b \
                                         WHERE b.rad_id = r.id AND b.ar_id = ?4 AND b.angrad = 0)) \
         ORDER BY v.datum, r.id",
    )
    .bind(ar.foretag_id)
    .bind(ar.id)
    .bind(start.to_string())
    .bind(forra)
    .fetch_all(&mut *conn)
    .await?;

    let mut ut = Vec::new();
    for r in rader {
        let bokfort = if r.datum <= slut { r.ore } else { Ore::ZERO };
        let periodiseras = Ore(bokfort.raw() - andel_till(r.ore, r.fran, r.tom, slut).raw());
        if periodiseras.is_zero() {
            continue;
        }
        let ver_ar = hamta_ar(conn, ar.foretag_id, r.ar_id).await?;
        let forslag = Forslag {
            periodisering_id: r.id,
            verifikation_id: r.verifikation_id,
            nr: format!("{}-{}{}", ver_ar.etikett(), r.serie, r.nummer),
            datum: r.datum,
            text: r.text.clone(),
            konto: r.konto_id,
            kontonamn: konton.get(&r.konto_id).map(|k| k.namn.clone()).unwrap_or_default(),
            ore: r.ore,
            fran: r.fran,
            tom: r.tom,
            periodiseras,
            interimskonto: foreslaget_konto(r.konto_id, periodiseras, konton),
            vald: grans.forvald && r.ore.abs() >= grans.ore,
        };
        ut.push((r, forslag));
    }
    Ok(ut)
}

/// Förslag, bokförda periodiseringar och det som ska återföras för ett räkenskapsår.
pub async fn oversikt(db: &Db, foretag_id: i64, ar_id: i64) -> Result<Oversikt> {
    let foretag = hamta_foretag(db, foretag_id).await?;
    let konton = alla_konton(db, foretag_id).await?;
    let mut conn = db.pool().acquire().await?;
    let ar = hamta_ar(&mut conn, foretag_id, ar_id).await?;
    let grans = grans(foretag.bolagsform(), &ar)?;
    let forslag = if ar.stangt {
        Vec::new()
    } else {
        berakna(&mut conn, &konton, &grans, &ar).await?.into_iter().map(|(_, f)| f).collect()
    };
    Ok(Oversikt {
        ar_id: ar.id,
        grans,
        forslag,
        bokforda: bokforda(&mut conn, &ar).await?,
        att_aterfora: att_aterfora(&mut conn, &ar).await?,
    })
}

/// Om verifikationens rader går att märka med en period.
pub fn far_markas(ver: &Verifikation, rattad: bool) -> bool {
    !rattad && ver.rattar_id.is_none() && !EJ_KALLOR.contains(&ver.kalla.as_str())
}

/// Perioderna som är satta på en verifikations rader.
pub async fn for_verifikation(db: &Db, verifikation_id: i64) -> Result<Vec<Periodisering>> {
    Ok(sqlx::query_as(
        "SELECT p.* FROM periodisering p JOIN verifikationrad r ON r.id = p.rad_id WHERE r.verifikation_id = ? ORDER BY r.id",
    )
    .bind(verifikation_id)
    .fetch_all(db.pool())
    .await?)
}

async fn krav_ej_bokford(conn: &mut SqliteConnection, rad_id: i64) -> Result<()> {
    let (finns,): (bool,) =
        sqlx::query_as("SELECT EXISTS (SELECT 1 FROM periodiseringsbokning WHERE rad_id = ? AND angrad = 0)")
            .bind(rad_id)
            .fetch_one(conn)
            .await?;
    if finns {
        return Err(Fel::konflikt("Raden är redan periodiserad i ett bokslut. Ångra periodiseringen först."));
    }
    Ok(())
}

/// Sätter eller ändrar perioden som en verifikationsrad gäller. Inget bokförs.
pub async fn satt(db: &Db, ctx: &ForetagCtx, rad_id: i64, fran: NaiveDate, tom: NaiveDate) -> Result<Periodisering> {
    if tom < fran {
        return Err(Fel::regel("Periodens sista dag är före den första"));
    }
    if tom.year() - fran.year() > 20 {
        return Err(Fel::regel("Kontrollera perioden, den är längre än 20 år"));
    }
    let mut tx = db.begin_handelse(ctx, "satt_periodisering").await?;
    let (ver_id, konto): (i64, i64) = sqlx::query_as(
        "SELECT r.verifikation_id, r.konto_id FROM verifikationrad r JOIN verifikation v ON v.id = r.verifikation_id \
         JOIN rakenskapsar a ON a.id = v.ar_id WHERE r.id = ? AND a.foretag_id = ?",
    )
    .bind(rad_id)
    .bind(ctx.id())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| Fel::saknas("Raden finns inte"))?;
    if !(3000..8800).contains(&konto) {
        return Err(Fel::regel("Bara rader på kostnads- och intäktskonton (3000–8799) kan periodiseras"));
    }
    let ver: Verifikation =
        sqlx::query_as("SELECT * FROM verifikation WHERE id = ?").bind(ver_id).fetch_one(&mut *tx).await?;
    let (rattad,): (bool,) = sqlx::query_as("SELECT EXISTS (SELECT 1 FROM verifikation WHERE rattar_id = ?)")
        .bind(ver_id)
        .fetch_one(&mut *tx)
        .await?;
    if !far_markas(&ver, rattad) {
        return Err(Fel::regel("Rättade verifikationer, rättelser och bokslutsposter kan inte periodiseras"));
    }
    krav_ej_bokford(&mut tx, rad_id).await?;
    spara(&mut tx, ctx, rad_id, fran, tom).await?;
    let p = sqlx::query_as("SELECT * FROM periodisering WHERE rad_id = ?").bind(rad_id).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(p)
}

async fn spara(tx: &mut SkrivTx<'_>, ctx: &ForetagCtx, rad_id: i64, fran: NaiveDate, tom: NaiveDate) -> Result<()> {
    sqlx::query(
        "INSERT INTO periodisering (foretag_id, rad_id, fran, tom, skapad_av_id) VALUES (?, ?, ?, ?, ?) \
         ON CONFLICT (rad_id) DO UPDATE SET fran = excluded.fran, tom = excluded.tom",
    )
    .bind(ctx.id())
    .bind(rad_id)
    .bind(fran.to_string())
    .bind(tom.to_string())
    .bind(ctx.actor.user_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Tar bort perioden från en rad. Verifikationen ändras inte.
pub async fn ta_bort(db: &Db, ctx: &ForetagCtx, periodisering_id: i64) -> Result<()> {
    let mut tx = db.begin_handelse(ctx, "ta_bort_periodisering").await?;
    let (rad_id,): (i64,) = sqlx::query_as("SELECT rad_id FROM periodisering WHERE id = ? AND foretag_id = ?")
        .bind(periodisering_id)
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Perioden finns inte"))?;
    krav_ej_bokford(&mut tx, rad_id).await?;
    sqlx::query("DELETE FROM periodisering WHERE id = ?").bind(periodisering_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

/// Flyttar med perioderna när en verifikation ersätts. Anropas av `tjanst::ratta_tx()`.
pub(crate) async fn flytta_till(
    tx: &mut SkrivTx<'_>,
    ctx: &ForetagCtx,
    gammal_ver: i64,
    ny: &VerifikationMedRader,
) -> Result<()> {
    let perioder: Vec<(i64, NaiveDate, NaiveDate)> = sqlx::query_as(
        "SELECT r.konto_id, p.fran, p.tom FROM periodisering p JOIN verifikationrad r ON r.id = p.rad_id \
         WHERE r.verifikation_id = ? ORDER BY r.id",
    )
    .bind(gammal_ver)
    .fetch_all(&mut **tx)
    .await?;
    let mut kvar: Vec<_> = ny.rader.iter().collect();
    for (konto, fran, tom) in perioder {
        if let Some(i) = kvar.iter().position(|r| r.konto_id == konto) {
            let rad = kvar.remove(i);
            spara(tx, ctx, rad.id, fran, tom).await?;
        }
    }
    Ok(())
}

/// Varför verifikationen inte kan rättas just nu: den är periodiserad i ett bokslut som inte är klart.
pub(crate) async fn rattelsehinder(conn: &mut SqliteConnection, ver_id: i64) -> Result<Option<String>> {
    let (finns,): (bool,) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM periodiseringsbokning b JOIN verifikationrad r ON r.id = b.rad_id \
         JOIN rakenskapsar a ON a.id = b.ar_id WHERE r.verifikation_id = ? AND b.angrad = 0 AND a.stangt = 0)",
    )
    .bind(ver_id)
    .fetch_one(conn)
    .await?;
    Ok(finns.then(|| {
        "Verifikationen är periodiserad i ett bokslut som inte är avslutat. Ångra periodiseringen först, under \
         Bokslut → Periodisering."
            .to_string()
    }))
}

fn underlag(datum: NaiveDate, text: String, motpart: &str, hanvisning: String, rader: Vec<NyRad>) -> NyVerifikation {
    NyVerifikation {
        datum,
        text,
        motpart: motpart.to_string(),
        hanvisning,
        kalla: KALLA.to_string(),
        rader,
        rattar_id: None,
        i_last_period: true,
    }
}

/// Bokför den omvända verifikationen: återföringen nästa år, eller när en periodisering ångras.
async fn bokfor_omvand(
    tx: &mut SkrivTx<'_>,
    konton: &BTreeMap<u16, Konto>,
    ctx: &ForetagCtx,
    ver_id: i64,
    datum: NaiveDate,
    angra: bool,
) -> Result<VerifikationMedRader> {
    let ver: Verifikation =
        sqlx::query_as("SELECT * FROM verifikation WHERE id = ?").bind(ver_id).fetch_one(&mut **tx).await?;
    let ar = hamta_ar(tx, ctx.id(), ver.ar_id).await?;
    let rader: Vec<(u16, Ore)> = sqlx::query_as("SELECT konto_id, ore FROM verifikationrad WHERE verifikation_id = ? ORDER BY id")
        .bind(ver_id)
        .fetch_all(&mut **tx)
        .await?;
    let nr = format!("{}-{}{}", ar.etikett(), ver.serie, ver.nummer);
    let (text, hanvisning) = if angra {
        (format!("Rättelse av {nr}: {}", ver.text), format!("Rättar {nr}"))
    } else {
        (format!("Återföring av {nr}: {}", ver.text), format!("Återför {nr}"))
    };
    let rader = rader.into_iter().map(|(konto, ore)| NyRad { konto, ore: -ore }).collect();
    let mut indata = underlag(datum, text, &ver.motpart, hanvisning, rader);
    indata.rattar_id = angra.then_some(ver_id);
    tjanst::bokfor_tx(tx, konton, ctx, &indata).await
}

async fn aterfor_tx(
    tx: &mut SkrivTx<'_>,
    konton: &BTreeMap<u16, Konto>,
    ctx: &ForetagCtx,
    b: &Bokning,
    datum: NaiveDate,
) -> Result<VerifikationMedRader> {
    let ver = bokfor_omvand(tx, konton, ctx, b.verifikation_id, datum, false).await?;
    sqlx::query("UPDATE periodiseringsbokning SET aterforing_id = ? WHERE id = ?")
        .bind(ver.verifikation.id)
        .bind(b.id)
        .execute(&mut **tx)
        .await?;
    Ok(ver)
}

async fn bokfor_tx(tx: &mut SkrivTx<'_>, konton: &BTreeMap<u16, Konto>, ctx: &ForetagCtx, ar_id: i64, val: &[Val]) -> Result<Vec<VerifikationMedRader>> {
    if val.is_empty() {
        return Err(Fel::regel("Välj minst en post att periodisera"));
    }
    let ar = hamta_ar(tx, ctx.id(), ar_id).await?;
    if ar.stangt {
        return Err(Fel::konflikt("Räkenskapsåret är redan avslutat"));
    }
    let (slut, nasta_start) = (ar.slut_date()?, ar.slut_date()? + Duration::days(1));
    let (form,): (String,) = sqlx::query_as("SELECT form FROM foretag WHERE id = ?").bind(ctx.id()).fetch_one(&mut **tx).await?;
    let grans = grans(Bolagsform::parse(&form)?, &ar)?;
    let mut poster = berakna(tx, konton, &grans, &ar).await?;
    let (nasta_finns,): (bool,) =
        sqlx::query_as("SELECT EXISTS (SELECT 1 FROM rakenskapsar WHERE foretag_id = ? AND start = ? AND stangt = 0)")
            .bind(ctx.id())
            .bind(nasta_start.to_string())
            .fetch_one(&mut **tx)
            .await?;

    let mut ut = Vec::new();
    for v in val {
        let i = poster.iter().position(|(r, _)| r.id == v.periodisering_id).ok_or_else(|| {
            Fel::konflikt("En av posterna är redan periodiserad, eller behöver inte längre periodiseras. Läs in förslaget igen.")
        })?;
        let (rad, f) = poster.remove(i);
        let konto = v.interimskonto.unwrap_or(f.interimskonto);
        let tillatna = if f.periodiseras.raw() > 0 { 1700..=1799 } else { 2900..=2999 };
        if !tillatna.contains(&konto) {
            return Err(Fel::regel(format!(
                "{} ska periodiseras på ett konto mellan {} och {}, inte {konto}",
                f.nr, tillatna.start(), tillatna.end()
            )));
        }
        let ver = tjanst::bokfor_tx(
            tx,
            konton,
            ctx,
            &underlag(
                slut,
                format!("Periodisering: {}", f.text),
                &rad.motpart,
                format!("Avser {}, perioden {} – {}", f.nr, f.fran, f.tom),
                vec![
                    NyRad { konto, ore: f.periodiseras },
                    NyRad { konto: f.konto, ore: -f.periodiseras },
                ],
            ),
        )
        .await?;
        let id = sqlx::query(
            "INSERT INTO periodiseringsbokning (foretag_id, rad_id, ar_id, interimskonto, ore, verifikation_id, skapad_av_id) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(ctx.id())
        .bind(rad.rad_id)
        .bind(ar.id)
        .bind(i64::from(konto))
        .bind(f.periodiseras.raw())
        .bind(ver.verifikation.id)
        .bind(ctx.actor.user_id)
        .execute(&mut **tx)
        .await?
        .last_insert_rowid();
        let bokning = Bokning {
            id,
            ar_id: ar.id,
            interimskonto: konto,
            ore: f.periodiseras,
            verifikation_id: ver.verifikation.id,
            aterforing_id: None,
            text: String::new(),
        };
        ut.push(ver);
        if nasta_finns {
            ut.push(aterfor_tx(tx, konton, ctx, &bokning, nasta_start).await?);
        }
    }
    Ok(ut)
}

/// Bokför valda periodiseringar på bokslutsdagen, och återföringen direkt om nästa räkenskapsår finns.
pub async fn bokfor(db: &Db, ctx: &ForetagCtx, ar_id: i64, val: &[Val]) -> Result<Vec<VerifikationMedRader>> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "bokfor_periodisering").await?;
    let ut = bokfor_tx(&mut tx, &konton, ctx, ar_id, val).await?;
    tx.commit().await?;
    Ok(ut)
}

/// Som [`bokfor`], men allt rullas tillbaka.
pub async fn provkor_bokfor(db: &Db, ctx: &ForetagCtx, ar_id: i64, val: &[Val]) -> Result<Vec<ProvkorResultat>> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "bokfor_periodisering").await?;
    let ut = bokfor_tx(&mut tx, &konton, ctx, ar_id, val).await?;
    tx.rollback().await?;
    provsvar(ut, &konton)
}

fn provsvar(alla: Vec<VerifikationMedRader>, konton: &BTreeMap<u16, Konto>) -> Result<Vec<ProvkorResultat>> {
    alla.into_iter()
        .map(|v| {
            let datum = NaiveDate::parse_from_str(&v.verifikation.datum, "%Y-%m-%d")
                .map_err(|_| Fel::regel("Ogiltigt verifikationsdatum"))?;
            Ok(ProvkorResultat::fran(datum, v, konton))
        })
        .collect()
}

async fn aterfor_alla_tx(tx: &mut SkrivTx<'_>, konton: &BTreeMap<u16, Konto>, ctx: &ForetagCtx, ar_id: i64) -> Result<Vec<VerifikationMedRader>> {
    let ar = hamta_ar(tx, ctx.id(), ar_id).await?;
    let kvar = att_aterfora(tx, &ar).await?;
    if kvar.is_empty() {
        return Err(Fel::regel("Det finns inga periodiseringar från förra året att återföra"));
    }
    let start = ar.start_date()?;
    let mut ut = Vec::with_capacity(kvar.len());
    for b in &kvar {
        ut.push(aterfor_tx(tx, konton, ctx, b, start).await?);
    }
    Ok(ut)
}

/// Återför förra årets periodiseringar på årets första dag.
pub async fn aterfor(db: &Db, ctx: &ForetagCtx, ar_id: i64) -> Result<Vec<VerifikationMedRader>> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "aterfor_periodisering").await?;
    let ut = aterfor_alla_tx(&mut tx, &konton, ctx, ar_id).await?;
    tx.commit().await?;
    Ok(ut)
}

/// Som [`aterfor`], men allt rullas tillbaka.
pub async fn provkor_aterfor(db: &Db, ctx: &ForetagCtx, ar_id: i64) -> Result<Vec<ProvkorResultat>> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "aterfor_periodisering").await?;
    let ut = aterfor_alla_tx(&mut tx, &konton, ctx, ar_id).await?;
    tx.rollback().await?;
    provsvar(ut, &konton)
}

async fn angra_tx(tx: &mut SkrivTx<'_>, konton: &BTreeMap<u16, Konto>, ctx: &ForetagCtx, bokning_id: i64) -> Result<Vec<VerifikationMedRader>> {
    let b: Bokning = sqlx::query_as(
        "SELECT b.*, v.text FROM periodiseringsbokning b JOIN verifikation v ON v.id = b.verifikation_id \
         WHERE b.id = ? AND b.foretag_id = ? AND b.angrad = 0",
    )
    .bind(bokning_id)
    .bind(ctx.id())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| Fel::saknas("Periodiseringen finns inte, eller är redan ångrad"))?;
    let ar = hamta_ar(tx, ctx.id(), b.ar_id).await?;
    if ar.stangt {
        return Err(Fel::konflikt("Räkenskapsåret är avslutat, så periodiseringen kan inte ångras"));
    }
    let slut = ar.slut_date()?;
    // Den senaste rättas först
    let mut ut = Vec::new();
    if let Some(id) = b.aterforing_id {
        ut.push(bokfor_omvand(tx, konton, ctx, id, slut + Duration::days(1), true).await?);
    }
    ut.push(bokfor_omvand(tx, konton, ctx, b.verifikation_id, slut, true).await?);
    sqlx::query("UPDATE periodiseringsbokning SET angrad = 1 WHERE id = ?").bind(b.id).execute(&mut **tx).await?;
    Ok(ut)
}

/// Tar ut en bokförd periodisering och dess återföring, så att den kan göras om.
pub async fn angra(db: &Db, ctx: &ForetagCtx, bokning_id: i64) -> Result<Vec<VerifikationMedRader>> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "angra_periodisering").await?;
    let ut = angra_tx(&mut tx, &konton, ctx, bokning_id).await?;
    tx.commit().await?;
    Ok(ut)
}

/// Som [`angra`], men allt rullas tillbaka.
pub async fn provkor_angra(db: &Db, ctx: &ForetagCtx, bokning_id: i64) -> Result<Vec<ProvkorResultat>> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "angra_periodisering").await?;
    let ut = angra_tx(&mut tx, &konton, ctx, bokning_id).await?;
    tx.rollback().await?;
    provsvar(ut, &konton)
}
