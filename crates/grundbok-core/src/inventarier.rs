//! Inventarier och årlig avskrivning för enskild firma (IL 18 kap. 4, 5, 13 och 17 §§).

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqliteConnection};

use crate::ctx::ForetagCtx;
use crate::db::{Db, SkrivTx};
use crate::foretag::{Foretag, Rakenskapsar};
use crate::tjanst::{self, NyRad, NyVerifikation, VerifikationMedRader, INTERN};
use crate::types::{Bolagsform, Fel, Ore, Result};

/// Prisbasbelopp i hela kronor (uppdatera varje höst).
pub const PRISBASBELOPP: &[(i32, i64)] = &[
    (2019, 46_500),
    (2020, 47_300),
    (2021, 47_600),
    (2022, 48_300),
    (2023, 52_500),
    (2024, 57_300),
    (2025, 58_800),
    (2026, 59_200),
    (2027, 59_600),
];

pub const INVENTARIE_KONTON: &[u16] = &[1220, 1240, 1250];
pub const ACKUMULERAT: u16 = 1229;
pub const KOSTNAD: u16 = 7832;
pub const OMFORING: u16 = 3970;

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Inventarie {
    pub id: i64,
    pub foretag_id: i64,
    pub namn: String,
    pub konto_id: i64,
    pub anskaffad: String,
    pub anskaffning_ore: i64,
    pub underlag_id: Option<i64>,
    pub avgang: String,
    pub avgang_datum: Option<String>,
    pub ersattning_ore: i64,
    pub avgang_ver_id: Option<i64>,
    pub anteckning: String,
    pub anvandningstid: Option<i64>,
    pub avskrivningar: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AvskrivningsMetod {
    pub kod: String,
    pub text: String,
    pub belopp: Ore,
    pub varde: Ore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AvskrivningsUnderlag {
    pub ib: Ore,
    pub kopt: Ore,
    pub salt: Ore,
    pub samma_ar: Ore,
    pub underlag: Ore,
    pub fore: Ore,
    pub metoder: Vec<AvskrivningsMetod>,
    pub bokford: Ore,
    pub skillnad: Ore,
    pub saknas: Ore,
    pub forsta: bool,
    pub manader: i32,
    pub grans: Ore,
    pub kant_ar: bool,
}

/// Halvt prisbasbelopp i ören för angivet kalenderår (närmaste kända om året saknas).
pub fn halvt_prisbasbelopp(ar: i32) -> Ore {
    let (_, pbb) = PRISBASBELOPP
        .iter()
        .min_by_key(|(a, _)| (a - ar).abs())
        .copied()
        .unwrap_or((2026, 59_200));
    Ore(pbb * 50)
}

pub fn kant_ar(ar: i32) -> bool {
    PRISBASBELOPP.iter().any(|(a, _)| *a == ar)
}

/// Varning när ett inköp ligger på fel sida om gränsen 0,5 prisbasbelopp.
pub fn koptips(
    total_ore: Ore,
    moms_ore: Ore,
    konto: u16,
    datum: NaiveDate,
    momsregistrerad: bool,
) -> Option<String> {
    if !INVENTARIE_KONTON.contains(&konto) && konto != 5410 {
        return None;
    }
    let netto = if momsregistrerad {
        total_ore - moms_ore
    } else {
        Ore(total_ore.raw() * 4 / 5)
    };
    let grans = halvt_prisbasbelopp(datum.year());
    if konto == 5410 && netto >= grans {
        return Some(format!(
            "Köpet kostar minst {} kr utan moms (ett halvt prisbasbelopp). Håller det längre än tre år ska det skrivas av. Välj då \"Maskin eller inventarie\".",
            grans.kr()
        ));
    }
    if INVENTARIE_KONTON.contains(&konto) && netto.raw() > 0 && netto < grans {
        return Some(format!(
            "Köpet är under {} kr utan moms (ett halvt prisbasbelopp) och får normalt dras av direkt som \"Verktyg och utrustning\".",
            grans.kr()
        ));
    }
    None
}

/// Registrerar ett nytt inventarie i inventarieförteckningen.
#[allow(clippy::too_many_arguments)]
pub async fn skapa_inventarie(
    db: &Db,
    ctx: &ForetagCtx,
    namn: &str,
    konto: u16,
    anskaffad: NaiveDate,
    anskaffning_ore: Ore,
    anvandningstid: Option<u16>,
    anteckning: &str,
) -> Result<Inventarie> {
    skapa_aldre_inventarie(db, ctx, namn, konto, anskaffad, anskaffning_ore, anvandningstid, anteckning, Ore::ZERO).await
}

/// Nyckeln i `avskrivningar` för det som skrevs av innan inventariet lades in. De andra nycklarna är räkenskapsår.
const TIDIGARE: &str = "tidigare";

/// Som [`skapa_inventarie`], för ett inventarie som redan delvis är avskrivet i en tidigare bokföring.
#[allow(clippy::too_many_arguments)]
pub async fn skapa_aldre_inventarie(
    db: &Db,
    ctx: &ForetagCtx,
    namn: &str,
    konto: u16,
    anskaffad: NaiveDate,
    anskaffning_ore: Ore,
    anvandningstid: Option<u16>,
    anteckning: &str,
    avskrivet_ore: Ore,
) -> Result<Inventarie> {
    skapa_inventarie_med_underlag(
        db,
        ctx,
        namn,
        konto,
        anskaffad,
        anskaffning_ore,
        anvandningstid,
        anteckning,
        avskrivet_ore,
        None,
    )
    .await
}

async fn koppla_underlag_till_inventarie(
    tx: &mut SkrivTx<'_>,
    ctx: &ForetagCtx,
    underlag_id: i64,
) -> Result<()> {
    let u = crate::underlag::hamta_underlag(tx, ctx, underlag_id).await?;
    if u.status != "bokford" && u.status != "bilaga" {
        crate::underlag::markera_bilaga_tx(tx, ctx, u.id, None).await?;
    }
    Ok(())
}

/// Registrerar ett inventarie och kopplar valfritt en faktura/ett underlag till det.
/// Ett obokfört underlag får statusen `bilaga` så att det inte bokförs två gånger.
#[allow(clippy::too_many_arguments)]
pub async fn skapa_inventarie_med_underlag(
    db: &Db,
    ctx: &ForetagCtx,
    namn: &str,
    konto: u16,
    anskaffad: NaiveDate,
    anskaffning_ore: Ore,
    anvandningstid: Option<u16>,
    anteckning: &str,
    avskrivet_ore: Ore,
    underlag_id: Option<i64>,
) -> Result<Inventarie> {
    if namn.trim().is_empty() {
        return Err(Fel::regel("Ange inventariets namn"));
    }
    if !INVENTARIE_KONTON.contains(&konto) {
        return Err(Fel::regel("Välj ett inventariekonto (1220, 1240 eller 1250)"));
    }
    if anskaffning_ore.raw() <= 0 {
        return Err(Fel::regel("Anskaffningsvärdet måste vara större än noll"));
    }
    if avskrivet_ore.raw() < 0 || avskrivet_ore > anskaffning_ore {
        return Err(Fel::regel("Redan avskrivet belopp ska vara mellan noll och anskaffningsvärdet"));
    }
    let mut tx = db.begin_handelse(ctx, "skapa_inventarie").await?;
    let mut avskrivningar = std::collections::BTreeMap::new();
    if !avskrivet_ore.is_zero() {
        if !bolagsform(&mut tx, ctx.id()).await?.juridisk() {
            return Err(Fel::regel(
                "En enskild firma skriver av inventarierna gemensamt. Ange det som är kvar att skriva av i den ingående balansen i stället.",
            ));
        }
        avskrivningar.insert(TIDIGARE, avskrivet_ore.raw());
    }
    if let Some(uid) = underlag_id {
        koppla_underlag_till_inventarie(&mut tx, ctx, uid).await?;
    }
    let res = sqlx::query(
        "INSERT INTO inventarie (foretag_id, namn, konto_id, anskaffad, anskaffning_ore, underlag_id, anvandningstid, anteckning, avskrivningar) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(ctx.id())
    .bind(namn.trim())
    .bind(i64::from(konto))
    .bind(anskaffad.format("%Y-%m-%d").to_string())
    .bind(anskaffning_ore.raw())
    .bind(underlag_id)
    .bind(anvandningstid.map(i64::from))
    .bind(anteckning.trim())
    .bind(serde_json::to_string(&avskrivningar)?)
    .execute(&mut *tx)
    .await?;
    let inv: Inventarie = sqlx::query_as("SELECT * FROM inventarie WHERE id = ?")
        .bind(res.last_insert_rowid())
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(inv)
}

async fn bolagsform(conn: &mut SqliteConnection, foretag_id: i64) -> Result<Bolagsform> {
    let (form,): (String,) =
        sqlx::query_as("SELECT form FROM foretag WHERE id = ?").bind(foretag_id).fetch_one(conn).await?;
    Bolagsform::parse(&form)
}

async fn hamta(conn: &mut SqliteConnection, foretag_id: i64, inventarie_id: i64) -> Result<Inventarie> {
    sqlx::query_as("SELECT * FROM inventarie WHERE id = ? AND foretag_id = ?")
        .bind(inventarie_id)
        .bind(foretag_id)
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| Fel::saknas("Inventarien finns inte"))
}

fn deserialize_valfri_koppling<'de, D>(deserializer: D) -> std::result::Result<Option<Option<i64>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<i64>::deserialize(deserializer).map(Some)
}

/// Ändringar av ett inventarie. Det som är `None` behålls.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UppdateraInventarie {
    pub namn: Option<String>,
    pub anteckning: Option<String>,
    /// Användningstid i år. Gäller avskrivningar som bokförs från och med nu.
    pub anvandningstid: Option<u16>,
    /// Kopplat underlag (faktura/kvitto). Utelämnat fält behåller nuvarande, `null` tar bort kopplingen.
    #[serde(default, deserialize_with = "deserialize_valfri_koppling")]
    pub underlag_id: Option<Option<i64>>,
}

/// Ändrar namn, anteckning, användningstid eller kopplat underlag. Avskrivningar som redan är bokförda ändras inte.
pub async fn uppdatera_inventarie(
    db: &Db,
    ctx: &ForetagCtx,
    inventarie_id: i64,
    andring: &UppdateraInventarie,
) -> Result<Inventarie> {
    if andring.namn.as_deref().is_some_and(|n| n.trim().is_empty()) {
        return Err(Fel::regel("Ange inventariets namn"));
    }
    if andring.anvandningstid == Some(0) {
        return Err(Fel::regel("Användningstiden måste vara minst ett år"));
    }
    let mut tx = db.begin_handelse(ctx, "uppdatera_inventarie").await?;
    let fore = hamta(&mut tx, ctx.id(), inventarie_id).await?;
    let nytt_underlag_id = match andring.underlag_id {
        Some(Some(uid)) => {
            koppla_underlag_till_inventarie(&mut tx, ctx, uid).await?;
            Some(uid)
        }
        Some(None) => None,
        None => fore.underlag_id,
    };
    sqlx::query("UPDATE inventarie SET namn = ?, anteckning = ?, anvandningstid = ?, underlag_id = ? WHERE id = ?")
        .bind(andring.namn.as_deref().map_or(fore.namn.as_str(), str::trim))
        .bind(andring.anteckning.as_deref().map_or(fore.anteckning.as_str(), str::trim))
        .bind(andring.anvandningstid.map(i64::from).or(fore.anvandningstid))
        .bind(nytt_underlag_id)
        .bind(fore.id)
        .execute(&mut *tx)
        .await?;
    let uppd = hamta(&mut tx, ctx.id(), inventarie_id).await?;
    tx.commit().await?;
    Ok(uppd)
}

/// Tar bort ett inventarie som lagts in av misstag. Nekas om en avskrivning har bokförts medan det fanns i
/// förteckningen, eftersom det då ingår i beräkningen.
pub async fn ta_bort_inventarie(db: &Db, ctx: &ForetagCtx, inventarie_id: i64) -> Result<()> {
    let mut tx = db.begin_handelse(ctx, "ta_bort_inventarie").await?;
    let inv = hamta(&mut tx, ctx.id(), inventarie_id).await?;
    if !inv.avgang.is_empty() {
        return Err(Fel::konflikt("Inventarien är såld eller utrangerad. Ångra det först."));
    }
    // Finns inte tillägget kvar i loggen räknas alla avskrivningar
    let (avskriven,): (bool,) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM verifikation v JOIN rakenskapsar a ON a.id = v.ar_id \
         WHERE a.foretag_id = ?1 AND v.kalla = 'avskrivning' AND a.slut >= ?2 \
           AND NOT EXISTS (SELECT 1 FROM verifikation x WHERE x.rattar_id = v.id AND x.ar_id = v.ar_id) \
           AND v.skapad >= COALESCE((SELECT MAX(tid) FROM andring \
                                     WHERE foretag_id = ?1 AND slag = 'Inventarie' AND objekt = ?3 AND handling = 'ny'), ''))",
    )
    .bind(ctx.id())
    .bind(&inv.anskaffad)
    .bind(inv.id)
    .fetch_one(&mut *tx)
    .await?;
    if avskriven {
        return Err(Fel::konflikt("Inventarien ingår i en bokförd avskrivning. Ångra avskrivningen först."));
    }
    sqlx::query("DELETE FROM inventarie WHERE id = ?").bind(inv.id).execute(&mut *tx).await?;
    tx.commit().await
}

/// En enskild firma får välja att inte skriva av ett år. Då hindrar det inte årsavslutet.
pub async fn valj_utan_avskrivning(db: &Db, ctx: &ForetagCtx, ar_id: i64, utan: bool) -> Result<Rakenskapsar> {
    let mut tx = db.begin_handelse(ctx, "valj_utan_avskrivning").await?;
    let ar: Rakenskapsar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ? AND foretag_id = ?")
        .bind(ar_id)
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Räkenskapsåret finns inte"))?;
    if utan && bolagsform(&mut tx, ctx.id()).await?.juridisk() {
        return Err(Fel::regel("Bara en enskild firma kan avstå från årets avskrivning. Bolag skriver av enligt plan."));
    }
    krav_fore_avskrivning(&mut tx, &ar).await?;
    sqlx::query("UPDATE rakenskapsar SET utan_avskrivning = ? WHERE id = ?")
        .bind(utan)
        .bind(ar.id)
        .execute(&mut *tx)
        .await?;
    let ar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?").bind(ar.id).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(ar)
}

/// Vänder årets avskrivning på årets sista dag, så att den kan bokföras om med en annan metod.
pub async fn angra_avskrivning(db: &Db, ctx: &ForetagCtx, ar_id: i64) -> Result<VerifikationMedRader> {
    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "angra_avskrivning").await?;
    let (ver_id, slut): (i64, NaiveDate) = sqlx::query_as(
        "SELECT v.id, a.slut FROM verifikation v JOIN rakenskapsar a ON a.id = v.ar_id \
         WHERE a.id = ? AND a.foretag_id = ? AND v.kalla = 'avskrivning' \
           AND NOT EXISTS (SELECT 1 FROM verifikation x WHERE x.rattar_id = v.id AND x.ar_id = v.ar_id) \
         ORDER BY v.id DESC LIMIT 1",
    )
    .bind(ar_id)
    .bind(ctx.id())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| Fel::saknas("Det finns ingen bokförd avskrivning för året"))?;
    let (vandning, _) = tjanst::ratta_tx(&mut tx, &konton, ctx, ver_id, Some(slut), None, None).await?;
    tx.commit().await?;
    Ok(vandning)
}

/// När årets avskrivning vänds är inventarierna inte avskrivna det året. Anropas av `tjanst::ratta_tx()`.
pub(crate) async fn glom_avskrivning(tx: &mut SkrivTx<'_>, ar: &Rakenskapsar, datum: NaiveDate) -> Result<()> {
    if datum > ar.slut_date()? {
        return Ok(());
    }
    let nyckel = format!("$.\"{}\"", ar.id);
    sqlx::query(
        "UPDATE inventarie SET avskrivningar = json_remove(avskrivningar, ?1) \
         WHERE foretag_id = ?2 AND json_type(avskrivningar, ?1) IS NOT NULL",
    )
    .bind(nyckel)
    .bind(ar.foretag_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(crate) fn summa_12xx(saldon: &std::collections::BTreeMap<u16, Ore>) -> Ore {
    saldon
        .iter()
        .filter(|(&k, _)| (1200..=1299).contains(&k))
        .map(|(_, &v)| v)
        .sum()
}

/// Årets redan bokförda avskrivning i ören (positivt = kostnad, negativt = intäkt).
pub async fn bokford_avskrivning(db: &Db, ar_id: i64) -> Result<Ore> {
    let mut conn = db.pool().acquire().await?;
    bokford_avskrivning_fran(&mut conn, ar_id).await
}

/// Verifikationen med årets avskrivning. En avskrivning som rättats bort räknas inte.
pub async fn arets_avskrivning(conn: &mut SqliteConnection, ar_id: i64) -> Result<Option<i64>> {
    let rad: Option<(i64,)> = sqlx::query_as(
        "SELECT v.id FROM verifikation v \
         WHERE v.ar_id = ? AND v.kalla = 'avskrivning' \
           AND NOT EXISTS (SELECT 1 FROM verifikation x WHERE x.rattar_id = v.id AND x.ar_id = v.ar_id) \
         ORDER BY v.id DESC LIMIT 1",
    )
    .bind(ar_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(rad.map(|(id,)| id))
}

pub(crate) async fn avskrivning_ar_bokford(conn: &mut SqliteConnection, ar_id: i64) -> Result<bool> {
    Ok(arets_avskrivning(conn, ar_id).await?.is_some())
}

async fn bokford_avskrivning_fran(conn: &mut SqliteConnection, ar_id: i64) -> Result<Ore> {
    let row: (Option<i64>,) = sqlx::query_as(
        "SELECT SUM(r.ore) FROM verifikationrad r \
         JOIN verifikation v ON v.id = r.verifikation_id \
         WHERE v.ar_id = ? AND v.kalla = 'avskrivning' AND r.konto_id BETWEEN 1200 AND 1299 \
           AND NOT EXISTS (SELECT 1 FROM verifikation x WHERE x.rattar_id = v.id AND x.ar_id = v.ar_id)",
    )
    .bind(ar_id)
    .fetch_one(&mut *conn)
    .await?;
    Ok(Ore(-row.0.unwrap_or(0)))
}

async fn berakna_fran(
    conn: &mut SqliteConnection,
    ar: &Rakenskapsar,
    ib: Ore,
    forsta: bool,
    manader_in: i32,
) -> Result<AvskrivningsUnderlag> {
    let manader = if forsta { manader_in.clamp(1, 18) } else { 12 };
    let ar_start = ar.start_date()?;
    let ar_slut = ar.slut_date()?;

    let ror_utan_avskr: std::collections::BTreeMap<u16, Ore> = {
        let rows: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT r.konto_id, SUM(r.ore) FROM verifikationrad r \
             JOIN verifikation v ON v.id = r.verifikation_id \
             WHERE v.ar_id = ? AND v.kalla <> 'avskrivning' \
               AND NOT EXISTS (SELECT 1 FROM verifikation a \
                               WHERE a.id = v.rattar_id AND a.ar_id = v.ar_id AND a.kalla = 'avskrivning') \
             GROUP BY r.konto_id",
        )
        .bind(ar.id)
        .fetch_all(&mut *conn)
        .await?;
        rows.into_iter().map(|(k, s)| (k as u16, Ore(s))).collect()
    };
    let fore = ib + summa_12xx(&ror_utan_avskr);

    let alla: Vec<Inventarie> = sqlx::query_as(
        "SELECT * FROM inventarie WHERE foretag_id = ? AND anskaffad <= ? ORDER BY anskaffad, id",
    )
    .bind(ar.foretag_id)
    .bind(&ar.slut)
    .fetch_all(&mut *conn)
    .await?;

    let mut kvar = Vec::new();
    let mut bort = Vec::new();
    let mut finns_vid_start: i64 = 0;

    for inv in &alla {
        let ansk = NaiveDate::parse_from_str(&inv.anskaffad, "%Y-%m-%d").unwrap_or(ar_start);
        let avg_d = inv
            .avgang_datum
            .as_deref()
            .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());
        if ansk < ar_start && !avg_d.is_some_and(|d| d < ar_start) {
            finns_vid_start += inv.anskaffning_ore;
        }
        if inv.avgang.is_empty() || avg_d.is_some_and(|d| d > ar_slut) {
            kvar.push((inv, ansk));
        } else if avg_d.is_some_and(|d| d >= ar_start && d <= ar_slut) {
            bort.push((inv, ansk));
        }
    }

    let kopt: i64 = kvar
        .iter()
        .filter(|(_, d)| *d >= ar_start)
        .map(|(i, _)| i.anskaffning_ore)
        .sum();
    let salt: i64 = bort
        .iter()
        .filter(|(_, d)| *d < ar_start)
        .map(|(i, _)| i.ersattning_ore)
        .sum();
    let underlag = ib.raw() + kopt - salt;
    let samma_ar: i64 = bort
        .iter()
        .filter(|(_, d)| *d >= ar_start)
        .map(|(i, _)| i.anskaffning_ore - i.ersattning_ore)
        .sum();
    let grans = halvt_prisbasbelopp(ar_slut.year());
    let saknas = (ib.raw() - finns_vid_start).max(0);

    let mut varden: Vec<(&str, String, i64)> = Vec::new();
    if underlag < 0 {
        varden.push((
            "full",
            "Försäljningen gav mer än inventariernas värde. Mellanskillnaden blir en intäkt".into(),
            0,
        ));
    } else {
        // Huvudregeln: lägsta tillåtna värde = ceil(underlag * (1200 - 30*manader) / 1200)
        let faktor = (1200 - 30 * i64::from(manader)).max(0);
        let huvud_varde = (underlag * faktor + 1199) / 1200;
        varden.push(("huvud", "Huvudregeln, 30 % av underlaget".into(), huvud_varde));

        if saknas == 0 {
            let alt_sum: i64 = kvar
                .iter()
                .map(|(i, d)| {
                    let aldre = (ar_start.year() - d.year()).max(0);
                    let procent = 20 * aldre * 12 + 20 * if aldre == 0 { manader } else { 12 };
                    let kvar_p = (1200 - i64::from(procent)).max(0);
                    i.anskaffning_ore * kvar_p / 1200
                })
                .sum();
            varden.push((
                "alternativ",
                "Alternativregeln, 20 % per år av anskaffningsvärdet".into(),
                underlag.min(alt_sum),
            ));
        }

        if underlag > 0 && underlag <= grans.raw() {
            varden.push((
                "full",
                format!("Hela värdet, eftersom underlaget är högst {} kr", grans.kr()),
                0,
            ));
        }
    }

    let mut metoder: Vec<AvskrivningsMetod> = varden
        .into_iter()
        .map(|(kod, text, varde)| {
            let mut belopp = fore.raw() - varde;
            if varde != 0 && belopp > 0 {
                belopp = (belopp / 100) * 100; // hela kronor nedåt
            }
            AvskrivningsMetod {
                kod: kod.to_string(),
                text,
                belopp: Ore(belopp),
                varde: Ore(fore.raw() - belopp),
            }
        })
        .collect();
    metoder.sort_by_key(|a| std::cmp::Reverse(a.belopp));

    let bokford = bokford_avskrivning_fran(conn, ar.id).await?;
    Ok(AvskrivningsUnderlag {
        ib,
        kopt: Ore(kopt),
        salt: Ore(salt),
        samma_ar: Ore(samma_ar),
        underlag: Ore(underlag),
        fore,
        metoder,
        bokford,
        skillnad: Ore(fore.raw() - (underlag + samma_ar)),
        saknas: Ore(saknas),
        forsta,
        manader,
        grans,
        kant_ar: kant_ar(ar_slut.year()),
    })
}

/// Beräknar avskrivningsalternativ (30 % huvudregel, 20 % alternativregel, full avskrivning under 0,5 PBB) för enskild firma.
pub async fn berakna(db: &Db, ar: &Rakenskapsar, manader_in: i32) -> Result<AvskrivningsUnderlag> {
    let forsta = tjanst::foregaende_ar(db, ar).await?.is_none();
    let ib = summa_12xx(&tjanst::ingaende(db, ar).await?);
    let mut conn = db.pool().acquire().await?;
    berakna_fran(&mut conn, ar, ib, forsta, manader_in).await
}

/// Bokför årets avskrivning för enskild firma utifrån vald metod (`"huvud"`, `"alternativ"` eller `"full"`).
/// Beloppet beräknas av motorn under skrivlås; nekas om avskrivning redan bokförts eller om förteckningen inte stämmer med 12xx.
pub async fn bokfor_avskrivning(
    db: &Db,
    ctx: &ForetagCtx,
    ar: &Rakenskapsar,
    metod: &str,
    manader: i32,
) -> Result<VerifikationMedRader> {
    if !matches!(metod, "huvud" | "alternativ" | "full") {
        return Err(Fel::regel(
            "Ogiltig avskrivningsmetod. Välj 'huvud', 'alternativ' eller 'full'.",
        ));
    }
    let forsta = tjanst::foregaende_ar(db, ar).await?.is_none();
    let ib = summa_12xx(&tjanst::ingaende(db, ar).await?);
    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;

    let mut tx = db.begin_handelse(ctx, "bokfor_avskrivning_ef").await?;
    let underlag = berakna_fran(&mut tx, ar, ib, forsta, manader).await?;

    // Läses om under skrivlåset
    let (utan,): (bool,) =
        sqlx::query_as("SELECT utan_avskrivning FROM rakenskapsar WHERE id = ?").bind(ar.id).fetch_one(&mut *tx).await?;
    if utan {
        return Err(Fel::konflikt("Året är valt utan avskrivning. Ändra det med valj_utan_avskrivning först."));
    }
    if !underlag.bokford.is_zero() {
        return Err(Fel::konflikt("Årets inventarieavskrivning är redan bokförd."));
    }
    if !underlag.skillnad.is_zero() {
        return Err(Fel::regel(format!(
            "Inventarieförteckningen stämmer inte med bokförda 12xx-konton (skiljer {} kr).",
            underlag.skillnad.abs().kr()
        )));
    }
    let vald = underlag
        .metoder
        .iter()
        .find(|m| m.kod == metod)
        .ok_or_else(|| {
            Fel::regel(format!(
                "Avskrivningsmetoden '{metod}' är inte tillgänglig för det här underlaget."
            ))
        })?;
    let belopp = vald.belopp;
    if belopp.is_zero() {
        return Err(Fel::regel("Det finns inget avskrivningsbelopp att bokföra."));
    }

    let motkonto = if belopp.raw() > 0 { KOSTNAD } else { OMFORING };
    let ver = tjanst::bokfor_tx(
        &mut tx,
        &konton,
        ctx,
        &NyVerifikation {
            datum: ar.slut_date()?,
            text: format!("Avskrivning inventarier {}", ar.etikett()),
            motpart: INTERN.to_string(),
            hanvisning: format!("Inventarieavskrivning {} ({metod})", ar.etikett()),
            kalla: "avskrivning".to_string(),
            rader: vec![
                NyRad { konto: motkonto, ore: belopp },
                NyRad { konto: ACKUMULERAT, ore: -belopp },
            ],
            rattar_id: None,
            i_last_period: true,
        },
    )
    .await?;

    tx.commit().await?;
    Ok(ver)
}

/// Försäljning eller utrangering av ett inventarie.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Avyttring {
    /// `sald` eller `utrangerad`.
    pub slag: String,
    pub datum: NaiveDate,
    /// Ersättning utan moms.
    #[serde(default)]
    pub ersattning_ore: Ore,
    #[serde(default)]
    pub moms_ore: Ore,
    /// Kontot som ersättningen kom in på, eller 3970 när försäljningen redan är bokförd som en vanlig försäljning.
    #[serde(default = "standardkonto")]
    pub betalkonto: u16,
    #[serde(default)]
    pub motpart: String,
}

fn standardkonto() -> u16 {
    crate::kontoplan::BANK
}

async fn ar_med_datum(conn: &mut SqliteConnection, foretag_id: i64, datum: &str) -> Result<Option<Rakenskapsar>> {
    Ok(sqlx::query_as("SELECT * FROM rakenskapsar WHERE foretag_id = ?1 AND start <= ?2 AND slut >= ?2 LIMIT 1")
        .bind(foretag_id)
        .bind(datum)
        .fetch_optional(&mut *conn)
        .await?)
}

/// Avskrivningen räknas på inventarierna vid årets slut, så de får inte ändras efter att den bokförts.
async fn krav_fore_avskrivning(conn: &mut SqliteConnection, ar: &Rakenskapsar) -> Result<()> {
    if ar.stangt {
        return Err(Fel::konflikt(format!("Räkenskapsåret {} är avslutat.", ar.etikett())));
    }
    if avskrivning_ar_bokford(&mut *conn, ar.id).await? {
        return Err(Fel::konflikt(format!(
            "Avskrivningen för {} är redan bokförd. Rätta den först.",
            ar.etikett()
        )));
    }
    Ok(())
}

/// Kontrollerar avyttringen och bygger verifikationen. `None` när det inte finns något att bokföra.
async fn forbered_avyttring(
    conn: &mut SqliteConnection,
    ctx: &ForetagCtx,
    inventarie_id: i64,
    a: &Avyttring,
) -> Result<(Inventarie, Option<NyVerifikation>)> {
    let inv: Inventarie = sqlx::query_as("SELECT * FROM inventarie WHERE id = ? AND foretag_id = ?")
        .bind(inventarie_id)
        .bind(ctx.id())
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| Fel::saknas("Inventarien finns inte"))?;
    let foretag: Foretag = sqlx::query_as("SELECT * FROM foretag WHERE id = ?")
        .bind(ctx.id())
        .fetch_one(&mut *conn)
        .await?;

    if !matches!(a.slag.as_str(), "sald" | "utrangerad") {
        return Err(Fel::regel("Välj avgångsslag: 'sald' eller 'utrangerad'."));
    }
    if !inv.avgang.is_empty() {
        return Err(Fel::konflikt("Inventarien är redan registrerad som såld eller utrangerad."));
    }
    let datum = a.datum.format("%Y-%m-%d").to_string();
    if datum < inv.anskaffad {
        return Err(Fel::regel(format!(
            "Avgångsdatum ({datum}) kan inte vara tidigare än anskaffningsdatum ({}).",
            inv.anskaffad
        )));
    }
    if a.datum > crate::types::idag() {
        return Err(Fel::regel("Avgångsdatum kan inte ligga i framtiden."));
    }
    let (ersattning, moms) = (a.ersattning_ore.raw(), a.moms_ore.raw());
    if ersattning < 0 || moms < 0 {
        return Err(Fel::regel("Ersättning och moms kan inte vara negativa."));
    }
    if a.slag == "sald" && ersattning == 0 {
        return Err(Fel::regel("Ange ersättningen utan moms."));
    }
    if a.slag == "utrangerad" && (ersattning > 0 || moms > 0) {
        return Err(Fel::regel("En utrangerad (skrotad) inventarie kan inte ha ersättning eller moms."));
    }
    if moms > 0 && !foretag.momsregistrerad {
        return Err(Fel::regel("Företaget är inte momsregistrerat och kan inte ta ut moms."));
    }
    if moms > ersattning / 4 + 100 {
        return Err(Fel::regel("Momsen kan inte vara mer än 25 % av ersättningen."));
    }
    let redan_bokford = a.betalkonto == OMFORING;
    if redan_bokford && moms > 0 {
        return Err(Fel::regel("Är försäljningen redan bokförd är momsen det också. Ange 0 i moms."));
    }
    if ersattning > 0
        && !redan_bokford
        && (!(1000..=2999).contains(&a.betalkonto) || (1200..=1299).contains(&a.betalkonto))
    {
        return Err(Fel::regel("Välj ett konto som ersättningen kom in på, till exempel 1930."));
    }

    let ar = ar_med_datum(&mut *conn, ctx.id(), &datum).await?;
    if let Some(ar) = &ar {
        krav_fore_avskrivning(&mut *conn, ar).await?;
    }

    let konto = inv.konto_id as u16;
    let mut rader = Vec::new();
    if ersattning > 0 {
        rader.push(NyRad { konto: a.betalkonto, ore: Ore(ersattning + moms) });
        if moms > 0 {
            rader.push(NyRad { konto: 2611, ore: Ore(-moms) });
        }
    }
    if foretag.bolagsform() == Bolagsform::Enskild {
        // Inventarierna skrivs av gemensamt. Ersättningen minskar det gemensamma värdet, och det som är kvar
        // dras av genom årets avskrivning. Någon vinst eller förlust för det enskilda inventariet finns inte.
        if ersattning > 0 {
            rader.push(NyRad { konto, ore: Ore(-ersattning) });
        }
    } else {
        let hist: std::collections::BTreeMap<String, i64> = serde_json::from_str(&inv.avskrivningar)?;
        // Årets avskrivning är inte bokförd (se ovan). Finns den i historiken har den vänts.
        let i_ar = ar.as_ref().map(|a| a.id.to_string());
        let ack = hist.iter().filter(|(ar_id, _)| Some(*ar_id) != i_ar.as_ref()).map(|(_, ore)| ore).sum::<i64>();
        let ack = ack.clamp(0, inv.anskaffning_ore);
        let fore: Option<Rakenskapsar> = sqlx::query_as(
            "SELECT * FROM rakenskapsar WHERE foretag_id = ? AND slut < ? ORDER BY slut DESC LIMIT 1",
        )
        .bind(ctx.id())
        .bind(ar.as_ref().map_or(datum.as_str(), |a| a.start.as_str()))
        .fetch_optional(&mut *conn)
        .await?;
        if let Some(fore) = fore.filter(|f| !f.stangt && inv.anskaffad <= f.slut && ack < inv.anskaffning_ore) {
            if !avskrivning_ar_bokford(&mut *conn, fore.id).await? {
                return Err(Fel::regel(format!(
                    "Bokför avskrivningen för {} först, annars blir vinsten eller förlusten fel.",
                    fore.etikett()
                )));
            }
        }
        if ack > 0 {
            rader.push(NyRad { konto: crate::planenlig::ackumulerat_konto(konto), ore: Ore(ack) });
        }
        rader.push(NyRad { konto, ore: Ore(-inv.anskaffning_ore) });
        let resultat = ersattning - (inv.anskaffning_ore - ack);
        if resultat != 0 {
            let konto = if resultat > 0 {
                crate::kontoplan::AVYTTRINGSVINST
            } else {
                crate::kontoplan::AVYTTRINGSFORLUST
            };
            rader.push(NyRad { konto, ore: Ore(-resultat) });
        }
    }
    if rader.is_empty() {
        return Ok((inv, None));
    }

    let etikett = if a.slag == "sald" { "Försäljning" } else { "Utrangering" };
    let motpart = Some(a.motpart.trim()).filter(|m| !m.is_empty()).unwrap_or(INTERN).to_string();
    let ver = NyVerifikation {
        datum: a.datum,
        text: format!("{etikett} inventarie: {}", inv.namn),
        motpart,
        hanvisning: format!("Inventarie #{} ({})", inv.id, a.slag),
        kalla: "inventarie".to_string(),
        rader,
        rattar_id: None,
        i_last_period: false,
    };
    Ok((inv, Some(ver)))
}

/// Provkör försäljning eller utrangering utan att spara något. `None` när inget skulle bokföras.
pub async fn provkor_avyttra(
    db: &Db,
    ctx: &ForetagCtx,
    inventarie_id: i64,
    avyttring: &Avyttring,
) -> Result<Option<tjanst::ProvkorResultat>> {
    let mut conn = db.pool().acquire().await?;
    let (_, ver) = forbered_avyttring(&mut conn, ctx, inventarie_id, avyttring).await?;
    drop(conn);
    match ver {
        Some(ver) => Ok(Some(tjanst::provkor(db, ctx, &ver).await?)),
        None => Ok(None),
    }
}

/// Registrerar och bokför försäljning eller utrangering av ett inventarie.
pub async fn avyttra(
    db: &Db,
    ctx: &ForetagCtx,
    inventarie_id: i64,
    avyttring: &Avyttring,
) -> Result<(Inventarie, Option<VerifikationMedRader>)> {
    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "avyttra_inventarie").await?;
    let (inv, ver) = forbered_avyttring(&mut tx, ctx, inventarie_id, avyttring).await?;
    let ver = match ver {
        Some(ver) => Some(tjanst::bokfor_tx(&mut tx, &konton, ctx, &ver).await?),
        None => None,
    };
    let datum = avyttring.datum.format("%Y-%m-%d").to_string();
    let ver_id = ver.as_ref().map(|v| v.verifikation.id);
    let uppd =
        satt_avgang(&mut tx, &inv, &avyttring.slag, Some(&datum), avyttring.ersattning_ore.raw(), ver_id).await?;
    tx.commit().await?;
    Ok((uppd, ver))
}

async fn satt_avgang(
    tx: &mut SkrivTx<'_>,
    inv: &Inventarie,
    slag: &str,
    datum: Option<&str>,
    ersattning: i64,
    ver_id: Option<i64>,
) -> Result<Inventarie> {
    sqlx::query(
        "UPDATE inventarie SET avgang = ?, avgang_datum = ?, ersattning_ore = ?, avgang_ver_id = ? WHERE id = ?",
    )
    .bind(slag)
    .bind(datum)
    .bind(ersattning)
    .bind(ver_id)
    .bind(inv.id)
    .execute(&mut **tx)
    .await?;
    let uppd: Inventarie = sqlx::query_as("SELECT * FROM inventarie WHERE id = ?")
        .bind(inv.id)
        .fetch_one(&mut **tx)
        .await?;
    Ok(uppd)
}

/// Ångrar en registrerad försäljning eller utrangering. Finns en verifikation vänds den.
pub async fn angra_avyttring(db: &Db, ctx: &ForetagCtx, inventarie_id: i64) -> Result<Inventarie> {
    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "angra_avyttring").await?;
    let inv: Inventarie = sqlx::query_as("SELECT * FROM inventarie WHERE id = ? AND foretag_id = ?")
        .bind(inventarie_id)
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Inventarien finns inte"))?;
    if inv.avgang.is_empty() {
        return Err(Fel::konflikt("Inventarien är inte såld eller utrangerad."));
    }
    let datum = inv.avgang_datum.clone().unwrap_or_default();
    if let Some(ver_id) = inv.avgang_ver_id {
        let dag = NaiveDate::parse_from_str(&datum, "%Y-%m-%d").map_err(|_| Fel::regel("Ogiltigt avgångsdatum"))?;
        let dag = crate::bokslut::forsta_oppna_dag(&mut tx, ctx.id(), dag).await?;
        tjanst::ratta_tx(&mut tx, &konton, ctx, ver_id, Some(dag), None, None).await?;
    } else {
        if let Some(ar) = ar_med_datum(&mut tx, ctx.id(), &datum).await? {
            krav_fore_avskrivning(&mut tx, &ar).await?;
        }
        satt_avgang(&mut tx, &inv, "", None, 0, None).await?;
    }
    let uppd: Inventarie = sqlx::query_as("SELECT * FROM inventarie WHERE id = ?")
        .bind(inv.id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(uppd)
}

/// När avyttringens verifikation vänds finns inventariet kvar igen. Anropas av `tjanst::ratta_tx()`.
pub(crate) async fn aterstall_vid_rattelse(
    tx: &mut SkrivTx<'_>,
    ctx: &ForetagCtx,
    ver_id: i64,
    datum: NaiveDate,
    ersatts: bool,
) -> Result<()> {
    let inv: Option<Inventarie> = sqlx::query_as("SELECT * FROM inventarie WHERE avgang_ver_id = ? AND foretag_id = ?")
        .bind(ver_id)
        .bind(ctx.id())
        .fetch_optional(&mut **tx)
        .await?;
    let Some(inv) = inv else { return Ok(()) };
    if ersatts {
        return Err(Fel::regel(
            "Verifikationen hör till ett avyttrat inventarie. Ångra avyttringen och registrera den på nytt.",
        ));
    }
    let avgang = inv.avgang_datum.clone().unwrap_or_default();
    if let Some(ar) = ar_med_datum(&mut *tx, ctx.id(), &avgang).await? {
        krav_fore_avskrivning(&mut *tx, &ar).await?;
        if datum > ar.slut_date()? {
            return Err(Fel::regel(format!(
                "Avyttringen måste vändas i samma räkenskapsår ({}). Är årets sista momsperiod låst behöver den återkallas först.",
                ar.etikett()
            )));
        }
    }
    satt_avgang(tx, &inv, "", None, 0, None).await?;
    Ok(())
}
