//! Lön till sig själv i aktiebolag med en anställd (#311).
//!
//! Grundbok klarar enkel månadslön till en anställd (ägaren) i ett aktiebolag:
//! - Beräkning av arbetsgivaravgifter enligt Skatteverkets satser och avrundning.
//! - Bokföring på 7220 (bruttolön), 2710 (personalskatt), bankkonto, 7510 och 2731.
//! - Överföring av 2710 och 2731 till skattekontot (1630).
//! - AGI-underlag per månad (rutorna 011, 001, 487, 497 och sista inlämningsdag).
//! - Lönebesked som PDF (via `pdf::lonebesked_pdf`).
//!
//! För flera anställda hänvisas till pluginet `grundbok_lon`.

use chrono::{Datelike, NaiveDate, Weekday};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqliteConnection};

use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::foretag;
use crate::kontoplan;
use crate::tjanst::{self, NyRad, NyVerifikation, ProvkorResultat, VerifikationMedRader};
use crate::types::{Bolagsform, Fel, Ore, Result};

pub const KONTO_LON_LEDARE: u16 = 7220;
pub const KONTO_PERSONALSKATT: u16 = 2710;
pub const KONTO_SOCIALA_KOSTNAD: u16 = 7510;
pub const KONTO_SOCIALA_SKULD: u16 = 2731;

/// Beloppsgräns per kalendermånad (25 000 kr) för tillfälligt nedsatt arbetsgivaravgift för unga
/// under perioden 1 april 2026 – 30 september 2027.
/// Källa: Skatteverket, "Arbetsgivaravgifter och skatteavdrag" / tillfällig nedsättning för unga 2026–2027.
const UNG_GRANS_KR: i64 = 25_000;

/// Arbetsgivaravgiftssatser i räntepunkter (1/100 procent, t.ex. 31,42 % = 3142) per kalenderår.
///
/// Källor:
/// - Skatteverket: "Arbetsgivaravgifter" (2026 och 2027):
///   - Ordinarie avgift: 31,42 % (ålderspension 10,21 %, efterlevandepension 0,30 %, sjukförsäkring 3,55 %,
///     arbetsskada 0,10 %, föräldraförsäkring 2,00 %, arbetsmarknad 2,64 %, allmän löneavgift 12,62 %).
///   - Ålderspensionsavgift (äldre): 10,21 % för födda 1938–1958 (2026) respektive 1938–1959 (2027).
///   - Födda 1937 eller tidigare: 0 %.
///   - Tillfällig nedsättning för unga (1 april 2026 – 30 september 2027): 20,81 % upp till 25 000 kr/månad
///     och 31,42 % på överskjutande del för födda 2003–2007 under april–december 2026 respektive
///     födda 2004–2008 under januari–september 2027.
/// - Skatteförfarandelagen / Skatteverket: belopp i arbetsgivardeklarationen anges i hela kronor
///   där öretal faller bort (avrundning nedåt per procentsats innan summering).
struct ArSatser {
    /// Födelseår t.o.m. detta ger 0 % (1937).
    noll_tom: i32,
    /// Födelseår t.o.m. detta (och över `noll_tom`) ger `aldre_bps` (10,21 %).
    aldre_tom: i32,
    ordinarie_bps: i64,
    aldre_bps: i64,
    /// Tillfällig ungdomsnedsättning: `(fodd_fran, fodd_tom, manad_fran, manad_tom, ung_bps)`.
    ung: Option<(i32, i32, u32, u32, i64)>,
}

fn satser_for_ar(ar: i32) -> Result<ArSatser> {
    match ar {
        2026 => Ok(ArSatser {
            noll_tom: 1937,
            aldre_tom: 1958,
            ordinarie_bps: 3142,
            aldre_bps: 1021,
            ung: Some((2003, 2007, 4, 12, 2081)),
        }),
        2027 => Ok(ArSatser {
            noll_tom: 1937,
            aldre_tom: 1959,
            ordinarie_bps: 3142,
            aldre_bps: 1021,
            ung: Some((2004, 2008, 1, 9, 2081)),
        }),
        _ => Err(Fel::regel(format!(
            "Arbetsgivaravgiftssatser saknas i Grundbok för år {ar}. Bokför lönen manuellt eller uppdatera Grundbok."
        ))),
    }
}

/// Beräknar arbetsgivaravgiften i ören (avrundad nedåt till hela kronor per procentsats enligt Skatteverket)
/// samt en kort beskrivning av vilken sats som användes.
pub fn berakna_arbetsgivaravgift(
    ar: i32,
    manad: u32,
    fodelsear: i32,
    brutto_ore: Ore,
) -> Result<(Ore, String)> {
    if !(1..=12).contains(&manad) {
        return Err(Fel::regel("Ogiltig månad (1–12)"));
    }
    if brutto_ore.raw() < 0 {
        return Err(Fel::regel("Bruttolönen kan inte vara negativ"));
    }
    let s = satser_for_ar(ar)?;
    // Underlaget i AGI anges i hela kronor där öretal faller bort.
    let underlag_kr = brutto_ore.raw() / 100;

    if fodelsear <= s.noll_tom {
        return Ok((Ore::ZERO, "0 % (född 1937 eller tidigare)".to_string()));
    }
    if fodelsear <= s.aldre_tom {
        let avgift_kr = (underlag_kr * s.aldre_bps) / 10_000;
        return Ok((
            Ore(avgift_kr * 100),
            format!("10,21 % (ålderspensionsavgift, född 1938–{})", s.aldre_tom),
        ));
    }
    if let Some((f_fran, f_tom, m_fran, m_tom, ung_bps)) = s.ung {
        if (f_fran..=f_tom).contains(&fodelsear) && (m_fran..=m_tom).contains(&manad) {
            let nedsatt_del = underlag_kr.min(UNG_GRANS_KR);
            let over_del = (underlag_kr - UNG_GRANS_KR).max(0);
            // Skatteverket: beräkning per procentsats med bortfall av öretal före summering.
            let avgift_nedsatt_kr = (nedsatt_del * ung_bps) / 10_000;
            let avgift_over_kr = (over_del * s.ordinarie_bps) / 10_000;
            let total_kr = avgift_nedsatt_kr + avgift_over_kr;
            let text = if over_del > 0 {
                format!("20,81 % upp till {UNG_GRANS_KR} kr, 31,42 % över (ung född {f_fran}–{f_tom})")
            } else {
                format!("20,81 % (nedsatt avgift för ung född {f_fran}–{f_tom})")
            };
            return Ok((Ore(total_kr * 100), text));
        }
    }
    let avgift_kr = (underlag_kr * s.ordinarie_bps) / 10_000;
    Ok((Ore(avgift_kr * 100), "31,42 % (ordinarie arbetsgivaravgift)".to_string()))
}

/// Sista dag för inlämning och betalning av arbetsgivardeklaration (AGI) för en utbetalningsmånad.
/// Normalt den 12:e månaden efter, för januari och augusti (utbetalningsmånad december och juli) den 17:e.
/// Infaller dagen på en lördag eller söndag flyttas den till nästkommande måndag.
pub fn agi_sista_dag(ar: i32, manad: u32) -> NaiveDate {
    let (nasta_ar, nasta_manad) = if manad == 12 { (ar + 1, 1) } else { (ar, manad + 1) };
    let dag = match nasta_manad {
        1 | 8 => 17,
        _ => 12,
    };
    let mut d = NaiveDate::from_ymd_opt(nasta_ar, nasta_manad, dag).unwrap();
    while matches!(d.weekday(), Weekday::Sat | Weekday::Sun) {
        d = d.succ_opt().unwrap();
    }
    d
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct EgenAnstalld {
    pub id: i64,
    pub foretag_id: i64,
    pub namn: String,
    pub fodelsedatum: String,
    pub manadslon_ore: i64,
    pub skatteavdrag_ore: i64,
    pub skapad: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SparaAnstalld {
    pub namn: String,
    pub fodelsedatum: NaiveDate,
    pub manadslon_ore: Ore,
    pub skatteavdrag_ore: Ore,
    /// Sätts till `true` om klienten försöker lägga till en ytterligare anställd (nekas alltid om en redan finns).
    #[serde(default)]
    pub ny_person: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct EgenLoneutbetalning {
    pub id: i64,
    pub foretag_id: i64,
    pub anstalld_id: i64,
    pub ar: i32,
    pub manad: i64,
    pub utbetalningsdag: String,
    pub brutto_ore: i64,
    pub skatt_ore: i64,
    pub netto_ore: i64,
    pub arbetsgivaravgift_ore: i64,
    pub avgift_text: String,
    pub bankkonto_id: i64,
    pub verifikation_id: i64,
    pub skatt_verifikation_id: Option<i64>,
    pub skapad: Option<String>,
    pub skapad_av_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EgenLonPost {
    #[serde(flatten)]
    pub utbetalning: EgenLoneutbetalning,
    pub rattad: bool,
    pub skatt_rattad: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgiManad {
    pub utbetalning_id: i64,
    pub ar: i32,
    pub manad: u32,
    pub sista_dag: String,
    /// Ruta 011: Kontant ersättning (bruttolön) i hela kronor.
    pub ruta_011_kr: i64,
    /// Ruta 001: Avdragen skatt (individuppgift) i hela kronor.
    pub ruta_001_kr: i64,
    /// Ruta 487: Summa arbetsgivaravgifter i hela kronor.
    pub ruta_487_kr: i64,
    /// Ruta 497: Summa avdragen skatt (huvuduppgift) i hela kronor.
    pub ruta_497_kr: i64,
    pub summa_att_betala_kr: i64,
    pub skatt_verifikation_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EgenLonOversikt {
    pub anstalld: Option<EgenAnstalld>,
    pub utbetalningar: Vec<EgenLonPost>,
    pub agi: Vec<AgiManad>,
    pub loneplugin_aktivt: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BokforLon {
    pub ar: i32,
    pub manad: u32,
    pub utbetalningsdag: NaiveDate,
    #[serde(default)]
    pub brutto_ore: Option<Ore>,
    #[serde(default)]
    pub skatt_ore: Option<Ore>,
    #[serde(default)]
    pub bankkonto: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lonebesked {
    pub foretag: String,
    pub orgnr: String,
    pub anstalld_namn: String,
    pub fodelsedatum: String,
    pub ar: i32,
    pub manad: u32,
    pub utbetalningsdag: String,
    pub brutto_ore: Ore,
    pub skatt_ore: Ore,
    pub netto_ore: Ore,
    pub arbetsgivaravgift_ore: Ore,
    pub avgift_text: String,
    pub ack_brutto_ore: Ore,
    pub ack_skatt_ore: Ore,
    pub ack_netto_ore: Ore,
}

/// Returnerar `true` om ett externt löneplugin (`grundbok_lon`) är aktivt för företaget.
pub async fn loneplugin_aktivt(conn: &mut SqliteConnection, foretag_id: i64) -> Result<bool> {
    let (aktiv,): (bool,) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM extern_modul WHERE foretag_id = ? AND aktiv = 1 \
                        AND lower(namn) IN ('grundbok_lon', 'lon'))",
    )
    .bind(foretag_id)
    .fetch_one(conn)
    .await?;
    Ok(aktiv)
}

async fn kontrollera_ab_och_plugin(conn: &mut SqliteConnection, foretag_id: i64) -> Result<()> {
    let (form_str,): (String,) = sqlx::query_as("SELECT form FROM foretag WHERE id = ?")
        .bind(foretag_id)
        .fetch_one(&mut *conn)
        .await?;
    if Bolagsform::parse(&form_str)? != Bolagsform::Ab {
        return Err(Fel::regel(
            "Egen lön gäller bara aktiebolag. I enskild firma, HB och KB gör du i stället eget uttag.",
        ));
    }
    if loneplugin_aktivt(conn, foretag_id).await? {
        return Err(Fel::regel(
            "Lönepluginet grundbok_lon är aktivt för företaget. Bokför nya löner där i stället (historiken syns fortfarande här).",
        ));
    }
    Ok(())
}

/// Sparar uppgifter för företagets enda anställda. En andra person nekas med hänvisning till `grundbok_lon`.
pub async fn spara_anstalld(db: &Db, ctx: &ForetagCtx, u: &SparaAnstalld) -> Result<EgenAnstalld> {
    if u.namn.trim().is_empty() {
        return Err(Fel::regel("Ange namn på den anställda"));
    }
    if u.manadslon_ore.raw() < 0 {
        return Err(Fel::regel("Månadslönen kan inte vara negativ"));
    }
    if u.skatteavdrag_ore.raw() < 0 || u.skatteavdrag_ore > u.manadslon_ore {
        return Err(Fel::regel("Skatteavdraget måste vara mellan 0 kr och månadslönen"));
    }
    let fodelsedatum = u.fodelsedatum.format("%Y-%m-%d").to_string();

    let mut tx = db.begin_handelse(ctx, "spara_egen_anstalld").await?;
    kontrollera_ab_och_plugin(&mut tx, ctx.id()).await?;

    let befintlig: Option<EgenAnstalld> =
        sqlx::query_as("SELECT * FROM egen_anstalld WHERE foretag_id = ?")
            .bind(ctx.id())
            .fetch_optional(&mut *tx)
            .await?;

    if let Some(b) = befintlig {
        if u.ny_person {
            return Err(Fel::regel(
                "Grundbok klarar bara lön till en anställd. För flera anställda, använd lönepluginet grundbok_lon.",
            ));
        }
        let byter_person = b.namn.trim() != u.namn.trim() || b.fodelsedatum != fodelsedatum;
        if byter_person {
            let (har_loner,): (bool,) = sqlx::query_as(
                "SELECT EXISTS (SELECT 1 FROM egen_loneutbetalning WHERE foretag_id = ?)",
            )
            .bind(ctx.id())
            .fetch_one(&mut *tx)
            .await?;
            if har_loner {
                return Err(Fel::regel(
                    "Det finns redan löneutbetalningar bokförda för en anställd. Grundbok klarar bara en anställd – använd lönepluginet grundbok_lon för flera anställda.",
                ));
            }
        }
        sqlx::query(
            "UPDATE egen_anstalld SET namn = ?, fodelsedatum = ?, manadslon_ore = ?, skatteavdrag_ore = ? WHERE id = ?",
        )
        .bind(u.namn.trim())
        .bind(&fodelsedatum)
        .bind(u.manadslon_ore.raw())
        .bind(u.skatteavdrag_ore.raw())
        .bind(b.id)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query(
            "INSERT INTO egen_anstalld (foretag_id, namn, fodelsedatum, manadslon_ore, skatteavdrag_ore) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(ctx.id())
        .bind(u.namn.trim())
        .bind(&fodelsedatum)
        .bind(u.manadslon_ore.raw())
        .bind(u.skatteavdrag_ore.raw())
        .execute(&mut *tx)
        .await?;
    }

    let rad: EgenAnstalld = sqlx::query_as("SELECT * FROM egen_anstalld WHERE foretag_id = ?")
        .bind(ctx.id())
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(rad)
}

struct ForbereddLon {
    anstalld_id: i64,
    brutto_ore: Ore,
    skatt_ore: Ore,
    netto_ore: Ore,
    avgift_ore: Ore,
    avgift_text: String,
    bankkonto: u16,
    ver: NyVerifikation,
}

async fn forbered_lon(conn: &mut SqliteConnection, ctx: &ForetagCtx, b: &BokforLon) -> Result<ForbereddLon> {
    kontrollera_ab_och_plugin(conn, ctx.id()).await?;
    if !(1..=12).contains(&b.manad) {
        return Err(Fel::regel("Ogiltig månad (1–12)"));
    }
    if b.utbetalningsdag.year() != b.ar || b.utbetalningsdag.month() != b.manad {
        return Err(Fel::regel(format!(
            "Utbetalningsdagen ({}) måste ligga i den valda månaden ({}-{:02})",
            b.utbetalningsdag, b.ar, b.manad
        )));
    }
    let anstalld: EgenAnstalld = sqlx::query_as("SELECT * FROM egen_anstalld WHERE foretag_id = ?")
        .bind(ctx.id())
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| Fel::regel("Ange först uppgifter om den anställda (namn och födelsedatum)"))?;

    let (redan_bokford,): (bool,) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM egen_loneutbetalning e \
                        WHERE e.foretag_id = ? AND e.ar = ? AND e.manad = ? \
                          AND NOT EXISTS (SELECT 1 FROM verifikation r WHERE r.rattar_id = e.verifikation_id))",
    )
    .bind(ctx.id())
    .bind(b.ar)
    .bind(i64::from(b.manad))
    .fetch_one(&mut *conn)
    .await?;
    if redan_bokford {
        return Err(Fel::konflikt(format!(
            "Lön för {}-{:02} är redan bokförd. Rätta den tidigare verifikationen först om du vill bokföra månaden igen.",
            b.ar, b.manad
        )));
    }

    let brutto_ore = b.brutto_ore.unwrap_or(Ore(anstalld.manadslon_ore));
    let skatt_ore = b.skatt_ore.unwrap_or(Ore(anstalld.skatteavdrag_ore));
    if brutto_ore.raw() <= 0 {
        return Err(Fel::regel("Bruttolönen måste vara större än noll"));
    }
    if skatt_ore.raw() < 0 || skatt_ore > brutto_ore {
        return Err(Fel::regel("Skatteavdraget måste vara mellan 0 kr och bruttolönen"));
    }
    let netto_ore = brutto_ore - skatt_ore;

    let fodd = NaiveDate::parse_from_str(&anstalld.fodelsedatum, "%Y-%m-%d")
        .map_err(|_| Fel::regel("Ogiltigt födelsedatum på den anställda"))?;
    let (avgift_ore, avgift_text) = berakna_arbetsgivaravgift(b.ar, b.manad, fodd.year(), brutto_ore)?;

    let bankkonto = b.bankkonto.unwrap_or(kontoplan::BANK);
    if !(1900..=1999).contains(&bankkonto) {
        return Err(Fel::regel("Välj ett bank- eller kassakonto (1900–1999)"));
    }

    let mut rader = vec![NyRad { konto: KONTO_LON_LEDARE, ore: brutto_ore }];
    if !skatt_ore.is_zero() {
        rader.push(NyRad { konto: KONTO_PERSONALSKATT, ore: -skatt_ore });
    }
    if !netto_ore.is_zero() {
        rader.push(NyRad { konto: bankkonto, ore: -netto_ore });
    }
    if !avgift_ore.is_zero() {
        rader.push(NyRad { konto: KONTO_SOCIALA_KOSTNAD, ore: avgift_ore });
        rader.push(NyRad { konto: KONTO_SOCIALA_SKULD, ore: -avgift_ore });
    }

    Ok(ForbereddLon {
        anstalld_id: anstalld.id,
        brutto_ore,
        skatt_ore,
        netto_ore,
        avgift_ore,
        avgift_text,
        bankkonto,
        ver: NyVerifikation {
            datum: b.utbetalningsdag,
            text: format!("Lön {}-{:02}, {}", b.ar, b.manad, anstalld.namn),
            motpart: anstalld.namn,
            hanvisning: format!("Lön {}-{:02}", b.ar, b.manad),
            kalla: "manuell".to_string(),
            rader,
            rattar_id: None,
            i_last_period: false,
        },
    })
}

/// Provkör månadens lön utan att spara något.
pub async fn provkor_egen_lon(db: &Db, ctx: &ForetagCtx, b: &BokforLon) -> Result<ProvkorResultat> {
    let f = {
        let mut conn = db.pool().acquire().await?;
        forbered_lon(&mut conn, ctx, b).await?
    };
    tjanst::provkor(db, ctx, &f.ver).await
}

/// Bokför månadens egen lön på utbetalningsdagen.
pub async fn bokfor_egen_lon(
    db: &Db,
    ctx: &ForetagCtx,
    b: &BokforLon,
) -> Result<(EgenLoneutbetalning, VerifikationMedRader)> {
    let konton = foretag::alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "bokfor_egen_lon").await?;
    let f = forbered_lon(&mut tx, ctx, b).await?;
    let ver = tjanst::bokfor_tx(&mut tx, &konton, ctx, &f.ver).await?;
    let res = sqlx::query(
        "INSERT INTO egen_loneutbetalning \
         (foretag_id, anstalld_id, ar, manad, utbetalningsdag, brutto_ore, skatt_ore, netto_ore, \
          arbetsgivaravgift_ore, avgift_text, bankkonto_id, verifikation_id, skapad_av_id) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(ctx.id())
    .bind(f.anstalld_id)
    .bind(b.ar)
    .bind(i64::from(b.manad))
    .bind(b.utbetalningsdag.format("%Y-%m-%d").to_string())
    .bind(f.brutto_ore.raw())
    .bind(f.skatt_ore.raw())
    .bind(f.netto_ore.raw())
    .bind(f.avgift_ore.raw())
    .bind(&f.avgift_text)
    .bind(i64::from(f.bankkonto))
    .bind(ver.verifikation.id)
    .bind(ctx.actor.user_id)
    .execute(&mut *tx)
    .await?;
    let post: EgenLoneutbetalning = sqlx::query_as("SELECT * FROM egen_loneutbetalning WHERE id = ?")
        .bind(res.last_insert_rowid())
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok((post, ver))
}

async fn forbered_loneskatt(
    conn: &mut SqliteConnection,
    ctx: &ForetagCtx,
    loneutbetalning_id: i64,
    datum: NaiveDate,
) -> Result<NyVerifikation> {
    kontrollera_ab_och_plugin(conn, ctx.id()).await?;
    let post: EgenLoneutbetalning =
        sqlx::query_as("SELECT * FROM egen_loneutbetalning WHERE id = ? AND foretag_id = ?")
            .bind(loneutbetalning_id)
            .bind(ctx.id())
            .fetch_optional(&mut *conn)
            .await?
            .ok_or_else(|| Fel::saknas("Löneutbetalningen finns inte"))?;

    let (lon_rattad,): (bool,) =
        sqlx::query_as("SELECT EXISTS (SELECT 1 FROM verifikation WHERE rattar_id = ?)")
            .bind(post.verifikation_id)
            .fetch_one(&mut *conn)
            .await?;
    if lon_rattad {
        return Err(Fel::regel("Löneutbetalningen är rättad och kan inte föras över till skattekontot"));
    }

    if let Some(skatt_vid) = post.skatt_verifikation_id {
        let (skatt_rattad,): (bool,) =
            sqlx::query_as("SELECT EXISTS (SELECT 1 FROM verifikation WHERE rattar_id = ?)")
                .bind(skatt_vid)
                .fetch_one(&mut *conn)
                .await?;
        if !skatt_rattad {
            return Err(Fel::konflikt("Månadens personalskatt och arbetsgivaravgift är redan överförda till 1630"));
        }
    }

    let skatt = Ore(post.skatt_ore);
    let avgift = Ore(post.arbetsgivaravgift_ore);
    let summa = skatt + avgift;
    if summa.is_zero() {
        return Err(Fel::regel("Det finns varken personalskatt eller arbetsgivaravgift att föra över"));
    }

    let mut rader = Vec::new();
    if !skatt.is_zero() {
        rader.push(NyRad { konto: KONTO_PERSONALSKATT, ore: skatt });
    }
    if !avgift.is_zero() {
        rader.push(NyRad { konto: KONTO_SOCIALA_SKULD, ore: avgift });
    }
    rader.push(NyRad { konto: kontoplan::SKATTEKONTO, ore: -summa });

    Ok(NyVerifikation {
        datum,
        text: format!("Arbetsgivardeklaration {}-{:02} till skattekonto", post.ar, post.manad),
        motpart: "Skatteverket".to_string(),
        hanvisning: format!("AGI {}-{:02}", post.ar, post.manad),
        kalla: "manuell".to_string(),
        rader,
        rattar_id: None,
        i_last_period: false,
    })
}

/// Provkör överföring av månadens 2710 och 2731 till skattekontot 1630.
pub async fn provkor_loneskatt(
    db: &Db,
    ctx: &ForetagCtx,
    loneutbetalning_id: i64,
    datum: NaiveDate,
) -> Result<ProvkorResultat> {
    let ver = {
        let mut conn = db.pool().acquire().await?;
        forbered_loneskatt(&mut conn, ctx, loneutbetalning_id, datum).await?
    };
    tjanst::provkor(db, ctx, &ver).await
}

/// För över månadens 2710 och 2731 till skattekontot 1630.
pub async fn bokfor_loneskatt(
    db: &Db,
    ctx: &ForetagCtx,
    loneutbetalning_id: i64,
    datum: NaiveDate,
) -> Result<VerifikationMedRader> {
    let konton = foretag::alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "bokfor_loneskatt").await?;
    let ny = forbered_loneskatt(&mut tx, ctx, loneutbetalning_id, datum).await?;
    let ver = tjanst::bokfor_tx(&mut tx, &konton, ctx, &ny).await?;
    sqlx::query("UPDATE egen_loneutbetalning SET skatt_verifikation_id = ? WHERE id = ? AND foretag_id = ?")
        .bind(ver.verifikation.id)
        .bind(loneutbetalning_id)
        .bind(ctx.id())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(ver)
}

/// Hämtar anställd, lönehistorik och AGI-underlag per månad.
pub async fn oversikt(db: &Db, foretag_id: i64) -> Result<EgenLonOversikt> {
    let mut conn = db.pool().acquire().await?;
    let plugin_aktivt = loneplugin_aktivt(&mut conn, foretag_id).await?;
    let anstalld: Option<EgenAnstalld> =
        sqlx::query_as("SELECT * FROM egen_anstalld WHERE foretag_id = ?")
            .bind(foretag_id)
            .fetch_optional(&mut *conn)
            .await?;

    let rader: Vec<EgenLoneutbetalning> = sqlx::query_as(
        "SELECT * FROM egen_loneutbetalning WHERE foretag_id = ? ORDER BY ar DESC, manad DESC, id DESC",
    )
    .bind(foretag_id)
    .fetch_all(&mut *conn)
    .await?;

    let mut utbetalningar = Vec::with_capacity(rader.len());
    let mut agi = Vec::new();
    for u in rader {
        let (rattad,): (bool,) =
            sqlx::query_as("SELECT EXISTS (SELECT 1 FROM verifikation WHERE rattar_id = ?)")
                .bind(u.verifikation_id)
                .fetch_one(&mut *conn)
                .await?;
        let skatt_rattad = if let Some(sv) = u.skatt_verifikation_id {
            let (r,): (bool,) =
                sqlx::query_as("SELECT EXISTS (SELECT 1 FROM verifikation WHERE rattar_id = ?)")
                    .bind(sv)
                    .fetch_one(&mut *conn)
                    .await?;
            r
        } else {
            false
        };
        if !rattad {
            let manad = u.manad as u32;
            let ruta_011 = u.brutto_ore / 100;
            let ruta_001 = u.skatt_ore / 100;
            let ruta_487 = u.arbetsgivaravgift_ore / 100;
            let ruta_497 = ruta_001;
            agi.push(AgiManad {
                utbetalning_id: u.id,
                ar: u.ar,
                manad,
                sista_dag: agi_sista_dag(u.ar, manad).format("%Y-%m-%d").to_string(),
                ruta_011_kr: ruta_011,
                ruta_001_kr: ruta_001,
                ruta_487_kr: ruta_487,
                ruta_497_kr: ruta_497,
                summa_att_betala_kr: ruta_487 + ruta_497,
                skatt_verifikation_id: if skatt_rattad { None } else { u.skatt_verifikation_id },
            });
        }
        utbetalningar.push(EgenLonPost { utbetalning: u, rattad, skatt_rattad });
    }

    Ok(EgenLonOversikt {
        anstalld,
        utbetalningar,
        agi,
        loneplugin_aktivt: plugin_aktivt,
    })
}

/// Hämtar underlag för lönebesked (inklusive ackumulerade belopp för kalenderåret).
pub async fn hamta_lonebesked(db: &Db, foretag_id: i64, utbetalning_id: i64) -> Result<Lonebesked> {
    let f = foretag::hamta_foretag(db, foretag_id).await?;
    let u: EgenLoneutbetalning =
        sqlx::query_as("SELECT * FROM egen_loneutbetalning WHERE id = ? AND foretag_id = ?")
            .bind(utbetalning_id)
            .bind(foretag_id)
            .fetch_optional(db.pool())
            .await?
            .ok_or_else(|| Fel::saknas("Löneutbetalningen finns inte"))?;
    let a: EgenAnstalld = sqlx::query_as("SELECT * FROM egen_anstalld WHERE id = ?")
        .bind(u.anstalld_id)
        .fetch_one(db.pool())
        .await?;

    let (ack_b, ack_s, ack_n): (i64, i64, i64) = sqlx::query_as(
        "SELECT COALESCE(SUM(e.brutto_ore), 0), COALESCE(SUM(e.skatt_ore), 0), COALESCE(SUM(e.netto_ore), 0) \
         FROM egen_loneutbetalning e \
         WHERE e.foretag_id = ? AND e.ar = ? AND e.manad <= ? \
           AND NOT EXISTS (SELECT 1 FROM verifikation r WHERE r.rattar_id = e.verifikation_id)",
    )
    .bind(foretag_id)
    .bind(u.ar)
    .bind(u.manad)
    .fetch_one(db.pool())
    .await?;

    Ok(Lonebesked {
        foretag: f.namn,
        orgnr: f.orgnr,
        anstalld_namn: a.namn,
        fodelsedatum: a.fodelsedatum,
        ar: u.ar,
        manad: u.manad as u32,
        utbetalningsdag: u.utbetalningsdag,
        brutto_ore: Ore(u.brutto_ore),
        skatt_ore: Ore(u.skatt_ore),
        netto_ore: Ore(u.netto_ore),
        arbetsgivaravgift_ore: Ore(u.arbetsgivaravgift_ore),
        avgift_text: u.avgift_text,
        ack_brutto_ore: Ore(ack_b),
        ack_skatt_ore: Ore(ack_s),
        ack_netto_ore: Ore(ack_n),
    })
}
