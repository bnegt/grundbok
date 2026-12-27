//! Inventarier och årlig avskrivning för enskild firma (IL 18 kap. 4, 5, 13 och 17 §§).

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqliteConnection};

use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::foretag::Rakenskapsar;
use crate::tjanst::{self, NyRad, NyVerifikation, VerifikationMedRader, INTERN};
use crate::types::{Fel, Ore, Result};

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
    if namn.trim().is_empty() {
        return Err(Fel::regel("Ange inventariets namn"));
    }
    if !INVENTARIE_KONTON.contains(&konto) {
        return Err(Fel::regel("Välj ett inventariekonto (1220, 1240 eller 1250)"));
    }
    if anskaffning_ore.raw() <= 0 {
        return Err(Fel::regel("Anskaffningsvärdet måste vara större än noll"));
    }
    let res = sqlx::query(
        "INSERT INTO inventarie (foretag_id, namn, konto_id, anskaffad, anskaffning_ore, anvandningstid, anteckning) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(ctx.id())
    .bind(namn.trim())
    .bind(i64::from(konto))
    .bind(anskaffad.format("%Y-%m-%d").to_string())
    .bind(anskaffning_ore.raw())
    .bind(anvandningstid.map(i64::from))
    .bind(anteckning.trim())
    .execute(db.pool())
    .await?;
    let inv: Inventarie = sqlx::query_as("SELECT * FROM inventarie WHERE id = ?")
        .bind(res.last_insert_rowid())
        .fetch_one(db.pool())
        .await?;
    Ok(inv)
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

/// Finns årets avskrivning bokförd? En avskrivning som rättats bort räknas inte.
pub(crate) async fn avskrivning_ar_bokford(conn: &mut SqliteConnection, ar_id: i64) -> Result<bool> {
    let (antal,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM verifikation v \
         WHERE v.ar_id = ? AND v.kalla = 'avskrivning' \
           AND NOT EXISTS (SELECT 1 FROM verifikation x WHERE x.rattar_id = v.id AND x.ar_id = v.ar_id)",
    )
    .bind(ar_id)
    .fetch_one(&mut *conn)
    .await?;
    Ok(antal > 0)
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

    let mut tx = db.begin_write().await?;
    let underlag = berakna_fran(&mut tx, ar, ib, forsta, manader).await?;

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

#[allow(clippy::too_many_arguments)]
fn bygg_avyttring_verifikation(
    inv: &Inventarie,
    slag: &str,
    datum: NaiveDate,
    ersattning_ore: Ore,
    moms_ore: Ore,
    betalkonto: u16,
    motpart: &str,
) -> Result<NyVerifikation> {
    if !matches!(slag, "sald" | "utrangerad") {
        return Err(Fel::regel("Välj avgångsslag: 'sald' eller 'utrangerad'."));
    }
    if !inv.avgang.is_empty() {
        return Err(Fel::konflikt(
            "Inventarien är redan registrerad som såld eller utrangerad.",
        ));
    }
    let ansk = NaiveDate::parse_from_str(&inv.anskaffad, "%Y-%m-%d")
        .map_err(|_| Fel::regel("Ogiltigt anskaffningsdatum på inventarien"))?;
    if datum < ansk {
        return Err(Fel::regel(format!(
            "Avgångsdatum ({datum}) kan inte vara tidigare än anskaffningsdatum ({ansk})."
        )));
    }
    if ersattning_ore.raw() < 0 || moms_ore.raw() < 0 {
        return Err(Fel::regel("Ersättning och moms kan inte vara negativa."));
    }
    if slag == "utrangerad" && (!ersattning_ore.is_zero() || !moms_ore.is_zero()) {
        return Err(Fel::regel(
            "En utrangerad (skrotad) inventarie kan inte ha ersättning eller moms.",
        ));
    }

    let hist: std::collections::BTreeMap<String, i64> =
        serde_json::from_str(&inv.avskrivningar).unwrap_or_default();
    let ack: i64 = hist.values().sum::<i64>().clamp(0, inv.anskaffning_ore);
    let restvarde = inv.anskaffning_ore - ack;
    let resultat = ersattning_ore.raw() - restvarde;

    let mut rader = Vec::new();
    let total_in = ersattning_ore + moms_ore;
    if !total_in.is_zero() {
        rader.push(NyRad {
            konto: betalkonto,
            ore: total_in,
        });
    }
    if !moms_ore.is_zero() {
        rader.push(NyRad {
            konto: 2611,
            ore: -moms_ore,
        });
    }
    if ack > 0 {
        rader.push(NyRad {
            konto: crate::planenlig::ackumulerat_konto(inv.konto_id as u16),
            ore: Ore(ack),
        });
    }
    rader.push(NyRad {
        konto: inv.konto_id as u16,
        ore: Ore(-inv.anskaffning_ore),
    });
    if resultat > 0 {
        rader.push(NyRad {
            konto: crate::kontoplan::AVYTTRINGSVINST,
            ore: Ore(-resultat),
        });
    } else if resultat < 0 {
        rader.push(NyRad {
            konto: crate::kontoplan::AVYTTRINGSFORLUST,
            ore: Ore(-resultat),
        });
    }

    let etikett = if slag == "sald" { "Försäljning" } else { "Utrangering" };
    let mp = if motpart.trim().is_empty() {
        INTERN.to_string()
    } else {
        motpart.trim().to_string()
    };

    Ok(NyVerifikation {
        datum,
        text: format!("{etikett} inventarie: {}", inv.namn),
        motpart: mp,
        hanvisning: format!("Inventarie #{} ({slag})", inv.id),
        kalla: "inventarie".to_string(),
        rader,
        rattar_id: None,
        i_last_period: false,
    })
}

/// Provkör försäljning eller utrangering av ett inventarie utan att spara något.
#[allow(clippy::too_many_arguments)]
pub async fn provkor_avyttra(
    db: &Db,
    ctx: &ForetagCtx,
    inventarie_id: i64,
    slag: &str,
    datum: NaiveDate,
    ersattning_ore: Ore,
    moms_ore: Ore,
    betalkonto: u16,
    motpart: &str,
) -> Result<tjanst::ProvkorResultat> {
    let inv: Inventarie =
        sqlx::query_as("SELECT * FROM inventarie WHERE id = ? AND foretag_id = ?")
            .bind(inventarie_id)
            .bind(ctx.id())
            .fetch_optional(db.pool())
            .await?
            .ok_or_else(|| Fel::saknas("Inventarien finns inte"))?;
    let ny_ver = bygg_avyttring_verifikation(
        &inv,
        slag,
        datum,
        ersattning_ore,
        moms_ore,
        betalkonto,
        motpart,
    )?;
    tjanst::provkor(db, ctx, &ny_ver).await
}

/// Registrerar och bokför försäljning eller utrangering av ett inventarie.
#[allow(clippy::too_many_arguments)]
pub async fn avyttra(
    db: &Db,
    ctx: &ForetagCtx,
    inventarie_id: i64,
    slag: &str,
    datum: NaiveDate,
    ersattning_ore: Ore,
    moms_ore: Ore,
    betalkonto: u16,
    motpart: &str,
) -> Result<(Inventarie, VerifikationMedRader)> {
    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_write().await?;

    let inv: Inventarie =
        sqlx::query_as("SELECT * FROM inventarie WHERE id = ? AND foretag_id = ?")
            .bind(inventarie_id)
            .bind(ctx.id())
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| Fel::saknas("Inventarien finns inte"))?;

    let ny_ver = bygg_avyttring_verifikation(
        &inv,
        slag,
        datum,
        ersattning_ore,
        moms_ore,
        betalkonto,
        motpart,
    )?;
    let ver = tjanst::bokfor_tx(&mut tx, &konton, ctx, &ny_ver).await?;

    let d_str = datum.format("%Y-%m-%d").to_string();
    sqlx::query(
        "UPDATE inventarie SET avgang = ?, avgang_datum = ?, ersattning_ore = ?, avgang_ver_id = ? \
         WHERE id = ?",
    )
    .bind(slag)
    .bind(&d_str)
    .bind(ersattning_ore.raw())
    .bind(ver.verifikation.id)
    .bind(inv.id)
    .execute(&mut *tx)
    .await?;

    let uppd: Inventarie = sqlx::query_as("SELECT * FROM inventarie WHERE id = ?")
        .bind(inv.id)
        .fetch_one(&mut *tx)
        .await?;
    Db::logga_andring(
        &mut tx,
        ctx,
        "Inventarie",
        uppd.id,
        "andrad",
        &uppd.namn,
        &serde_json::json!({
            "avgang": slag,
            "avgang_datum": d_str,
            "ersattning_ore": ersattning_ore.raw(),
            "verifikation_id": ver.verifikation.id,
        }),
    )
    .await?;

    tx.commit().await?;
    Ok((uppd, ver))
}
