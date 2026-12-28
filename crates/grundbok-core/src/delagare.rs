//! Delägare i handels- och kommanditbolag: ändringar, resultatfördelning och kapital.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;

use crate::bokslut::fordela_hb;
use crate::ctx::ForetagCtx;
use crate::db::{Db, SkrivTx};
use crate::foretag::{Delagare, Rakenskapsar};
use crate::kontoplan;
use crate::tjanst;
use crate::types::{Fel, Ore, Result};

/// Ändringar av en delägare. Det som är `None` behålls. Platsen styr kontona och kan inte bytas.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UppdateraDelagare {
    pub namn: Option<String>,
    /// `person` eller `foretag`
    pub slag: Option<String>,
    /// Bara i kommanditbolag: `komplementar` eller `kommanditdelagare`
    pub roll: Option<String>,
    pub insats_ore: Option<Ore>,
    pub nr: Option<String>,
    pub andel_t: Option<i64>,
    pub andel_n: Option<i64>,
}

/// En delägares del av årets resultat. Vinst är plus.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Resultatdel {
    pub delagare_id: i64,
    pub belopp: Ore,
}

/// Årets resultatfördelning. Vinst är plus.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Fordelning {
    pub ar_id: i64,
    pub resultat: Ore,
    pub bekraftad: bool,
    pub delar: Vec<Resultatdel>,
}

/// En delägares kapital under ett år. Plus är delägarens tillgodohavande.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Delagarkapital {
    pub delagare_id: i64,
    pub plats: u8,
    pub namn: String,
    pub borjan: Ore,
    pub uttag: Ore,
    pub insatt: Ore,
    pub resultat: Ore,
    pub slut: Ore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Kapital {
    pub ar_id: i64,
    /// Falskt när resultatet är fördelat efter andelarna men ingen har bekräftat det
    pub bekraftad: bool,
    pub delagare: Vec<Delagarkapital>,
}

pub(crate) async fn alla(conn: &mut SqliteConnection, foretag_id: i64) -> Result<Vec<Delagare>> {
    Ok(sqlx::query_as("SELECT * FROM delagare WHERE foretag_id = ? ORDER BY plats")
        .bind(foretag_id)
        .fetch_all(conn)
        .await?)
}

async fn hamta(tx: &mut SkrivTx<'_>, ctx: &ForetagCtx, delagare_id: i64) -> Result<Delagare> {
    sqlx::query_as("SELECT * FROM delagare WHERE id = ? AND foretag_id = ?")
        .bind(delagare_id)
        .bind(ctx.id())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| Fel::saknas("Delägaren finns inte"))
}

/// Varför delägaren inte kan tas bort, om den har använts.
pub(crate) async fn anvand(conn: &mut SqliteConnection, d: &Delagare) -> Result<Option<String>> {
    let bas = 2000 + 10 * d.plats;
    let (anvand,): (bool,) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM verifikationrad r JOIN verifikation v ON v.id = r.verifikation_id \
                        JOIN rakenskapsar a ON a.id = v.ar_id WHERE a.foretag_id = ?1 AND r.konto_id BETWEEN ?2 AND ?2 + 9) \
             OR EXISTS (SELECT 1 FROM ingaendebalans i JOIN rakenskapsar a ON a.id = i.ar_id \
                        WHERE a.foretag_id = ?1 AND i.ore <> 0 AND i.konto_id BETWEEN ?2 AND ?2 + 9) \
             OR EXISTS (SELECT 1 FROM underlag WHERE delagare_id = ?3) \
             OR EXISTS (SELECT 1 FROM rakenskapsar WHERE foretag_id = ?1 AND stangt = 1 \
                        AND json_extract(uppgifter, '$.fordelning.\"' || ?4 || '\"') IS NOT NULL)",
    )
    .bind(d.foretag_id)
    .bind(bas)
    .bind(d.id)
    .bind(d.plats)
    .fetch_one(conn)
    .await?;
    Ok(anvand.then(|| format!("{} finns i bokföringen och kan inte tas bort.", d.namn)))
}

pub async fn uppdatera(
    db: &Db,
    ctx: &ForetagCtx,
    delagare_id: i64,
    andring: &UppdateraDelagare,
) -> Result<Delagare> {
    let mut tx = db.begin_handelse(ctx, "uppdatera_delagare").await?;
    let fore = hamta(&mut tx, ctx, delagare_id).await?;
    let (form, stangda, ar_borjar, annat_ar): (String, bool, i64, bool) = sqlx::query_as(
        "SELECT f.form, EXISTS (SELECT 1 FROM rakenskapsar WHERE foretag_id = f.id AND stangt = 1), \
                f.ar_borjar, EXISTS (SELECT 1 FROM rakenskapsar WHERE foretag_id = f.id AND slut NOT LIKE '%-12-31') \
         FROM foretag f WHERE f.id = ?",
    )
    .bind(ctx.id())
    .fetch_one(&mut *tx)
    .await?;

    let ny = |ny: &Option<String>, fore: &str| ny.as_deref().unwrap_or(fore).trim().to_string();
    let namn = ny(&andring.namn, &fore.namn);
    let slag = ny(&andring.slag, &fore.slag);
    let roll = ny(&andring.roll, &fore.roll);
    let insats = andring.insats_ore.map_or(fore.insats_ore, |o| o.raw());
    let (andel_t, andel_n) = (andring.andel_t.unwrap_or(fore.andel_t), andring.andel_n.unwrap_or(fore.andel_n));
    if namn.is_empty() {
        return Err(Fel::regel("Ange delägarens namn"));
    }
    if !matches!(slag.as_str(), "person" | "foretag") {
        return Err(Fel::regel("Ogiltigt delägarslag (välj person eller foretag)"));
    }
    if slag != fore.slag && stangda {
        return Err(Fel::regel("Delägaren kan inte byta mellan person och företag efter det första årsavslutet"));
    }
    if slag == "person" && (ar_borjar != 1 || annat_ar) {
        return Err(Fel::regel(
            "Ett handels- eller kommanditbolag med en fysisk person som delägare har kalenderår (3 kap. 1 § BFL). \
             Ändra räkenskapsåret så att det slutar den 31 december först.",
        ));
    }
    if roll != fore.roll && (form != "kb" || !matches!(roll.as_str(), "komplementar" | "kommanditdelagare")) {
        return Err(Fel::regel("Rollen är komplementar eller kommanditdelagare, och finns bara i kommanditbolag"));
    }
    if roll == "kommanditdelagare" && insats <= 0 {
        return Err(Fel::regel("En kommanditdelägare måste ha ett insatsbelopp större än noll"));
    }
    if andel_t <= 0 || andel_n <= 0 || andel_t > andel_n {
        return Err(Fel::regel("Andelen skrivs som ett bråk, till exempel 1/2"));
    }
    let d = sqlx::query_as(
        "UPDATE delagare SET namn = ?, slag = ?, roll = ?, insats_ore = ?, nr = ?, andel_t = ?, andel_n = ? \
         WHERE id = ? RETURNING *",
    )
    .bind(namn)
    .bind(slag)
    .bind(roll)
    .bind(insats)
    .bind(ny(&andring.nr, &fore.nr))
    .bind(andel_t)
    .bind(andel_n)
    .bind(fore.id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(d)
}

/// Tar bort en delägare som aldrig har använts.
pub async fn ta_bort(db: &Db, ctx: &ForetagCtx, delagare_id: i64) -> Result<()> {
    let mut tx = db.begin_handelse(ctx, "ta_bort_delagare").await?;
    let d = hamta(&mut tx, ctx, delagare_id).await?;
    if let Some(orsak) = anvand(&mut tx, &d).await? {
        return Err(Fel::konflikt(orsak));
    }
    sqlx::query("DELETE FROM delagare WHERE id = ?").bind(d.id).execute(&mut *tx).await?;
    tx.commit().await
}

/// Den bekräftade fördelningen per plats, som resultatet är bokfört (vinst är minus).
/// Gäller bara så länge resultatet och delägarna är desamma.
pub(crate) fn bekraftad(ar: &Rakenskapsar, delagare: &[Delagare], res: Ore) -> Option<BTreeMap<u8, Ore>> {
    let uppgifter: serde_json::Value = serde_json::from_str(&ar.uppgifter).ok()?;
    let delar: BTreeMap<u8, i64> = serde_json::from_value(uppgifter.get("fordelning")?.clone()).ok()?;
    let galler = !delar.is_empty()
        && delar.values().try_fold(0_i64, |s, v| s.checked_add(*v)) == Some(res.raw())
        && delar.keys().copied().eq(delagare.iter().map(|d| d.plats as u8));
    galler.then(|| delar.into_iter().map(|(plats, ore)| (plats, Ore(ore))).collect())
}

/// Bekräftad fördelning om den finns, annars efter andelarna.
pub(crate) fn fordela(ar: &Rakenskapsar, delagare: &[Delagare], res: Ore) -> BTreeMap<u8, Ore> {
    bekraftad(ar, delagare, res).unwrap_or_else(|| fordela_hb(delagare, res))
}

/// Bekräftar hur årets resultat fördelas. Utan `delar` gäller andelarna.
pub async fn bekrafta_fordelning(
    db: &Db,
    ctx: &ForetagCtx,
    ar_id: i64,
    delar: Option<&[Resultatdel]>,
) -> Result<Fordelning> {
    let mut tx = db.begin_handelse(ctx, "bekrafta_resultatfordelning").await?;
    let ar: Rakenskapsar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ? AND foretag_id = ?")
        .bind(ar_id)
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Räkenskapsåret finns inte"))?;
    if ar.stangt {
        return Err(Fel::konflikt("Räkenskapsåret är redan avslutat"));
    }
    let delagare = alla(&mut tx, ctx.id()).await?;
    if delagare.is_empty() {
        return Err(Fel::regel("Lägg till delägarna först"));
    }
    let res = tjanst::resultat_tx(&mut tx, ar.id).await?;
    let per_plats = match delar {
        None => fordela_hb(&delagare, res),
        Some(delar) => {
            let mut ut = BTreeMap::new();
            for del in delar {
                let d = delagare
                    .iter()
                    .find(|d| d.id == del.delagare_id)
                    .ok_or_else(|| Fel::saknas("Delägaren finns inte"))?;
                if ut.insert(d.plats as u8, -del.belopp).is_some() {
                    return Err(Fel::regel(format!("{} står med två gånger", d.namn)));
                }
            }
            if ut.len() != delagare.len() {
                return Err(Fel::regel("Ange ett belopp för varje delägare. Det får vara noll."));
            }
            let summa = ut.values().try_fold(0_i64, |s, o: &Ore| s.checked_add(o.raw()));
            if summa != Some(res.raw()) {
                return Err(Fel::regel(format!(
                    "Fördelningen ska tillsammans bli årets resultat, {} kr",
                    (-res).kr()
                )));
            }
            ut
        }
    };
    let sparas: BTreeMap<String, i64> = per_plats.iter().map(|(plats, ore)| (plats.to_string(), ore.raw())).collect();
    // `|| ''` gör svaret till vanlig text. Annars loggas det som ett objekt och kan inte ångras.
    sqlx::query("UPDATE rakenskapsar SET uppgifter = json_set(uppgifter, '$.fordelning', json(?)) || '' WHERE id = ?")
        .bind(serde_json::to_string(&sparas)?)
        .bind(ar.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Fordelning {
        ar_id: ar.id,
        resultat: -res,
        bekraftad: true,
        delar: delagare
            .iter()
            .map(|d| Resultatdel { delagare_id: d.id, belopp: -per_plats.get(&(d.plats as u8)).copied().unwrap_or(Ore::ZERO) })
            .collect(),
    })
}

/// Det som hindrar årsavslutet i ett handels- eller kommanditbolag.
pub(crate) async fn arsavslut_hinder(conn: &mut SqliteConnection, ar: &Rakenskapsar) -> Result<Vec<String>> {
    let delagare = alla(&mut *conn, ar.foretag_id).await?;
    let mut hinder = Vec::new();
    if delagare.len() < 2 {
        hinder.push("Bolaget ska ha minst två delägare.".to_string());
    }
    let namnare: i128 = delagare.iter().map(|d| i128::from(d.andel_n)).product();
    let summa: i128 = delagare.iter().map(|d| i128::from(d.andel_t) * (namnare / i128::from(d.andel_n))).sum();
    if !delagare.is_empty() && summa != namnare {
        hinder.push("Delägarnas andelar ska tillsammans bli hela bolaget.".to_string());
    }
    let res = tjanst::resultat_tx(conn, ar.id).await?;
    if !delagare.is_empty() && !res.is_zero() && bekraftad(ar, &delagare, res).is_none() {
        hinder.push(format!(
            "Fördelningen av årets resultat, {} kr, är inte bekräftad.",
            (-res).kr()
        ));
    }
    Ok(hinder)
}

/// Delägarnas resultat per plats, som det är bokfört. I ett avslutat år läses det från delägarnas konton.
pub(crate) async fn arets_delar(db: &Db, ar: &Rakenskapsar, delagare: &[Delagare], res: Ore) -> Result<BTreeMap<u8, Ore>> {
    if !ar.stangt {
        return Ok(fordela(ar, delagare, res));
    }
    let rorelser = tjanst::rorelser(db, ar.id, None, None, false).await?;
    Ok(delagare
        .iter()
        .map(|d| {
            let plats = d.plats as u8;
            let ore = kontoplan::delagarkonto(plats, "resultat").and_then(|k| rorelser.get(&k)).copied();
            (plats, ore.unwrap_or(Ore::ZERO))
        })
        .collect())
}

/// Varje delägares kapital under året. Före årsavslutet är resultatet fördelat preliminärt.
pub async fn kapital(db: &Db, ctx: &ForetagCtx, ar: &Rakenskapsar) -> Result<Kapital> {
    let mut conn = db.pool().acquire().await?;
    let delagare = alla(&mut conn, ctx.id()).await?;
    drop(conn);
    let ib = tjanst::ingaende(db, ar).await?;
    let rorelser = tjanst::rorelser(db, ar.id, None, None, false).await?;
    let res = tjanst::resultat(db, ar.id).await?;
    let delar = arets_delar(db, ar, &delagare, res).await?;
    let rader = delagare
        .iter()
        .map(|d| {
            let plats = d.plats as u8;
            let bas = 2000 + 10 * u16::from(plats);
            let summa = |saldon: &BTreeMap<u16, Ore>, konton: &[u16]| -> Ore {
                -konton.iter().filter_map(|n| saldon.get(&(bas + n))).copied().sum::<Ore>()
            };
            let borjan = summa(&ib, &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
            let uttag = summa(&rorelser, &[1, 2, 3, 4, 5]);
            let insatt = summa(&rorelser, &[0, 6, 7, 8]);
            let resultat = -delar.get(&plats).copied().unwrap_or(Ore::ZERO);
            Delagarkapital {
                delagare_id: d.id,
                plats,
                namn: d.namn.clone(),
                borjan,
                uttag,
                insatt,
                resultat,
                slut: borjan + uttag + insatt + resultat,
            }
        })
        .collect();
    Ok(Kapital { ar_id: ar.id, bekraftad: ar.stangt || bekraftad(ar, &delagare, res).is_some(), delagare: rader })
}

/// Delar ett belopp i samma förhållande som årets resultat. Går det inte används andelarna.
pub(crate) fn dela_som_resultatet(delagare: &[Delagare], delar: &BTreeMap<u8, Ore>, res: Ore, belopp: Ore) -> BTreeMap<u8, Ore> {
    let samma_tecken = delar.values().all(|o| o.is_zero() || (o.raw() > 0) == (res.raw() > 0));
    if res.is_zero() || !samma_tecken || delar.values().copied().sum::<Ore>() != res {
        return fordela_hb(delagare, belopp);
    }
    let vikter: Vec<Delagare> = delagare
        .iter()
        .map(|d| Delagare {
            andel_t: delar.get(&(d.plats as u8)).map_or(0, |o| o.raw().abs()),
            andel_n: 1,
            ..d.clone()
        })
        .collect();
    fordela_hb(&vikter, belopp)
}

/// Uppgifter för att bokföra ett eget uttag i enskild firma, handelsbolag eller kommanditbolag.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EgetUttag {
    pub datum: chrono::NaiveDate,
    pub belopp_ore: Ore,
    #[serde(default)]
    pub bankkonto: Option<u16>,
    #[serde(default)]
    pub delagare_id: Option<i64>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub bankrad_id: Option<i64>,
}

async fn forbered_eget_uttag(
    conn: &mut SqliteConnection,
    ctx: &ForetagCtx,
    uttag: &EgetUttag,
) -> Result<tjanst::NyVerifikation> {
    if uttag.belopp_ore.raw() <= 0 {
        return Err(Fel::regel("Beloppet måste vara större än noll"));
    }
    let (form_str,): (String,) = sqlx::query_as("SELECT form FROM foretag WHERE id = ?")
        .bind(ctx.id())
        .fetch_one(&mut *conn)
        .await?;
    let form = crate::types::Bolagsform::parse(&form_str)?;

    let (uttagskonto, motpart, standard_text) = match form {
        crate::types::Bolagsform::Ab => {
            return Err(Fel::regel(
                "Aktiebolag gör inte egna uttag. Ta ut lön eller utdelning i stället.",
            ));
        }
        crate::types::Bolagsform::Enskild => (2013_u16, "Eget uttag".to_string(), "Eget uttag".to_string()),
        crate::types::Bolagsform::Hb | crate::types::Bolagsform::Kb => {
            let did = uttag
                .delagare_id
                .ok_or_else(|| Fel::regel("Välj vilken delägare som gör uttaget"))?;
            let d: Delagare = sqlx::query_as("SELECT * FROM delagare WHERE id = ? AND foretag_id = ?")
                .bind(did)
                .bind(ctx.id())
                .fetch_optional(&mut *conn)
                .await?
                .ok_or_else(|| Fel::saknas("Delägaren finns inte"))?;
            let plats = u8::try_from(d.plats).map_err(|_| Fel::regel("Ogiltig delägarplats"))?;
            let konto = kontoplan::delagarkonto(plats, "uttag")
                .ok_or_else(|| Fel::regel("Ogiltig delägarplats (måste vara 1–4)"))?;
            let namn = d.namn.clone();
            (konto, namn.clone(), format!("Eget uttag, {namn}"))
        }
    };

    let bankkonto = if let Some(bid) = uttag.bankrad_id {
        let rad: Option<(String, i64, i64)> = sqlx::query_as(
            "SELECT t.status, t.ore, i.konto_id \
             FROM banktransaktion t JOIN bankimport i ON i.id = t.imp_id \
             WHERE t.id = ? AND i.foretag_id = ?",
        )
        .bind(bid)
        .bind(ctx.id())
        .fetch_optional(&mut *conn)
        .await?;
        let Some((status, rad_ore, imp_konto)) = rad else {
            return Err(Fel::saknas("Bankraden finns inte"));
        };
        if status != "ny" {
            return Err(Fel::konflikt("Bankraden är redan hanterad"));
        }
        if rad_ore >= 0 {
            return Err(Fel::regel("Bankraden är en insättning och kan inte bokföras som eget uttag"));
        }
        if -rad_ore != uttag.belopp_ore.raw() {
            return Err(Fel::regel(format!(
                "Bankraden är på {} kr men uttaget är på {} kr",
                Ore(-rad_ore).kr(),
                uttag.belopp_ore.kr()
            )));
        }
        let imp_konto = u16::try_from(imp_konto).map_err(|_| Fel::regel("Ogiltigt bankkonto på bankraden"))?;
        if let Some(valt) = uttag.bankkonto {
            if valt != imp_konto {
                return Err(Fel::regel(format!(
                    "Bankraden hör till konto {imp_konto}, inte {valt}"
                )));
            }
        }
        imp_konto
    } else {
        uttag.bankkonto.unwrap_or(kontoplan::BANK)
    };
    if !(1900..=1999).contains(&bankkonto) {
        return Err(Fel::regel("Välj ett bank- eller kassakonto (1900–1999)"));
    }

    let text = if uttag.text.trim().is_empty() {
        standard_text
    } else {
        uttag.text.trim().to_string()
    };
    Ok(tjanst::NyVerifikation {
        datum: uttag.datum,
        text,
        motpart,
        hanvisning: String::new(),
        kalla: if uttag.bankrad_id.is_some() { "bank" } else { "manuell" }.to_string(),
        rader: vec![
            tjanst::NyRad { konto: uttagskonto, ore: uttag.belopp_ore },
            tjanst::NyRad { konto: bankkonto, ore: -uttag.belopp_ore },
        ],
        rattar_id: None,
        i_last_period: false,
    })
}

/// Provkör ett eget uttag utan att spara något i databasen.
pub async fn provkor_eget_uttag(
    db: &Db,
    ctx: &ForetagCtx,
    uttag: &EgetUttag,
) -> Result<tjanst::ProvkorResultat> {
    let ny = {
        let mut conn = db.pool().acquire().await?;
        forbered_eget_uttag(&mut conn, ctx, uttag).await?
    };
    tjanst::provkor(db, ctx, &ny).await
}

/// Bokför ett eget uttag (och kopplar eventuell bankrad så att den inte bokförs två gånger).
pub async fn bokfor_eget_uttag(
    db: &Db,
    ctx: &ForetagCtx,
    uttag: &EgetUttag,
) -> Result<tjanst::VerifikationMedRader> {
    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "bokfor_eget_uttag").await?;
    let ny = forbered_eget_uttag(&mut tx, ctx, uttag).await?;
    let ver = tjanst::bokfor_tx(&mut tx, &konton, ctx, &ny).await?;
    if let Some(bid) = uttag.bankrad_id {
        crate::bank::koppla_bankrad_tx(&mut tx, ctx, bid, ver.verifikation.id).await?;
    }
    tx.commit().await?;
    Ok(ver)
}
