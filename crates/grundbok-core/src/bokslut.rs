//! Årsavslut, delägarfördelning (HB) och versionshanterad systemdokumentation (BFL).

use std::collections::BTreeMap;

use chrono::{Datelike, Duration, NaiveDate};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqliteConnection};

use crate::ctx::ForetagCtx;
use crate::db::{Db, SkrivTx};
use crate::faktura::{fakturasummor, Faktura, FakturaRad, Kund};
use crate::filstore::FileStore;
use crate::foretag::{alla_konton, hamta_foretag, Delagare, Foretag, Konto, Rakenskapsar};
use crate::inventarier;
use crate::kontoplan;
use crate::reskontra;
use crate::tjanst::{
    self, NyRad, NyVerifikation, ProvkorResultat, Verifikation, VerifikationMedRader, VerifikationRad, INTERN,
};
use crate::types::{avrunda_kvot, idag, Bolagsform, Fel, Metod, Ore, Result};
use crate::betalning::{galler_per, LEV_BETALKONTO, LEV_REGLERAT};
use crate::underlag::{kopsrader, Underlag};

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Dokumentation {
    pub id: i64,
    pub foretag_id: i64,
    pub version: i64,
    pub text: String,
    pub sha256: String,
    pub skapad: String,
    pub skapad_av_id: i64,
}

/// Fördelar ett belopp (t.ex. årets resultat i ett handelsbolag) mellan delägarna med öresutjämning på plats 1.
pub fn fordela_hb(delagare: &[Delagare], belopp: Ore) -> BTreeMap<u8, Ore> {
    if delagare.is_empty() {
        return BTreeMap::new();
    }
    // Gemensam nämnare: summera bråktalen andel_t / andel_n
    let mut resultat = BTreeMap::new();
    let total_t: i128 = delagare
        .iter()
        .map(|d| {
            let other_n: i128 = delagare
                .iter()
                .filter(|o| o.id != d.id)
                .map(|o| i128::from(o.andel_n))
                .product();
            i128::from(d.andel_t) * other_n
        })
        .sum();
    if total_t == 0 {
        return resultat;
    }

    let mut kvar = belopp.raw();
    for (idx, d) in delagare.iter().enumerate() {
        if idx + 1 == delagare.len() {
            resultat.insert(d.plats as u8, Ore(kvar));
        } else {
            let other_n: i128 = delagare
                .iter()
                .filter(|o| o.id != d.id)
                .map(|o| i128::from(o.andel_n))
                .product();
            let del = avrunda_kvot(
                i128::from(belopp.raw()) * i128::from(d.andel_t) * other_n,
                total_t,
            );
            kvar -= del;
            resultat.insert(d.plats as u8, Ore(del));
        }
    }
    resultat
}

/// Gränsen för kontantmetoden (5 kap. 2 § BFL) och förenklat årsbokslut (6 kap. 3 § BFL): 3 000 000 kr.
pub const TRE_MILJONER_ORE: i64 = 300_000_000;

/// Nettoomsättning (kontogrupp 30–37, exkl. årsavslut) för ett räkenskapsår.
/// Intäkter bokförs i kredit (negativt), så nettoomsättningen returneras som ett positivt belopp.
pub(crate) async fn nettoomsattning_conn(conn: &mut SqliteConnection, ar_id: i64) -> Result<Ore> {
    let (summa,): (i64,) = sqlx::query_as(
        "SELECT COALESCE(SUM(-r.ore), 0) FROM verifikationrad r \
         JOIN verifikation v ON v.id = r.verifikation_id \
         WHERE v.ar_id = ? AND v.kalla <> 'arsavslut' AND r.konto_id BETWEEN 3000 AND 3799",
    )
    .bind(ar_id)
    .fetch_one(conn)
    .await?;
    Ok(Ore(summa))
}

/// Nettoomsättning (kontogrupp 30–37) för ett räkenskapsår.
pub async fn nettoomsattning(db: &Db, ar_id: i64) -> Result<Ore> {
    let mut conn = db.pool().acquire().await?;
    nettoomsattning_conn(&mut conn, ar_id).await
}

/// Varningar inför årsavslutet som inte stoppar stängningen men bör kontrolleras mot BFL,
/// t.ex. om nettoomsättningen överstiger 3 miljoner kronor.
pub async fn arsavslut_varningar(db: &Db, foretag_id: i64, ar_id: i64) -> Result<Vec<String>> {
    let foretag = hamta_foretag(db, foretag_id).await?;
    let ar: Rakenskapsar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ? AND foretag_id = ?")
        .bind(ar_id)
        .bind(foretag_id)
        .fetch_optional(db.pool())
        .await?
        .ok_or_else(|| Fel::saknas("Räkenskapsåret finns inte"))?;
    let oms = nettoomsattning(db, ar.id).await?;
    let mut varningar = Vec::new();
    if oms.raw() > TRE_MILJONER_ORE {
        if foretag.metod == "kontant" {
            varningar.push(format!(
                "Årets nettoomsättning ({} kr) överstiger 3 000 000 kr. Kontantmetoden får bara användas när \
                 nettoomsättningen normalt uppgår till högst 3 miljoner kronor (5 kap. 2 § BFL).",
                oms.kr()
            ));
        }
        if foretag.bolagsform() == Bolagsform::Enskild {
            varningar.push(format!(
                "Årets nettoomsättning ({} kr) överstiger 3 000 000 kr. Förenklat årsbokslut (K1) får bara \
                 upprättas när nettoomsättningen normalt uppgår till högst 3 miljoner kronor (6 kap. 3 § BFL).",
                oms.kr()
            ));
        }
    }
    let period = crate::periodisering::oversikt(db, foretag_id, ar_id).await?;
    let kvar = period.forslag.iter().filter(|f| f.vald).count();
    if kvar > 0 {
        varningar.push(format!(
            "{kvar} post(er) på minst {} kr gäller delvis ett annat år och är inte periodiserade ({}).",
            period.grans.ore.kr(),
            period.grans.kalla
        ));
    }
    Ok(varningar)
}

/// Sista dagen i årets sista momsperiod. Kvartal följer kalendern, så vid brutet räkenskapsår kan årets
/// sista månader höra till ett kvartal som redovisas först nästa år.
fn sista_momsdag(momsperiod: &str, ar_slut: NaiveDate) -> NaiveDate {
    if momsperiod != "kvartal" || ar_slut.month().is_multiple_of(3) {
        return ar_slut;
    }
    let forsta_manad = (ar_slut.month() - 1) / 3 * 3 + 1;
    NaiveDate::from_ymd_opt(ar_slut.year(), forsta_manad, 1)
        .and_then(|d| d.pred_opt())
        .unwrap_or(ar_slut)
}

async fn arsavslut_hinder_fran(
    conn: &mut SqliteConnection,
    konton: &BTreeMap<u16, Konto>,
    foretag: &Foretag,
    ar: &Rakenskapsar,
    ib_12xx: Ore,
) -> Result<Vec<String>> {
    let mut hinder = Vec::new();
    let ar_slut = ar.slut_date()?;

    // 1. Året får stängas först när bokslutsdagen har passerat
    if ar_slut >= idag() {
        hinder.push(format!(
            "Räkenskapsåret {} är inte slut ännu (slutar {}).",
            ar.etikett(),
            ar.slut
        ));
    }

    // 2. Tidigare räkenskapsår måste vara stängda först
    let tidigare: Option<Rakenskapsar> = sqlx::query_as(
        "SELECT * FROM rakenskapsar WHERE foretag_id = ? AND start < ? AND stangt = 0 ORDER BY start LIMIT 1",
    )
    .bind(foretag.id)
    .bind(&ar.start)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(tid) = tidigare {
        hinder.push(format!(
            "Tidigare räkenskapsår {} måste avslutas först.",
            tid.etikett()
        ));
    }

    let ej_aterforda = crate::periodisering::att_aterfora(&mut *conn, ar).await?.len();
    if ej_aterforda > 0 {
        hinder.push(format!(
            "{ej_aterforda} periodisering(ar) från förra året är inte återförda. Gör det under Bokslut → Periodisering."
        ));
    }

    // 3. Momsregistrerade företag ska ha redovisat hela året, även när ingen moms finns
    if foretag.momsregistrerad {
        let oredovisad: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT r.konto_id, SUM(r.ore) as s \
             FROM verifikationrad r \
             JOIN verifikation v ON v.id = r.verifikation_id \
             WHERE v.ar_id = ? AND r.konto_id BETWEEN 2610 AND 2649 \
             GROUP BY r.konto_id HAVING s <> 0",
        )
        .bind(ar.id)
        .fetch_all(&mut *conn)
        .await?;
        // Moms i ett kvartal som sträcker sig över årsskiftet redovisas i det år där kvartalet slutar
        let (utanfor,): (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM verifikationrad r \
             JOIN verifikation v ON v.id = r.verifikation_id \
             WHERE v.ar_id = ? AND v.kalla <> 'moms' AND v.datum <= ? AND r.konto_id BETWEEN 2610 AND 2649 \
               AND NOT EXISTS (SELECT 1 FROM momsperiod m \
                               WHERE m.foretag_id = ? AND m.aterkallad = 0 AND m.start <= v.datum AND m.slut >= v.datum)",
        )
        .bind(ar.id)
        .bind(sista_momsdag(&foretag.momsperiod, ar_slut).format("%Y-%m-%d").to_string())
        .bind(foretag.id)
        .fetch_one(&mut *conn)
        .await?;
        let sista_dag = sista_momsdag(&foretag.momsperiod, ar_slut);
        let (sista_redovisad,): (bool,) = sqlx::query_as(
            "SELECT EXISTS (SELECT 1 FROM momsperiod \
                            WHERE foretag_id = ?1 AND aterkallad = 0 AND start <= ?2 AND slut >= ?2)",
        )
        .bind(foretag.id)
        .bind(sista_dag.format("%Y-%m-%d").to_string())
        .fetch_one(&mut *conn)
        .await?;
        if !oredovisad.is_empty() && utanfor > 0 {
            hinder.push(format!(
                "Det finns oredovisad moms på momskonton (2610–2649) för {}. Bokför momsredovisningen först.",
                ar.etikett()
            ));
        } else if !sista_redovisad && sista_dag >= ar.start_date()? {
            hinder.push(format!(
                "Momsen till och med {sista_dag} är inte redovisad. Bokför momsperioden, även om ingen moms finns."
            ));
        }
    }

    // 4. Obokförda bankrader under räkenskapsåret
    let (obokforda_bank,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM banktransaktion t \
         JOIN bankimport i ON i.id = t.imp_id \
         WHERE i.foretag_id = ? AND t.status = 'ny' AND t.datum >= ? AND t.datum <= ?",
    )
    .bind(foretag.id)
    .bind(&ar.start)
    .bind(&ar.slut)
    .fetch_one(&mut *conn)
    .await?;
    if obokforda_bank > 0 {
        hinder.push(format!(
            "Det finns {obokforda_bank} obokförda bankrader under {}.",
            ar.etikett()
        ));
    }

    // 5. Obokförda underlag/kvitton under räkenskapsåret
    let (obokforda_underlag,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM underlag \
         WHERE foretag_id = ? AND status IN ('ny', 'klar') \
           AND (datum IS NULL OR (datum >= ? AND datum <= ?))",
    )
    .bind(foretag.id)
    .bind(&ar.start)
    .bind(&ar.slut)
    .fetch_one(&mut *conn)
    .await?;
    if obokforda_underlag > 0 {
        hinder.push(format!(
            "Det finns {obokforda_underlag} obokförda underlag/kvitton under {}.",
            ar.etikett()
        ));
    }

    // 6. Aktiva inventarier utan bokförd avskrivning för året
    let (aktiva_inv,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM inventarie \
         WHERE foretag_id = ? AND (avgang = '' OR avgang_datum >= ?) AND anskaffad <= ?",
    )
    .bind(foretag.id)
    .bind(&ar.start)
    .bind(&ar.slut)
    .fetch_one(&mut *conn)
    .await?;
    if aktiva_inv > 0 && !ar.utan_avskrivning && !inventarier::avskrivning_ar_bokford(&mut *conn, ar.id).await? {
        // Är allt redan avskrivet (12xx är noll) finns inget att bokföra
        let (rorelse,): (i64,) = sqlx::query_as(
            "SELECT COALESCE(SUM(r.ore), 0) FROM verifikationrad r \
             JOIN verifikation v ON v.id = r.verifikation_id \
             WHERE v.ar_id = ? AND r.konto_id BETWEEN 1200 AND 1299",
        )
        .bind(ar.id)
        .fetch_one(&mut *conn)
        .await?;
        if ib_12xx.raw() + rorelse != 0 {
            hinder.push(format!(
                "Det finns aktiva inventarier men ingen avskrivning är bokförd för {}.",
                ar.etikett()
            ));
        }
    }

    if foretag.bolagsform().har_delagare() {
        hinder.extend(crate::delagare::arsavslut_hinder(&mut *conn, ar).await?);
    }

    // 7. Bankavstämning per bokslutsdagen för använda bankkonton (1920–1949)
    let bankkonton: Vec<(i64,)> = sqlx::query_as(
        "SELECT DISTINCT r.konto_id FROM verifikationrad r \
         JOIN verifikation v ON v.id = r.verifikation_id \
         WHERE v.ar_id = ? AND r.konto_id BETWEEN 1920 AND 1949 \
         ORDER BY r.konto_id",
    )
    .bind(ar.id)
    .fetch_all(&mut *conn)
    .await?;
    for (konto_id,) in bankkonton {
        let avst: Option<(i64, i64, String)> = sqlx::query_as(
            "SELECT bank_ore, bokfort_ore, forklaring FROM avstamning \
             WHERE foretag_id = ? AND ar_id = ? AND konto_id = ? AND datum = ? \
             ORDER BY id DESC LIMIT 1",
        )
        .bind(foretag.id)
        .bind(ar.id)
        .bind(konto_id)
        .bind(&ar.slut)
        .fetch_optional(&mut *conn)
        .await?;
        match avst {
            None => {
                hinder.push(format!(
                    "Bankavstämning per bokslutsdagen ({}) saknas för konto {konto_id}.",
                    ar.slut
                ));
            }
            Some((bank_ore, bokfort_ore, forklaring))
                if bank_ore != bokfort_ore && forklaring.trim().is_empty() =>
            {
                hinder.push(format!(
                    "Bankavstämningen för konto {konto_id} per {} har en oförklarad avvikelse.",
                    ar.slut
                ));
            }
            _ => {}
        }
    }

    // Kontantmetoden: obetalda fakturor ska tas upp per bokslutsdagen (5 kap. 2 § BFL)
    if foretag.bokforingsmetod() == Metod::Kontant {
        match samla_obokforda_kontant_poster(&mut *conn, konton, foretag, ar).await {
            Ok(p) if p.is_empty() => {}
            Ok(p) => hinder.push(format!(
                "{} bokslutsposter för obetalda kund- och leverantörsfakturor är inte bokförda på 1510/2440 per {} (5 kap. 2 § BFL).",
                p.len(),
                ar.slut
            )),
            // Till exempel en leverantörsfaktura utan kostnadskonto
            Err(Fel::Regel(orsak)) => hinder.push(orsak),
            Err(e) => return Err(e),
        }
    }

    Ok(hinder)
}

/// Kontrollerar vad som hindrar årsavslut för ett räkenskapsår (används både av `arsavslut()` och API:t).
pub async fn arsavslut_hinder(db: &Db, foretag_id: i64, ar_id: i64) -> Result<Vec<String>> {
    let foretag = hamta_foretag(db, foretag_id).await?;
    let ar: Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ? AND foretag_id = ?")
            .bind(ar_id)
            .bind(foretag_id)
            .fetch_optional(db.pool())
            .await?
            .ok_or_else(|| Fel::saknas("Räkenskapsåret finns inte"))?;
    let ib_12xx = inventarier::summa_12xx(&tjanst::ingaende(db, &ar).await?);
    let konton = alla_konton(db, foretag_id).await?;
    let mut conn = db.pool().acquire().await?;
    let mut hinder = arsavslut_hinder_fran(&mut conn, &konton, &foretag, &ar, ib_12xx).await?;
    drop(conn);
    if foretag.bolagsform() == Bolagsform::Ab {
        hinder.extend(crate::ab_bokslut::hinder(db, &ar).await?);
    }

    // 8. Reskontra mot 1510 och 2440 per bokslutsdagen
    for avst in reskontra::avstamning(db, foretag_id, ar.slut_date()?).await? {
        if !avst.skillnad.is_zero() {
            hinder.push(format!(
                "Reskontran för {} (konto {}) stämmer inte med huvudboken per {} (skiljer {} kr).",
                avst.namn,
                avst.konto,
                ar.slut,
                avst.skillnad.abs().kr()
            ));
        }
    }
    Ok(hinder)
}

#[derive(Clone, Copy)]
enum Reskontrapost {
    Faktura(i64),
    Underlag(i64),
}

enum BokslutsPost {
    Kund { faktura_id: i64, ver: NyVerifikation },
    Lev { underlag_id: i64, ver: NyVerifikation },
}

async fn samla_obokforda_kontant_poster(
    conn: &mut sqlx::SqliteConnection,
    konton: &BTreeMap<u16, Konto>,
    foretag: &Foretag,
    ar: &Rakenskapsar,
) -> Result<Vec<BokslutsPost>> {
    let ar_slut = ar.slut_date()?;
    let mut poster = Vec::new();

    // 1. Obetalda utfärdade kundfakturor som inte ännu bokförts på 1510
    let fakturor: Vec<Faktura> = sqlx::query_as(
        "SELECT * FROM faktura \
         WHERE foretag_id = ? AND nummer IS NOT NULL AND krediterar_id IS NULL AND datum <= ? \
         ORDER BY datum, id",
    )
    .bind(foretag.id)
    .bind(&ar.slut)
    .fetch_all(&mut *conn)
    .await?;

    for f in fakturor {
        let (har_1510,): (i64,) = sqlx::query_as(&format!(
            "SELECT COUNT(*) FROM verifikationrad r \
             JOIN verifikation v ON v.id = r.verifikation_id \
             JOIN koppling k ON k.verifikation_id = v.id \
             WHERE k.faktura_id = ? AND r.konto_id = ? AND {}",
            galler_per(3)
        ))
        .bind(f.id)
        .bind(i64::from(kontoplan::KUNDFORDRAN))
        .bind(&ar.slut)
        .fetch_one(&mut *conn)
        .await?;
        if har_1510 > 0 {
            continue;
        }

        let rader: Vec<FakturaRad> = sqlx::query_as(
            "SELECT r.* FROM fakturarad r \
             JOIN faktura fk ON fk.id = r.faktura_id \
             WHERE (fk.id = ? OR (fk.krediterar_id = ? AND fk.nummer IS NOT NULL AND fk.datum <= ?)) \
             ORDER BY fk.id, r.id",
        )
        .bind(f.id)
        .bind(f.id)
        .bind(&ar.slut)
        .fetch_all(&mut *conn)
        .await?;
        let summor = fakturasummor(&rader);
        if summor.total.raw() <= 0 {
            continue;
        }

        let (betalt_bank,): (Option<i64>,) = sqlx::query_as(&format!(
            "SELECT SUM(r.ore) FROM verifikationrad r \
             JOIN verifikation v ON v.id = r.verifikation_id \
             JOIN koppling k ON k.verifikation_id = v.id \
             WHERE k.faktura_id = ? AND r.konto_id BETWEEN 1900 AND 1999 AND {}",
            galler_per(2)
        ))
        .bind(f.id)
        .bind(&ar.slut)
        .fetch_one(&mut *conn)
        .await?;
        let (kursskillnad,): (Option<i64>,) = sqlx::query_as(&format!(
            "SELECT SUM(r.ore) FROM verifikationrad r \
             JOIN verifikation v ON v.id = r.verifikation_id \
             JOIN koppling k ON k.verifikation_id = v.id \
             WHERE k.faktura_id = ? AND r.konto_id IN (?, ?) AND {}",
            galler_per(4)
        ))
        .bind(f.id)
        .bind(i64::from(kontoplan::KURSVINST))
        .bind(i64::from(kontoplan::KURSFORLUST))
        .bind(&ar.slut)
        .fetch_one(&mut *conn)
        .await?;
        let kvar = summor.total - Ore(betalt_bank.unwrap_or(0) + kursskillnad.unwrap_or(0));
        if kvar.raw() <= 0 {
            continue;
        }

        let kund: Kund = sqlx::query_as("SELECT * FROM kund WHERE id = ?")
            .bind(f.kund_id)
            .fetch_one(&mut *conn)
            .await?;

        let mut vrader = vec![NyRad {
            konto: kontoplan::KUNDFORDRAN,
            ore: kvar,
        }];
        let total_raw = i128::from(summor.total.raw()).max(1);
        let mut fordelat = 0i64;
        let antal_satser = summor.satser.len();
        for (idx, (sats, netto, moms)) in summor.satser.iter().enumerate() {
            let (fk, mk) = kontoplan::forsaljningskonton(*sats).unwrap_or((3004, 2611));
            let del_moms = if moms.is_zero() {
                0
            } else {
                avrunda_kvot(i128::from(moms.raw()) * i128::from(kvar.raw()), total_raw)
            };
            let del_netto = if idx + 1 == antal_satser {
                kvar.raw() - fordelat - del_moms
            } else {
                avrunda_kvot(i128::from(netto.raw()) * i128::from(kvar.raw()), total_raw)
            };
            fordelat += del_netto + del_moms;
            if del_netto != 0 {
                vrader.push(NyRad {
                    konto: fk,
                    ore: Ore(-del_netto),
                });
            }
            if del_moms != 0 {
                vrader.push(NyRad {
                    konto: mk,
                    ore: Ore(-del_moms),
                });
            }
        }
        let nr = f.nummer.unwrap_or(0);
        poster.push(BokslutsPost::Kund {
            faktura_id: f.id,
            ver: NyVerifikation {
                datum: ar_slut,
                text: format!("Kundfordran vid bokslut, faktura {nr} ({})", kund.namn),
                motpart: kund.namn,
                hanvisning: format!("Faktura {nr}"),
                kalla: "bokslut".to_string(),
                rader: vrader,
                rattar_id: None,
                i_last_period: false,
            },
        });
    }

    // 2. Leverantörsfakturor som var obetalda på bokslutsdagen och inte bokförts på 2440, även de som betalats sedan dess
    let lev_underlag: Vec<Underlag> = sqlx::query_as(&format!(
        "SELECT * FROM underlag \
         WHERE foretag_id = ?1 AND ( \
             (status = 'obetald' AND (datum IS NULL OR datum <= ?2)) \
             OR (status = 'bokford' AND datum <= ?2 AND EXISTS ( \
                 SELECT 1 FROM koppling k JOIN verifikation v ON v.id = k.verifikation_id \
                 JOIN verifikationrad r ON r.verifikation_id = v.id \
                 WHERE k.underlag_id = underlag.id AND k.makulerad = 0 AND v.datum > ?2 \
                   AND {LEV_BETALKONTO} AND r.ore < 0))) \
         ORDER BY datum, id"
    ))
    .bind(foretag.id)
    .bind(&ar.slut)
    .fetch_all(&mut *conn)
    .await?;

    for u in lev_underlag {
        let (har_2440,): (i64,) = sqlx::query_as(&format!(
            "SELECT COUNT(*) FROM verifikationrad r \
             JOIN verifikation v ON v.id = r.verifikation_id \
             JOIN koppling k ON k.verifikation_id = v.id \
             WHERE k.underlag_id = ? AND r.konto_id = ? AND {}",
            galler_per(3)
        ))
        .bind(u.id)
        .bind(i64::from(kontoplan::LEVSKULD))
        .bind(&ar.slut)
        .fetch_one(&mut *conn)
        .await?;
        if har_2440 > 0 {
            continue;
        }
        let total = Ore(u.total_ore.unwrap_or(0));
        if total.raw() <= 0 {
            continue;
        }
        let (redan_betalt,): (Option<i64>,) = sqlx::query_as(&format!(
            "SELECT SUM(-r.ore) FROM verifikationrad r \
             JOIN verifikation v ON v.id = r.verifikation_id \
             JOIN koppling k ON k.verifikation_id = v.id \
             WHERE k.underlag_id = ? AND {LEV_REGLERAT} AND {}",
            galler_per(2)
        ))
        .bind(u.id)
        .bind(&ar.slut)
        .fetch_one(&mut *conn)
        .await?;
        let kvar = total - Ore(redan_betalt.unwrap_or(0));
        if kvar.raw() <= 0 {
            continue;
        }
        let kontering = u.kontering(total, None)?;
        if kontering.egna.is_none() && kontering.kostnadskonto.is_none() {
            return Err(Fel::regel(format!(
                "Obetald leverantörsfaktura '{}' (#{}) saknar kostnadskonto",
                u.filnamn, u.id
            )));
        }
        let moms_del = if u.moms_ore > 0 {
            avrunda_kvot(
                i128::from(u.moms_ore) * i128::from(kvar.raw()),
                i128::from(total.raw()),
            )
        } else {
            0
        };
        let mut vrader = kopsrader(konton, foretag.momsregistrerad, &kontering, total - kvar, kvar, Ore(moms_del))?;
        vrader.push(NyRad {
            konto: kontoplan::LEVSKULD,
            ore: -kvar,
        });
        let motpart = if u.leverantor.trim().is_empty() {
            u.filnamn.clone()
        } else {
            u.leverantor.clone()
        };
        poster.push(BokslutsPost::Lev {
            underlag_id: u.id,
            ver: NyVerifikation {
                datum: ar_slut,
                text: format!("Leverantörsskuld vid bokslut ({motpart})"),
                motpart,
                hanvisning: u.filnamn,
                kalla: "bokslut".to_string(),
                rader: vrader,
                rattar_id: None,
                i_last_period: false,
            },
        });
    }

    Ok(poster)
}

/// `datum`, eller den första dagen efter det som inte ligger i ett stängt år eller en låst period.
pub(crate) async fn forsta_oppna_dag(tx: &mut SkrivTx<'_>, foretag_id: i64, datum: NaiveDate) -> Result<NaiveDate> {
    let mut dag = datum;
    loop {
        let ar: Option<Rakenskapsar> = sqlx::query_as(
            "SELECT * FROM rakenskapsar WHERE foretag_id = ?1 AND start <= ?2 AND slut >= ?2 LIMIT 1",
        )
        .bind(foretag_id)
        .bind(dag.format("%Y-%m-%d").to_string())
        .fetch_optional(&mut **tx)
        .await?;
        let Some(ar) = ar else { return Ok(dag) };
        let last = if ar.stangt {
            Some(ar.slut_date()?)
        } else {
            ar.last_till
                .as_deref()
                .map(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d"))
                .transpose()
                .map_err(|_| Fel::regel("Ogiltigt låsdatum"))?
        };
        match last {
            Some(l) if dag <= l => dag = l + Duration::days(1),
            _ => return Ok(dag),
        }
    }
}

/// Fordran eller skulden har tagits upp på bokslutsdagen. Betalningar som redan bokförts efter den rättas så att
/// de går mot 1510 eller 2440, annars räknas intäkten eller kostnaden och momsen både i det gamla och det nya året.
async fn flytta_senare_betalningar(
    tx: &mut SkrivTx<'_>,
    konton: &BTreeMap<u16, Konto>,
    ctx: &ForetagCtx,
    objekt: Reskontrapost,
    ar_slut: &str,
    upptagen: &VerifikationMedRader,
) -> Result<Vec<VerifikationMedRader>> {
    let (kolumn, id, reskontrakonto) = match objekt {
        Reskontrapost::Faktura(id) => ("faktura_id", id, kontoplan::KUNDFORDRAN),
        Reskontrapost::Underlag(id) => ("underlag_id", id, kontoplan::LEVSKULD),
    };
    let mut resultatkonton: Vec<i64> = upptagen.rader.iter().map(|r| r.konto_id).collect();
    resultatkonton.retain(|&k| k != i64::from(reskontrakonto));

    let senare: Vec<Verifikation> = sqlx::query_as(&format!(
        "SELECT v.* FROM verifikation v \
         WHERE v.datum > ? AND EXISTS (SELECT 1 FROM koppling k \
             WHERE k.verifikation_id = v.id AND k.{kolumn} = ? AND k.makulerad = 0) \
         ORDER BY v.datum, v.id"
    ))
    .bind(ar_slut)
    .bind(id)
    .fetch_all(&mut **tx)
    .await?;

    // Kom kvittot efter bankraden har `komplettera()` flyttat momsen, och ibland kostnaden, från bankradens konto.
    // En sådan verifikation har bara kostnad, tillgång och ingående moms. Ett kvitto som bokförts direkt har också
    // ett motkonto, till exempel banken, och är själv betalningen.
    let kompletteringar: Vec<(i64, i64)> = sqlx::query_as(&format!(
        "SELECT v.id, r.konto_id FROM verifikation v JOIN verifikationrad r ON r.verifikation_id = v.id \
         WHERE v.kalla = 'kvitto' AND v.datum > ? AND EXISTS (SELECT 1 FROM koppling k \
             WHERE k.verifikation_id = v.id AND k.{kolumn} = ? AND k.makulerad = 0) \
           AND NOT EXISTS (SELECT 1 FROM verifikationrad m WHERE m.verifikation_id = v.id \
             AND (m.konto_id BETWEEN 1500 AND 2639 OR m.konto_id BETWEEN 2650 AND 3999))"
    ))
    .bind(ar_slut)
    .bind(id)
    .fetch_all(&mut **tx)
    .await?;
    resultatkonton.extend(kompletteringar.iter().map(|(_, konto)| *konto));

    let mut ut = Vec::new();
    for v in senare {
        let rader: Vec<VerifikationRad> =
            sqlx::query_as("SELECT * FROM verifikationrad WHERE verifikation_id = ? ORDER BY id")
                .bind(v.id)
                .fetch_all(&mut **tx)
                .await?;
        // Avgifter, öresavrundning och kursskillnader ligger på andra konton och blir kvar på betalningsdagen
        let (flyttas, ovriga): (Vec<_>, Vec<_>) =
            rader.into_iter().partition(|r| resultatkonton.contains(&r.konto_id));
        let summa: i64 = flyttas.iter().map(|r| r.ore).sum();
        if summa == 0 {
            let mot_reskontra = ovriga.iter().any(|r| r.konto_id == i64::from(reskontrakonto));
            let betalning = ovriga.iter().any(|r| (1900..=1999).contains(&r.konto_id));
            if betalning && !mot_reskontra {
                return Err(Fel::regel(format!(
                    "{}{} den {} är bokförd på ett annat konto än fakturan. Rätta den först, annars räknas beloppet två gånger.",
                    v.serie, v.nummer, v.datum
                )));
            }
            if kompletteringar.iter().any(|(ver, _)| *ver == v.id) {
                // Hela kostnaden och momsen är upptagna på bokslutsdagen, så kompletteringen ska bort
                let datum = NaiveDate::parse_from_str(&v.datum, "%Y-%m-%d")
                    .map_err(|_| Fel::regel("Ogiltigt verifikationsdatum"))?;
                let datum = forsta_oppna_dag(tx, ctx.id(), datum).await?;
                let (vandning, _) = tjanst::ratta_tx(tx, konton, ctx, v.id, Some(datum), None, None).await?;
                ut.push(vandning);
            }
            continue;
        }
        let (andra,): (i64,) = sqlx::query_as(&format!(
            "SELECT COUNT(*) FROM koppling \
             WHERE verifikation_id = ? AND makulerad = 0 AND {kolumn} IS NOT NULL AND {kolumn} <> ?"
        ))
        .bind(v.id)
        .bind(id)
        .fetch_one(&mut **tx)
        .await?;
        if andra > 0 {
            return Err(Fel::regel(format!(
                "{}{} den {} betalar flera fakturor. Rätta den till en verifikation per faktura först.",
                v.serie, v.nummer, v.datum
            )));
        }
        let mut nya: Vec<NyRad> =
            ovriga.iter().map(|r| NyRad { konto: r.konto_id as u16, ore: Ore(r.ore) }).collect();
        nya.push(NyRad { konto: reskontrakonto, ore: Ore(summa) });
        let datum = NaiveDate::parse_from_str(&v.datum, "%Y-%m-%d")
            .map_err(|_| Fel::regel("Ogiltigt verifikationsdatum"))?;
        let datum = forsta_oppna_dag(tx, ctx.id(), datum).await?;
        let (vandning, ny) = tjanst::ratta_tx(tx, konton, ctx, v.id, Some(datum), Some(nya), None).await?;
        ut.push(vandning);
        ut.extend(ny);
    }
    Ok(ut)
}

/// Kreditfakturor utfärdade efter bokslutsdagen har inte bokförts, eftersom det inte fanns någon fordran att minska.
/// Nu finns den, så de bokförs mot 1510. Körs efter `flytta_senare_betalningar()`.
async fn bokfor_senare_krediter(
    tx: &mut SkrivTx<'_>,
    konton: &BTreeMap<u16, Konto>,
    ctx: &ForetagCtx,
    faktura_id: i64,
    ar_slut: &str,
) -> Result<Vec<VerifikationMedRader>> {
    let krediter: Vec<Faktura> = sqlx::query_as(
        "SELECT * FROM faktura WHERE krediterar_id = ? AND nummer IS NOT NULL AND datum > ? \
           AND NOT EXISTS (SELECT 1 FROM koppling k WHERE k.faktura_id = faktura.id AND k.makulerad = 0) \
         ORDER BY datum, id",
    )
    .bind(faktura_id)
    .bind(ar_slut)
    .fetch_all(&mut **tx)
    .await?;
    let mut ut = Vec::new();
    for kredit in krediter {
        let (nr, kund): (i64, String) =
            sqlx::query_as("SELECT f.nummer, k.namn FROM faktura f JOIN kund k ON k.id = f.kund_id WHERE f.id = ?")
                .bind(faktura_id)
                .fetch_one(&mut **tx)
                .await?;
        let rader: Vec<FakturaRad> = sqlx::query_as("SELECT * FROM fakturarad WHERE faktura_id = ? ORDER BY id")
            .bind(kredit.id)
            .fetch_all(&mut **tx)
            .await?;
        let datum = NaiveDate::parse_from_str(kredit.datum.as_deref().unwrap_or_default(), "%Y-%m-%d")
            .map_err(|_| Fel::regel("Ogiltigt datum på kreditfakturan"))?;
        let datum = forsta_oppna_dag(tx, ctx.id(), datum).await?;
        let ver = crate::faktura::bygg_kredit_verifikation(&kredit, nr, &kund, &rader, datum);
        let v = tjanst::bokfor_tx(tx, konton, ctx, &ver).await?;
        for id in [kredit.id, faktura_id] {
            sqlx::query("INSERT INTO koppling (verifikation_id, faktura_id, skapad_av_id) VALUES (?, ?, ?)")
                .bind(v.verifikation.id)
                .bind(id)
                .bind(ctx.actor.user_id)
                .execute(&mut **tx)
                .await?;
        }
        ut.push(v);
    }
    Ok(ut)
}

/// Provkör bokföring av obetalda kund- och leverantörsfakturor vid bokslut: samma väg som
/// `bokfor_bokslutsfordringar()`, men allt rullas tillbaka.
pub async fn provkor_bokslutsfordringar(
    db: &Db,
    ctx: &ForetagCtx,
    ar_id: i64,
) -> Result<Vec<ProvkorResultat>> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "bokfor_bokslutsfordringar").await?;
    let sparade = bokslutsfordringar_tx(&mut tx, &konton, ctx, ar_id).await?;
    tx.rollback().await?;
    sparade
        .into_iter()
        .map(|v| {
            let datum = NaiveDate::parse_from_str(&v.verifikation.datum, "%Y-%m-%d")
                .map_err(|_| Fel::regel("Ogiltigt verifikationsdatum"))?;
            Ok(ProvkorResultat::fran(datum, v, &konton))
        })
        .collect()
}

/// Bokför obetalda kund- och leverantörsfakturor mot 1510 och 2440 på bokslutsdagen (kontantmetoden, 5 kap. 2 § BFL).
///
/// Har fakturan redan betalats efter bokslutsdagen rättas betalningen så att den går mot 1510 eller 2440.
/// Kreditfakturor utfärdade efter bokslutsdagen bokförs mot 1510. Svaret innehåller alla nya verifikationer, även rättelserna.
pub async fn bokfor_bokslutsfordringar(
    db: &Db,
    ctx: &ForetagCtx,
    ar_id: i64,
) -> Result<Vec<VerifikationMedRader>> {
    let konton = alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "bokfor_bokslutsfordringar").await?;
    let sparade = bokslutsfordringar_tx(&mut tx, &konton, ctx, ar_id).await?;
    tx.commit().await?;
    Ok(sparade)
}

async fn bokslutsfordringar_tx(
    tx: &mut SkrivTx<'_>,
    konton: &BTreeMap<u16, Konto>,
    ctx: &ForetagCtx,
    ar_id: i64,
) -> Result<Vec<VerifikationMedRader>> {
    let foretag: Foretag = sqlx::query_as("SELECT * FROM foretag WHERE id = ?")
        .bind(ctx.id())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| Fel::saknas("Företaget finns inte"))?;
    if foretag.bokforingsmetod() != Metod::Kontant {
        return Err(Fel::regel(
            "Bokslutsfordringar används bara vid kontantmetoden",
        ));
    }
    let ar: Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ? AND foretag_id = ?")
            .bind(ar_id)
            .bind(ctx.id())
            .fetch_optional(&mut **tx)
            .await?
            .ok_or_else(|| Fel::saknas("Räkenskapsåret finns inte"))?;
    if ar.stangt {
        return Err(Fel::konflikt("Räkenskapsåret är redan avslutat"));
    }

    let poster = samla_obokforda_kontant_poster(tx, konton, &foretag, &ar).await?;
    let mut sparade = Vec::with_capacity(poster.len());
    for p in poster {
        let (faktura_id, underlag_id, objekt, ver) = match p {
            BokslutsPost::Kund { faktura_id, ver } => (Some(faktura_id), None, Reskontrapost::Faktura(faktura_id), ver),
            BokslutsPost::Lev { underlag_id, ver } => (None, Some(underlag_id), Reskontrapost::Underlag(underlag_id), ver),
        };
        let v = tjanst::bokfor_tx(tx, konton, ctx, &ver).await?;
        sqlx::query("INSERT INTO koppling (verifikation_id, faktura_id, underlag_id, skapad_av_id) VALUES (?, ?, ?, ?)")
            .bind(v.verifikation.id)
            .bind(faktura_id)
            .bind(underlag_id)
            .bind(ctx.actor.user_id)
            .execute(&mut **tx)
            .await?;
        let rattade = flytta_senare_betalningar(tx, konton, ctx, objekt, &ar.slut, &v).await?;
        sparade.push(v);
        sparade.extend(rattade);
        if let Some(id) = faktura_id {
            sparade.extend(bokfor_senare_krediter(tx, konton, ctx, id, &ar.slut).await?);
        }
    }
    Ok(sparade)
}

/// Avslutar räkenskapsåret: bokför årets resultat mot 8999 → 2019 (EF), 2019/2029... (HB) eller 2099 (AB) och stänger året.
pub async fn arsavslut(
    db: &Db,
    ctx: &ForetagCtx,
    ar_id: i64,
) -> Result<Option<VerifikationMedRader>> {
    let foretag = hamta_foretag(db, ctx.id()).await?;
    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let ar_for_reskontra: Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ? AND foretag_id = ?")
            .bind(ar_id)
            .bind(ctx.id())
            .fetch_optional(db.pool())
            .await?
            .ok_or_else(|| Fel::saknas("Räkenskapsåret finns inte"))?;
    if ar_for_reskontra.stangt {
        return Err(Fel::konflikt("Räkenskapsåret är redan avslutat"));
    }
    let reskontra_avst = reskontra::avstamning(db, ctx.id(), ar_for_reskontra.slut_date()?).await?;
    let ib_12xx = inventarier::summa_12xx(&tjanst::ingaende(db, &ar_for_reskontra).await?);
    let ab_hinder = match foretag.bolagsform() {
        Bolagsform::Ab => crate::ab_bokslut::hinder(db, &ar_for_reskontra).await?,
        _ => Vec::new(),
    };

    let mut tx = db.begin_handelse(ctx, "arsavslut").await?;

    let ar: Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ? AND foretag_id = ?")
            .bind(ar_id)
            .bind(ctx.id())
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| Fel::saknas("Räkenskapsåret finns inte"))?;
    if ar.stangt {
        return Err(Fel::konflikt("Räkenskapsåret är redan avslutat"));
    }

    let mut hinder = arsavslut_hinder_fran(&mut tx, &konton, &foretag, &ar, ib_12xx).await?;
    hinder.extend(ab_hinder);
    for avst in reskontra_avst {
        if !avst.skillnad.is_zero() {
            hinder.push(format!(
                "Reskontran för {} (konto {}) stämmer inte med huvudboken per {} (skiljer {} kr).",
                avst.namn,
                avst.konto,
                ar.slut,
                avst.skillnad.abs().kr()
            ));
        }
    }
    if !hinder.is_empty() {
        return Err(Fel::regel(format!(
            "Årsavslut kan inte genomföras: {}",
            hinder.join(" ")
        )));
    }

    let res = tjanst::resultat_tx(&mut tx, ar.id).await?;
    let ver = if !res.is_zero() {
        // res < 0 betyder vinst i bokföringen (kredit > debet på 3000-8998).
        // För att nollställa resultaträkningen: debet 8999 (-res), kredit eget kapital (res).
        let mut rader = vec![NyRad {
            konto: kontoplan::ARETS_RESULTAT,
            ore: -res,
        }];
        match foretag.bolagsform() {
            Bolagsform::Enskild => {
                rader.push(NyRad {
                    konto: kontoplan::ARETS_RESULTAT_BALANS,
                    ore: res,
                });
            }
            Bolagsform::Ab => {
                rader.push(NyRad {
                    konto: kontoplan::ARETS_RESULTAT_AB,
                    ore: res,
                });
            }
            Bolagsform::Hb | Bolagsform::Kb => {
                let delagare = crate::delagare::alla(&mut tx, ctx.id()).await?;
                if delagare.is_empty() {
                    rader.push(NyRad {
                        konto: kontoplan::ARETS_RESULTAT_BALANS,
                        ore: res,
                    });
                } else {
                    for (plats, del) in crate::delagare::fordela(&ar, &delagare, res) {
                        if !del.is_zero() {
                            let k = kontoplan::delagarkonto(plats, "resultat")
                                .unwrap_or(kontoplan::ARETS_RESULTAT_BALANS);
                            rader.push(NyRad { konto: k, ore: del });
                        }
                    }
                }
            }
        }
        Some(
            tjanst::bokfor_tx(
                &mut tx,
                &konton,
                ctx,
                &NyVerifikation {
                    datum: ar.slut_date()?,
                    text: format!("Årsavslut {}", ar.etikett()),
                    motpart: INTERN.to_string(),
                    hanvisning: format!("Årsavslut {}", ar.etikett()),
                    kalla: "arsavslut".to_string(),
                    rader,
                    rattar_id: None,
                    i_last_period: true,
                },
            )
            .await?,
        )
    } else {
        None
    };

    sqlx::query("UPDATE rakenskapsar SET stangt = 1 WHERE id = ?")
        .bind(ar.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(ver)
}

/// Sparar en ny låst version av systemdokumentationen (5 kap. 11 § BFL) om texten ändrats.
pub async fn spara_dokumentation(
    db: &Db,
    ctx: &ForetagCtx,
    text: &str,
) -> Result<Dokumentation> {
    let sha = FileStore::sha256_hex(text.as_bytes());
    let mut tx = db.begin_handelse(ctx, "spara_systemdokumentation").await?;
    let senaste: Option<Dokumentation> = sqlx::query_as(
        "SELECT * FROM dokumentation WHERE foretag_id = ? ORDER BY version DESC LIMIT 1",
    )
    .bind(ctx.id())
    .fetch_optional(&mut *tx)
    .await?;

    if let Some(ref s) = senaste {
        if s.sha256 == sha {
            return Ok(s.clone());
        }
    }
    let version = senaste.map_or(1, |s| s.version + 1);
    let res = sqlx::query(
        "INSERT INTO dokumentation (foretag_id, version, text, sha256, skapad_av_id) \
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(ctx.id())
    .bind(version)
    .bind(text)
    .bind(&sha)
    .bind(ctx.actor.user_id)
    .execute(&mut *tx)
    .await?;
    let dok: Dokumentation = sqlx::query_as("SELECT * FROM dokumentation WHERE id = ?")
        .bind(res.last_insert_rowid())
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(dok)
}
