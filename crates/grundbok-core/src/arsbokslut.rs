//! Förenklat årsbokslut enligt BFNAR 2006:1 (K1), bilaga 2 (NE-bilagans rutor B1–B16, R1–R11, U1–U4).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::delagare::{self, Kapital};
use crate::filstore::FileStore;
use crate::foretag::{alla_konton, hamta_foretag, Rakenskapsar};
use crate::k2_ab;
use crate::pdf;
use crate::rapporter::{self, BalansRapport, ResultatRapport};
use crate::tjanst;
use crate::types::{avrunda_kvot, Bolagsform, Fel, Ore, Result};

const TILLGANGAR: &[&str] = &["B1", "B2", "B3", "B4", "B5", "B6", "B7", "B8", "B9"];
const SKULDER: &[&str] = &["B13", "B14", "B15", "B16"];
const INTAKTER: &[&str] = &["R1", "R2", "R3", "R4"];
const KOSTNADER: &[&str] = &["R5", "R6", "R7", "R8", "R9", "R10"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct K1KontoPost {
    pub konto: u16,
    pub namn: String,
    pub ore: Ore,
}

/// Tilläggsupplysningar U1–U4 för förenklat årsbokslut (enskild firma, BFNAR 2006:1).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpplysningarK1 {
    #[serde(default)]
    pub u1: String,
    #[serde(default)]
    pub u2: String,
    #[serde(default)]
    pub u3: String,
    #[serde(default)]
    pub u4: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForenklatArsbokslut {
    pub ar: String,
    /// Belopp i hela kronor per ruta (`B1..B16`, `R1..R11`, `tillgangar`).
    pub rutor: BTreeMap<String, i64>,
    pub konton: BTreeMap<String, Vec<K1KontoPost>>,
    pub fel: Vec<String>,
    #[serde(default)]
    pub varningar: Vec<String>,
    #[serde(default)]
    pub upplysningar: UpplysningarK1,
}

/// Årsbokslut enligt 6 kap. 4 § BFL för handels- och kommanditbolag (utan juridisk person som delägare).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HbArsbokslut {
    pub ar: String,
    pub start: String,
    pub slut: String,
    pub foretag_namn: String,
    pub orgnr: String,
    pub resultat: ResultatRapport,
    pub balans: BalansRapport,
    pub kapital: Kapital,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct SparatArsbokslut {
    pub id: i64,
    pub foretag_id: i64,
    pub slag: String,
    pub ar_id: i64,
    pub rutor: String,
    pub pdf: String,
    pub pdf_sha256: String,
    pub undertecknat_id: Option<i64>,
    pub skapad: String,
    pub skapad_av_id: i64,
}

/// Koppling konto → K1/NE-ruta. `None` betyder att kontot inte får användas i ett förenklat årsbokslut.
pub fn ruta(konto: u16, ore: i64, momskod: &str) -> Option<&'static str> {
    let k2 = konto / 100;
    let k3 = konto / 10;
    if konto < 2000 {
        if konto == 1291 || matches!(k3, 113 | 114 | 118) {
            return Some("B3");
        }
        return Some(match k2 {
            10 => "B1",
            11 => "B2",
            12 => "B4",
            13 => "B5",
            14 => "B6",
            15 => "B7",
            19 => "B9",
            _ => "B8",
        });
    }
    if konto < 3000 {
        if k2 == 20 {
            return Some("B10");
        }
        if matches!(k2, 21 | 22) {
            return None; // Obeskattade reserver och avsättningar är inte tillåtna i K1
        }
        if k2 == 23 || matches!(k3, 241 | 248) {
            return Some("B13");
        }
        if (244..=247).contains(&k3) && k3 != 245 {
            return Some("B15");
        }
        return Some(if matches!(k2, 25..=27) { "B14" } else { "B16" });
    }
    if konto < 4000 {
        if konto == 3200 {
            return Some("R3");
        }
        return Some(if momskod == "42" || konto == 3100 || (k2 == 39 && momskod.is_empty()) {
            "R2"
        } else {
            "R1"
        });
    }
    if konto < 5000 {
        return Some("R5");
    }
    if konto < 7000 {
        return Some("R6");
    }
    if konto < 7700 {
        return Some("R7");
    }
    if konto < 7900 {
        return Some(if matches!(k3, 772 | 777 | 782 | 784) {
            "R9"
        } else if matches!(k3, 774 | 779) {
            "R8"
        } else {
            "R10"
        });
    }
    if konto < 8000 {
        return Some(if k3 == 797 { "R6" } else { "R8" });
    }
    if k3 == 885 {
        return Some("R10");
    }
    Some(if ore < 0 { "R4" } else { "R8" })
}

/// Beräknar hela det förenklade årsbokslutet (K1/NE) för ett räkenskapsår (bara enskild firma, 6 kap. 3 § BFL).
pub async fn berakna(db: &Db, ar: &Rakenskapsar) -> Result<ForenklatArsbokslut> {
    let foretag = hamta_foretag(db, ar.foretag_id).await?;
    if foretag.bolagsform() != Bolagsform::Enskild {
        return Err(Fel::regel(
            "Förenklat årsbokslut (K1) får bara upprättas av enskild firma (6 kap. 3 § BFL).",
        ));
    }
    let alla = alla_konton(db, ar.foretag_id).await?;
    let mut saldon: BTreeMap<u16, Ore> = BTreeMap::new();
    for (k, v) in tjanst::utgaende(db, ar).await? {
        if k < 3000 {
            saldon.insert(k, v);
        }
    }
    for (k, v) in tjanst::rorelser(db, ar.id, None, None, true).await? {
        if (3000..8990).contains(&k) {
            saldon.insert(k, v);
        }
    }

    let mut konton: BTreeMap<String, Vec<K1KontoPost>> = BTreeMap::new();
    let mut fel = Vec::new();
    for (k, ore) in saldon {
        let (namn, momskod) = alla
            .get(&k)
            .map(|c| (c.namn.clone(), c.momskod.as_str()))
            .unwrap_or_else(|| (String::new(), ""));
        match ruta(k, ore.raw(), momskod) {
            None => fel.push(format!(
                "Konto {k} får inte användas i ett förenklat årsbokslut (obeskattade reserver / avsättningar)."
            )),
            Some(r) => konton
                .entry(r.to_string())
                .or_default()
                .push(K1KontoPost { konto: k, namn, ore }),
        }
    }

    // Övertrasserad bank flyttas från B9 (tillgång) till B13 (låneskuld)
    if let Some(b9) = konton.get_mut("B9") {
        let mut neg = Vec::new();
        b9.retain(|p| {
            if p.ore.raw() < 0 {
                neg.push(p.clone());
                false
            } else {
                true
            }
        });
        if !neg.is_empty() {
            konton.entry("B13".to_string()).or_default().extend(neg);
        }
    }

    // Skatte-/momsfordran (positivt saldo på B14) flyttas till B8 (övriga fordringar)
    let b14_sum: i64 = konton
        .get("B14")
        .map(|v| v.iter().map(|p| p.ore.raw()).sum())
        .unwrap_or(0);
    if b14_sum > 0 {
        if let Some(poster) = konton.remove("B14") {
            konton.entry("B8".to_string()).or_default().extend(poster);
        }
    }

    let mut rutor: BTreeMap<String, i64> = BTreeMap::new();
    for &r in TILLGANGAR
        .iter()
        .chain(SKULDER)
        .chain(INTAKTER)
        .chain(KOSTNADER)
        .chain(["B10"].iter())
    {
        let ore: i64 = konton
            .get(r)
            .map(|v| v.iter().map(|p| p.ore.raw()).sum())
            .unwrap_or(0);
        let tecken = if TILLGANGAR.contains(&r) || KOSTNADER.contains(&r) {
            ore
        } else {
            -ore
        };
        rutor.insert(r.to_string(), avrunda_kvot(i128::from(tecken), 100));
    }

    let tillgangar: i64 = TILLGANGAR.iter().map(|r| rutor[*r]).sum();
    let skulder_sum: i64 = SKULDER.iter().map(|r| rutor[*r]).sum();
    rutor.insert("tillgangar".to_string(), tillgangar);
    // B10 balanserar alltid tillgångar minus skulder efter heltalsavrundning
    rutor.insert("B10".to_string(), tillgangar - skulder_sum);

    let int_sum: i64 = INTAKTER.iter().map(|r| rutor[*r]).sum();
    let kost_sum: i64 = KOSTNADER.iter().map(|r| rutor[*r]).sum();
    rutor.insert("R11".to_string(), int_sum - kost_sum);

    konton.retain(|_, v| !v.is_empty());

    let mut varningar = Vec::new();
    let oms = crate::bokslut::nettoomsattning(db, ar.id).await?;
    if oms.raw() > crate::bokslut::TRE_MILJONER_ORE {
        varningar.push(format!(
            "Årets nettoomsättning ({} kr) överstiger 3 000 000 kr. Förenklat årsbokslut (K1) får bara \
             upprättas när nettoomsättningen normalt uppgår till högst 3 miljoner kronor (6 kap. 3 § BFL).",
            oms.kr()
        ));
    }

    Ok(ForenklatArsbokslut {
        ar: ar.etikett(),
        rutor,
        konton,
        fel,
        varningar,
        upplysningar: UpplysningarK1::default(),
    })
}

/// Beräknar årsbokslut enligt 6 kap. 4 § BFL för handels- och kommanditbolag med enbart fysiska delägare.
/// Har bolaget en juridisk person som delägare krävs årsredovisning enligt 6 kap. 1 § 2 p. BFL.
pub async fn berakna_hb(db: &Db, ctx: &ForetagCtx, ar: &Rakenskapsar) -> Result<HbArsbokslut> {
    let foretag = hamta_foretag(db, ctx.id()).await?;
    if !matches!(foretag.bolagsform(), Bolagsform::Hb | Bolagsform::Kb) {
        return Err(Fel::regel("Årsbokslut för handelsbolag gäller bara handels- och kommanditbolag."));
    }
    let (juridisk_delagare,): (bool,) =
        sqlx::query_as("SELECT EXISTS (SELECT 1 FROM delagare WHERE foretag_id = ? AND slag = 'foretag')")
            .bind(ctx.id())
            .fetch_one(db.pool())
            .await?;
    if juridisk_delagare {
        return Err(Fel::regel(
            "Ett handels- eller kommanditbolag med en juridisk person som delägare ska upprätta \
             årsredovisning (6 kap. 1 § BFL), inte årsbokslut. Årsredovisning för HB/KB stöds inte ännu.",
        ));
    }
    let resultat = rapporter::resultatrapport(db, ar).await?;
    let balans = rapporter::balansrapport(db, ar).await?;
    let kapital = delagare::kapital(db, ctx, ar).await?;
    Ok(HbArsbokslut {
        ar: ar.etikett(),
        start: ar.start.clone(),
        slut: ar.slut.clone(),
        foretag_namn: foretag.namn,
        orgnr: foretag.orgnr,
        resultat,
        balans,
        kapital,
    })
}

/// Upprättar och sparar årsbokslut/årsredovisning för ett stängt räkenskapsår med PDF och SHA-256.
pub async fn uppratta(
    db: &Db,
    store: &FileStore,
    ctx: &ForetagCtx,
    ar: &Rakenskapsar,
    upplysningar: Option<&UpplysningarK1>,
) -> Result<SparatArsbokslut> {
    uppratta_med_anstallda(db, store, ctx, ar, upplysningar, None).await
}

/// Som [`uppratta`], men tar även `medelantal_anstallda` för Not 3 i K2-årsredovisning (AB).
pub async fn uppratta_med_anstallda(
    db: &Db,
    store: &FileStore,
    ctx: &ForetagCtx,
    ar: &Rakenskapsar,
    upplysningar: Option<&UpplysningarK1>,
    medelantal_anstallda: Option<u32>,
) -> Result<SparatArsbokslut> {
    if ar.foretag_id != ctx.id() {
        return Err(Fel::saknas("Räkenskapsåret finns inte"));
    }
    if !ar.stangt {
        return Err(Fel::regel(
            "Räkenskapsåret måste stängas med årsavslut innan årsbokslut kan upprättas.",
        ));
    }

    neka_om_undertecknat(&mut *db.pool().acquire().await?, ctx.id(), ar.id).await?;

    let foretag = hamta_foretag(db, ctx.id()).await?;
    let (slag, rutor_json, pdf_bytes) = match foretag.bolagsform() {
        Bolagsform::Ab => {
            if upplysningar.is_some() {
                return Err(Fel::regel("Upplysningarna U1–U4 hör till förenklat årsbokslut, inte till årsredovisning"));
            }
            let k2 = k2_ab::berakna_med_anstallda(db, ar, medelantal_anstallda).await?;
            if k2.medelantal_anstallda.is_none() {
                return Err(Fel::regel(
                    "Det finns bokförda lönekostnader under året. Ange medelantal_anstallda för Not 3 i årsredovisningen (ÅRL 5 kap. 20 §).",
                ));
            }
            let bytes = pdf::k2_arsredovisning_pdf(&k2)?;
            ("arsredovisning", serde_json::to_string(&k2)?, bytes)
        }
        Bolagsform::Enskild => {
            if medelantal_anstallda.is_some() {
                return Err(Fel::regel("medelantal_anstallda gäller bara K2-årsredovisning för aktiebolag"));
            }
            let mut k1 = berakna(db, ar).await?;
            if !k1.fel.is_empty() {
                return Err(Fel::regel(k1.fel.join(" ")));
            }
            if let Some(u) = upplysningar {
                k1.upplysningar = u.clone();
            }
            let bytes = pdf::arsbokslut_pdf(&foretag, &k1)?;
            ("forenklat", serde_json::to_string(&k1)?, bytes)
        }
        Bolagsform::Hb | Bolagsform::Kb => {
            if medelantal_anstallda.is_some() {
                return Err(Fel::regel("medelantal_anstallda gäller bara K2-årsredovisning för aktiebolag"));
            }
            if upplysningar.is_some() {
                return Err(Fel::regel(
                    "Upplysningarna U1–U4 hör till förenklat årsbokslut för enskild firma, inte till handels- eller kommanditbolag",
                ));
            }
            let hb = berakna_hb(db, ctx, ar).await?;
            let bytes = pdf::hb_arsbokslut_pdf(&hb)?;
            ("arsbokslut", serde_json::to_string(&hb)?, bytes)
        }
    };

    let rel_path = format!(
        "foretag_{}/arsbokslut/arsbokslut_{}_{}.pdf",
        ctx.id(),
        ar.id,
        chrono::Utc::now().timestamp_millis()
    );
    let sparad = store.write_atomic(&rel_path, &pdf_bytes)?;

    let mut tx = db.begin_handelse(ctx, "uppratta_arsbokslut").await?;
    neka_om_undertecknat(&mut tx, ctx.id(), ar.id).await?;

    let res = sqlx::query(
        "INSERT INTO arsbokslut (foretag_id, slag, ar_id, rutor, pdf, pdf_sha256, skapad_av_id) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(ctx.id())
    .bind(slag)
    .bind(ar.id)
    .bind(&rutor_json)
    .bind(&sparad.rel_path)
    .bind(&sparad.sha256)
    .bind(ctx.actor.user_id)
    .execute(&mut *tx)
    .await?;

    let row: SparatArsbokslut = sqlx::query_as("SELECT * FROM arsbokslut WHERE id = ?")
        .bind(res.last_insert_rowid())
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(row)
}

async fn neka_om_undertecknat(conn: &mut sqlx::SqliteConnection, foretag_id: i64, ar_id: i64) -> Result<()> {
    let last: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM arsbokslut WHERE foretag_id = ? AND ar_id = ? AND undertecknat_id IS NOT NULL LIMIT 1",
    )
    .bind(foretag_id)
    .bind(ar_id)
    .fetch_optional(&mut *conn)
    .await?;
    if last.is_some() {
        return Err(Fel::konflikt("Årsbokslutet för räkenskapsåret är redan undertecknat och låst."));
    }
    Ok(())
}

/// Kopplar det uppladdade, undertecknade exemplaret till ett upprättat årsbokslut och låser det.
pub async fn koppla_undertecknat(
    db: &Db,
    ctx: &ForetagCtx,
    arsbokslut_id: i64,
    underlag_id: i64,
) -> Result<SparatArsbokslut> {
    let mut tx = db.begin_handelse(ctx, "underteckna_arsbokslut").await?;
    let bef: SparatArsbokslut =
        sqlx::query_as("SELECT * FROM arsbokslut WHERE id = ? AND foretag_id = ?")
            .bind(arsbokslut_id)
            .bind(ctx.id())
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| Fel::saknas("Årsbokslutet finns inte"))?;
    neka_om_undertecknat(&mut tx, ctx.id(), bef.ar_id).await?;
    // Exemplaret är en bilaga. Annars räknas det som ett obokfört kvitto och hindrar nästa årsavslut.
    crate::underlag::markera_bilaga_tx(&mut tx, ctx, underlag_id, Some("Undertecknat årsbokslut")).await?;

    sqlx::query("UPDATE arsbokslut SET undertecknat_id = ? WHERE id = ?")
        .bind(underlag_id)
        .bind(bef.id)
        .execute(&mut *tx)
        .await?;
    let uppd: SparatArsbokslut = sqlx::query_as("SELECT * FROM arsbokslut WHERE id = ?")
        .bind(bef.id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(uppd)
}

/// Listar upprättade årsbokslut för ett företag.
pub async fn lista(db: &Db, foretag_id: i64) -> Result<Vec<SparatArsbokslut>> {
    let rows: Vec<SparatArsbokslut> =
        sqlx::query_as("SELECT * FROM arsbokslut WHERE foretag_id = ? ORDER BY id DESC")
            .bind(foretag_id)
            .fetch_all(db.pool())
            .await?;
    Ok(rows)
}

/// Hämtar ett enskilt upprättat årsbokslut.
pub async fn hamta(db: &Db, foretag_id: i64, id: i64) -> Result<SparatArsbokslut> {
    sqlx::query_as("SELECT * FROM arsbokslut WHERE id = ? AND foretag_id = ?")
        .bind(id)
        .bind(foretag_id)
        .fetch_optional(db.pool())
        .await?
        .ok_or_else(|| Fel::saknas("Årsbokslutet finns inte"))
}
