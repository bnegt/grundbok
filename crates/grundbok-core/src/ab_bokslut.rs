//! Aktiebolagets steg runt årsavslutet: periodiseringsfonder per år, bolagsskatt som räknas om,
//! genomgången inför bokslutet och stämmoprotokollet.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::ab::krav_ab;
use crate::ctx::ForetagCtx;
use crate::db::{Db, SkrivTx};
use crate::foretag::{hamta_foretag, Rakenskapsar};
use crate::kontoplan;
use crate::tjanst::{self, VerifikationMedRader};
use crate::types::{avrunda_kvot, Fel, Ore, Result};

/// En fond ska vara återförd senast det sjätte beskattningsåret efter avsättningen (30 kap. 7 § IL).
pub const PFOND_AR: i32 = 6;

/// Konton för periodiseringsfonder. 2120–2129 visar vilket år som fonden sattes av, 2110 gör det inte.
pub(crate) const FONDKONTON: std::ops::RangeInclusive<u16> = 2110..=2129;

pub(crate) fn slutar(ar: &Rakenskapsar) -> Result<i32> {
    use chrono::Datelike;
    Ok(ar.slut_date()?.year())
}

/// Kontot för en avsättning i ett år som slutar `slutar`.
pub(crate) fn fondkonto(slutar: i32) -> u16 {
    2120 + slutar.rem_euclid(10) as u16
}

/// Året då fonden sattes av, sett från ett år som slutar `slutar`. `None` när kontot inte visar det.
pub(crate) fn avsatt_ar(konto: u16, slutar: i32) -> Option<i32> {
    (2120..=2129).contains(&konto).then(|| slutar - (slutar - i32::from(konto - 2120)).rem_euclid(10))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Periodiseringsfond {
    pub konto: u16,
    /// Året som avsättningen gjordes för. Saknas för 2110.
    pub avsatt_ar: Option<i32>,
    /// Det som är kvar vid årets slut
    pub belopp: Ore,
    /// Sista året som fonden kan återföras
    pub aterfors_senast: Option<i32>,
    pub maste_aterforas: bool,
}

/// Fonderna vid årets slut, den äldsta först.
pub async fn periodiseringsfonder(db: &Db, ar: &Rakenskapsar) -> Result<Vec<Periodiseringsfond>> {
    krav_ab(db, ar.foretag_id).await?;
    let slutar = slutar(ar)?;
    let mut fonder: Vec<_> = tjanst::utgaende(db, ar)
        .await?
        .range(FONDKONTON)
        .filter(|(_, ore)| ore.raw() < 0)
        .map(|(&konto, &ore)| {
            let avsatt_ar = avsatt_ar(konto, slutar);
            let senast = avsatt_ar.map(|a| a + PFOND_AR);
            Periodiseringsfond {
                konto,
                avsatt_ar,
                belopp: -ore,
                aterfors_senast: senast,
                maste_aterforas: senast.is_some_and(|s| slutar >= s),
            }
        })
        .collect();
    fonder.sort_by_key(|f| f.avsatt_ar);
    Ok(fonder)
}

/// Det som hindrar årsavslutet i ett aktiebolag, utöver det som gäller alla.
pub(crate) async fn hinder(db: &Db, ar: &Rakenskapsar) -> Result<Vec<String>> {
    Ok(periodiseringsfonder(db, ar)
        .await?
        .into_iter()
        .filter(|f| f.maste_aterforas)
        .map(|f| {
            format!(
                "Periodiseringsfonden från {} ({} kr på konto {}) måste återföras i år.",
                f.avsatt_ar.unwrap_or_default(),
                f.belopp.kr(),
                f.konto
            )
        })
        .collect())
}

/// Ändrar en av årets sparade uppgifter. `None` tar bort den.
pub(crate) async fn spara_uppgift(tx: &mut SkrivTx<'_>, ar_id: i64, nyckel: &str, varde: Option<Value>) -> Result<()> {
    let (text,): (String,) =
        sqlx::query_as("SELECT uppgifter FROM rakenskapsar WHERE id = ?").bind(ar_id).fetch_one(&mut **tx).await?;
    let mut alla: serde_json::Map<String, Value> = serde_json::from_str(&text)?;
    match varde {
        Some(v) => alla.insert(nyckel.to_string(), v),
        None => alla.remove(nyckel),
    };
    sqlx::query("UPDATE rakenskapsar SET uppgifter = ? WHERE id = ?")
        .bind(serde_json::to_string(&alla)?)
        .bind(ar_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub(crate) async fn oppet_ar(tx: &mut SkrivTx<'_>, ctx: &ForetagCtx, ar_id: i64) -> Result<Rakenskapsar> {
    let ar: Rakenskapsar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ? AND foretag_id = ?")
        .bind(ar_id)
        .bind(ctx.id())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| Fel::saknas("Räkenskapsåret finns inte"))?;
    if ar.stangt {
        return Err(Fel::konflikt("Räkenskapsåret är redan avslutat"));
    }
    Ok(ar)
}

/// Den senaste verifikationen med årets bolagsskatt som inte är rättad. En skatteåterbäring räknas inte.
pub(crate) async fn skatteverifikation(tx: &mut SkrivTx<'_>, ar_id: i64) -> Result<Option<i64>> {
    Ok(sqlx::query_scalar(
        "SELECT v.id FROM verifikation v JOIN verifikationrad r ON r.verifikation_id = v.id \
         WHERE v.ar_id = ? AND r.konto_id = ? AND v.rattar_id IS NULL AND v.kalla <> 'arsavslut' \
           AND NOT EXISTS (SELECT 1 FROM verifikation x WHERE x.rattar_id = v.id) \
         GROUP BY v.id HAVING SUM(r.ore) > 0 ORDER BY v.id DESC LIMIT 1",
    )
    .bind(ar_id)
    .bind(i64::from(kontoplan::BOLAGSSKATT))
    .fetch_optional(&mut **tx)
    .await?)
}

/// Vänder årets bolagsskatt på bokslutsdagen, så att den kan räknas om. Är F-skatten avräknad vänds
/// också avräkningen, som annars hade byggt på fel skatt.
pub async fn ta_bort_bolagsskatt(db: &Db, ctx: &ForetagCtx, ar_id: i64) -> Result<Vec<VerifikationMedRader>> {
    krav_ab(db, ctx.id()).await?;
    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "ab_ta_bort_bolagsskatt").await?;
    let ar = oppet_ar(&mut tx, ctx, ar_id).await?;
    let skatt = skatteverifikation(&mut tx, ar.id)
        .await?
        .ok_or_else(|| Fel::saknas("Det finns ingen bokförd bolagsskatt för året"))?;
    let (andra,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM verifikationrad WHERE verifikation_id = ? \
         AND konto_id NOT BETWEEN 8900 AND 8989 AND konto_id NOT BETWEEN 2500 AND 2599",
    )
    .bind(skatt)
    .fetch_one(&mut *tx)
    .await?;
    if andra > 0 {
        return Err(Fel::regel(
            "Verifikationen med bolagsskatten innehåller också andra konton. Rätta den med ratta_verifikation i stället.",
        ));
    }
    let avrakningar: Vec<i64> = sqlx::query_scalar(
        "SELECT v.id FROM verifikation v WHERE v.ar_id = ? AND v.kalla = 'bokslut' AND v.rattar_id IS NULL \
           AND v.hanvisning LIKE 'Skatteavräkning %' \
           AND NOT EXISTS (SELECT 1 FROM verifikation x WHERE x.rattar_id = v.id) ORDER BY v.id DESC",
    )
    .bind(ar.id)
    .fetch_all(&mut *tx)
    .await?;
    let mut vandningar = Vec::new();
    for ver in avrakningar.into_iter().chain([skatt]) {
        let (vandning, _) = tjanst::ratta_tx(&mut tx, &konton, ctx, ver, Some(ar.slut_date()?), None, None).await?;
        vandningar.push(vandning);
    }
    tx.commit().await?;
    Ok(vandningar)
}

/// Det som ska gås igenom före årsavslutet, som (id, text).
pub const GENOMGANG: &[(&str, &str)] = &[
    ("varulager", "Varulagret är inventerat och bokfört på 1460. Förändringen mot förra året är bokförd."),
    ("periodisering", "Kostnader och intäkter på 7 000 kr eller mer som hör till ett annat år är periodiserade på 1790 eller 2990."),
    ("agarskuld", "Utlägg och lån på 2893 är genomgångna per person, och ingen person är skyldig bolaget pengar (21 kap. 1 § aktiebolagslagen)."),
    ("skattekonto", "Skattekontot (1630) är avstämt mot Skatteverket, med räntor på 8423 och 8314 och F-skatt på 2518."),
    ("kundfordringar", "Osäkra kundfordringar är prövade och nedskrivna när det behövs."),
    ("loner", "Löner, semesterlöneskuld och sociala avgifter är bokförda på rätt år, om bolaget har anställda."),
    ("skatt", "Periodiseringsfonder, tidigare underskott, skattemässiga justeringar och bolagsskatt är genomgångna."),
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Genomgang {
    /// När, i UTC
    pub tid: String,
    /// Användarnamnet
    pub av: String,
}

pub(crate) fn uppgift(ar: &Rakenskapsar, nyckel: &str) -> Option<Value> {
    serde_json::from_str::<Value>(&ar.uppgifter).ok()?.get(nyckel).cloned()
}

/// Årets sparade genomgång, om den är gjord.
pub fn genomgang(ar: &Rakenskapsar) -> Option<Genomgang> {
    serde_json::from_value(uppgift(ar, "genomgang")?).ok()
}

/// Sparar att bokslutet är genomgånget. Alla punkter ska vara med, också de som inte gäller bolaget.
pub async fn spara_genomgang(db: &Db, ctx: &ForetagCtx, ar_id: i64, klara: &[String]) -> Result<Genomgang> {
    krav_ab(db, ctx.id()).await?;
    let saknas: Vec<&str> =
        GENOMGANG.iter().map(|(id, _)| *id).filter(|id| !klara.iter().any(|k| k == id)).collect();
    if !saknas.is_empty() {
        return Err(Fel::regel(format!("Gå igenom alla punkter. Det här återstår: {}", saknas.join(", "))));
    }
    if let Some(okand) = klara.iter().find(|k| !GENOMGANG.iter().any(|(id, _)| id == k)) {
        return Err(Fel::regel(format!("Punkten {okand} finns inte")));
    }
    let mut tx = db.begin_handelse(ctx, "ab_spara_genomgang").await?;
    let ar = oppet_ar(&mut tx, ctx, ar_id).await?;
    let g = Genomgang {
        tid: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        av: ctx.actor.username.clone(),
    };
    spara_uppgift(&mut tx, ar.id, "genomgang", Some(serde_json::to_value(&g)?)).await?;
    tx.commit().await?;
    Ok(g)
}

/// Underlag till årsstämmans protokoll. Det som inte är registrerat är `None` och skrivs i för hand.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Stammoprotokoll {
    pub foretag: String,
    pub orgnr: String,
    pub ort: String,
    pub start: String,
    pub slut: String,
    pub datum: Option<String>,
    pub ordforande: Option<String>,
    pub justerare: Option<String>,
    pub till_forfogande_kr: i64,
    pub utdelning_kr: i64,
}

/// Uppgifterna som sparas på året när stämmans beslut bokförs.
pub(crate) fn stamma(datum: chrono::NaiveDate, utdelning: Ore, ver: &VerifikationMedRader, ordforande: &str, justerare: &str) -> Value {
    json!({
        "datum": datum.format("%Y-%m-%d").to_string(),
        "utdelning_ore": utdelning.raw(),
        "ver_id": ver.verifikation.id,
        "ordforande": ordforande.trim(),
        "justerare": justerare.trim(),
    })
}

/// Protokollet för stämman som behandlar `ar`. Beslutet räknas inte om verifikationen har rättats.
pub async fn stammoprotokoll(db: &Db, ar: &Rakenskapsar) -> Result<Stammoprotokoll> {
    krav_ab(db, ar.foretag_id).await?;
    let f = hamta_foretag(db, ar.foretag_id).await?;
    let mut stamma = uppgift(ar, "stamma").unwrap_or_default();
    if let Some(ver_id) = stamma["ver_id"].as_i64() {
        let (rattad,): (bool,) = sqlx::query_as("SELECT EXISTS (SELECT 1 FROM verifikation WHERE rattar_id = ?)")
            .bind(ver_id)
            .fetch_one(db.pool())
            .await?;
        if rattad {
            stamma = Value::Null;
        }
    }
    let mut fritt: Ore = tjanst::utgaende(db, ar).await?.range(2090..=2099).map(|(_, &o)| -o).sum();
    if !ar.stangt {
        fritt -= tjanst::resultat(db, ar.id).await?;
    }
    let ifyllt = |nyckel: &str| stamma[nyckel].as_str().filter(|s| !s.is_empty()).map(str::to_string);
    let kr = |ore: i64| avrunda_kvot(i128::from(ore), 100);
    // Före stämman gäller styrelsens förslag, om det finns ett
    let foreslagen = uppgift(ar, "disposition").and_then(|d| d["utdelning_kr"].as_i64()).unwrap_or(0);
    Ok(Stammoprotokoll {
        foretag: if f.i_likvidation { format!("{} i likvidation", f.namn) } else { f.namn },
        orgnr: f.orgnr,
        ort: if f.sate.is_empty() { f.ort } else { f.sate },
        start: ar.start.clone(),
        slut: ar.slut.clone(),
        datum: ifyllt("datum"),
        ordforande: ifyllt("ordforande"),
        justerare: ifyllt("justerare"),
        till_forfogande_kr: kr(fritt.raw()),
        utdelning_kr: stamma["utdelning_ore"].as_i64().map_or(foreslagen, kr),
    })
}

/// Årets sparade belopp, som {punkt: kronor}.
pub(crate) fn sparade_justeringar(ar: &Rakenskapsar) -> BTreeMap<String, i64> {
    let mut ut: BTreeMap<String, i64> =
        uppgift(ar, "ink2s").and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    if let Some(in_kr) = uppgift(ar, "underskott_in").and_then(|v| v.as_i64()) {
        ut.entry(crate::ink2::UNDERSKOTT.to_string()).or_insert(in_kr.max(0));
    }
    ut
}

/// Sparar skattemässiga justeringar i hela kronor. `None` går tillbaka till det beräknade beloppet.
pub async fn spara_justeringar(
    db: &Db,
    ctx: &ForetagCtx,
    ar_id: i64,
    belopp: &BTreeMap<String, Option<i64>>,
) -> Result<crate::ink2::Ink2Underlag> {
    krav_ab(db, ctx.id()).await?;
    for (punkt, kr) in belopp {
        let kand = crate::ink2::JUSTERINGAR.iter().any(|(p, ..)| p == punkt);
        if !kand || punkt == crate::ink2::SKATT {
            return Err(Fel::regel(format!("Punkten {punkt} finns inte eller räknas ur bokföringen")));
        }
        if kr.is_some_and(|kr| !(0..=1_000_000_000_000).contains(&kr)) {
            return Err(Fel::regel(format!("Beloppet på {punkt} skrivs utan minus, i hela kronor. Punkten avgör om det dras av.")));
        }
    }
    let mut tx = db.begin_handelse(ctx, "ab_spara_skattejusteringar").await?;
    let ar = oppet_ar(&mut tx, ctx, ar_id).await?;
    let mut sparade = sparade_justeringar(&ar);
    for (punkt, kr) in belopp {
        match kr {
            Some(kr) => sparade.insert(punkt.clone(), *kr),
            None => sparade.remove(punkt),
        };
    }
    let underskott = sparade.remove(crate::ink2::UNDERSKOTT);
    spara_uppgift(&mut tx, ar.id, "underskott_in", underskott.map(Value::from)).await?;
    spara_uppgift(&mut tx, ar.id, "ink2s", (!sparade.is_empty()).then(|| json!(sparade))).await?;
    tx.commit().await?;
    let ar: Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?").bind(ar.id).fetch_one(db.pool()).await?;
    crate::ink2::berakna(db, &ar).await
}
