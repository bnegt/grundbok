//! Konteringsmallar för återkommande verifikationer (#317).
//!
//! En mall bokför aldrig själv – den beräknar balanserade rader (med avrundningsöre på en bestämd
//! rad) som användaren granskar och kan ändra innan bokföring. En ändrad mall påverkar aldrig
//! redan bokförda verifikationer.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use sqlx::FromRow;

use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::foretag;
use crate::types::{Bolagsform, Fel, Result};

/// En rad i en konteringsmall.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "slag", rename_all = "snake_case")]
pub enum MallRad {
    /// Fast belopp i ören (positivt = debet, negativt = kredit).
    Fast {
        konto: u16,
        ore: i64,
        #[serde(default)]
        avrundningsrad: bool,
    },
    /// Andel i procent av totalbeloppet (t.ex. `100.0` eller `80.0`).
    Andel {
        konto: u16,
        procent: f64,
        #[serde(default)]
        kredit: bool,
        #[serde(default)]
        avrundningsrad: bool,
    },
    /// Momsrad beräknad ur totalbeloppet (brutto inkl. moms) med sats 25, 12 eller 6 %.
    /// Om `netto == false` beräknas momsdelen (`total * sats / (100 + sats)`).
    /// Om `netto == true` beräknas nettodelen (`total - moms`).
    Moms {
        konto: u16,
        sats: u8,
        #[serde(default)]
        kredit: bool,
        #[serde(default)]
        netto: bool,
        #[serde(default)]
        avrundningsrad: bool,
    },
}

impl MallRad {
    pub fn konto(&self) -> u16 {
        match self {
            Self::Fast { konto, .. } | Self::Andel { konto, .. } | Self::Moms { konto, .. } => *konto,
        }
    }

    pub fn ar_avrundningsrad(&self) -> bool {
        match self {
            Self::Fast { avrundningsrad, .. }
            | Self::Andel { avrundningsrad, .. }
            | Self::Moms { avrundningsrad, .. } => *avrundningsrad,
        }
    }
}

#[derive(Debug, Clone, FromRow)]
struct KonteringsmallRadDb {
    id: i64,
    foretag_id: i64,
    namn: String,
    text: String,
    motpart: String,
    rader: String,
    skapad: String,
}

/// Sparad konteringsmall för ett företag.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Konteringsmall {
    pub id: i64,
    pub foretag_id: i64,
    pub namn: String,
    pub text: String,
    pub motpart: String,
    pub rader: Vec<MallRad>,
    pub skapad: String,
}

/// Inbyggd färdig mall för vanliga händelser i svensk enskild firma och aktiebolag.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FardigMall {
    pub kod: String,
    pub namn: String,
    pub text: String,
    pub motpart: String,
    pub rader: Vec<MallRad>,
}

/// Beräknad rad klar att förifylla i ny verifikation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BeraknadMallRad {
    pub konto: u16,
    pub kontonamn: String,
    pub ore: i64,
}

/// Resultat av att tillämpa en mall på ett totalbelopp.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MallForhandsvisning {
    pub text: String,
    pub motpart: String,
    pub rader: Vec<BeraknadMallRad>,
}

fn avrunda_kvot(taljare: i128, namnare: i128) -> i64 {
    if taljare >= 0 {
        ((taljare + namnare / 2) / namnare) as i64
    } else {
        -(((-taljare) + namnare / 2) / namnare) as i64
    }
}

fn validera_rader(rader: &[MallRad]) -> Result<()> {
    if rader.len() < 2 {
        return Err(Fel::regel("En konteringsmall måste ha minst två rader"));
    }
    for rad in rader {
        if rad.konto() < 1000 || rad.konto() > 9999 {
            return Err(Fel::regel(format!("Ogiltigt kontonummer i mallen: {}", rad.konto())));
        }
        match rad {
            MallRad::Fast { ore, .. } => {
                if *ore == 0 {
                    return Err(Fel::regel("En fast rad i mallen kan inte ha beloppet 0"));
                }
            }
            MallRad::Andel { procent, .. } => {
                if !procent.is_finite() || *procent <= 0.0 || *procent > 1000.0 {
                    return Err(Fel::regel("Andel i procent måste vara större än 0"));
                }
            }
            MallRad::Moms { sats, .. } => {
                if !matches!(sats, 25 | 12 | 6) {
                    return Err(Fel::regel(format!(
                        "Ogiltig momssats {sats} % i mallen (använd 25, 12 eller 6 %)"
                    )));
                }
            }
        }
    }
    Ok(())
}

async fn kontrollera_aktiva_konton(
    db: &Db,
    foretag_id: i64,
    rader: &[MallRad],
) -> Result<HashMap<u16, String>> {
    let konton = foretag::alla_konton(db, foretag_id).await?;
    let karta: HashMap<u16, (String, bool)> = konton
        .into_iter()
        .map(|(nr, k)| (nr, (k.namn, k.aktiv)))
        .collect();
    let mut namn_karta = HashMap::new();
    for rad in rader {
        let nr = rad.konto();
        match karta.get(&nr) {
            Some((namn, true)) => {
                namn_karta.insert(nr, namn.clone());
            }
            Some((namn, false)) => {
                return Err(Fel::regel(format!(
                    "Kontot {nr} ({namn}) i mallen är inaktivt. Aktivera kontot eller ändra mallen."
                )));
            }
            None => {
                return Err(Fel::regel(format!(
                    "Kontot {nr} i mallen saknas i företagets kontoplan."
                )));
            }
        }
    }
    Ok(namn_karta)
}

fn omvandla_db(rad: KonteringsmallRadDb) -> Result<Konteringsmall> {
    let rader: Vec<MallRad> = serde_json::from_str(&rad.rader)?;
    Ok(Konteringsmall {
        id: rad.id,
        foretag_id: rad.foretag_id,
        namn: rad.namn,
        text: rad.text,
        motpart: rad.motpart,
        rader,
        skapad: rad.skapad,
    })
}

/// Listar företagets egna sparade konteringsmallar.
pub async fn lista(db: &Db, foretag_id: i64) -> Result<Vec<Konteringsmall>> {
    let rader: Vec<KonteringsmallRadDb> = sqlx::query_as(
        "SELECT * FROM konteringsmall WHERE foretag_id = ? ORDER BY namn COLLATE NOCASE",
    )
    .bind(foretag_id)
    .fetch_all(db.pool())
    .await?;
    rader.into_iter().map(omvandla_db).collect()
}

/// Hämtar en konteringsmall för ett företag. Ett annat företags mallar nås aldrig.
pub async fn hamta(db: &Db, foretag_id: i64, id: i64) -> Result<Konteringsmall> {
    let rad: Option<KonteringsmallRadDb> =
        sqlx::query_as("SELECT * FROM konteringsmall WHERE id = ? AND foretag_id = ?")
            .bind(id)
            .bind(foretag_id)
            .fetch_optional(db.pool())
            .await?;
    match rad {
        Some(r) => omvandla_db(r),
        None => Err(Fel::saknas("Konteringsmallen finns inte")),
    }
}

/// Skapar en ny konteringsmall för företaget.
pub async fn skapa(
    db: &Db,
    ctx: &ForetagCtx,
    namn: &str,
    text: &str,
    motpart: &str,
    rader: &[MallRad],
) -> Result<Konteringsmall> {
    let n = namn.trim();
    if n.is_empty() {
        return Err(Fel::regel("Konteringsmallen måste ha ett namn"));
    }
    validera_rader(rader)?;
    kontrollera_aktiva_konton(db, ctx.id(), rader).await?;

    let rader_json = serde_json::to_string(rader)?;
    let mut tx = db.begin_handelse(ctx, "skapa_konteringsmall").await?;
    let res = sqlx::query(
        "INSERT INTO konteringsmall (foretag_id, namn, text, motpart, rader) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(ctx.id())
    .bind(n)
    .bind(text.trim())
    .bind(motpart.trim())
    .bind(&rader_json)
    .execute(&mut *tx)
    .await
    .map_err(|e| match e {
        sqlx::Error::Database(db_err) if db_err.is_unique_violation() => {
            Fel::konflikt(format!("Det finns redan en konteringsmall som heter '{n}'"))
        }
        other => Fel::Databas(other),
    })?;
    let id = res.last_insert_rowid();
    let sparad: KonteringsmallRadDb =
        sqlx::query_as("SELECT * FROM konteringsmall WHERE id = ? AND foretag_id = ?")
            .bind(id)
            .bind(ctx.id())
            .fetch_one(&mut *tx)
            .await?;
    tx.commit().await?;
    omvandla_db(sparad)
}

/// Uppdaterar en befintlig konteringsmall för företaget.
pub async fn uppdatera(
    db: &Db,
    ctx: &ForetagCtx,
    id: i64,
    namn: &str,
    text: &str,
    motpart: &str,
    rader: &[MallRad],
) -> Result<Konteringsmall> {
    let n = namn.trim();
    if n.is_empty() {
        return Err(Fel::regel("Konteringsmallen måste ha ett namn"));
    }
    validera_rader(rader)?;
    kontrollera_aktiva_konton(db, ctx.id(), rader).await?;

    let rader_json = serde_json::to_string(rader)?;
    let mut tx = db.begin_handelse(ctx, "uppdatera_konteringsmall").await?;
    let res = sqlx::query(
        "UPDATE konteringsmall SET namn = ?, text = ?, motpart = ?, rader = ? \
         WHERE id = ? AND foretag_id = ?",
    )
    .bind(n)
    .bind(text.trim())
    .bind(motpart.trim())
    .bind(&rader_json)
    .bind(id)
    .bind(ctx.id())
    .execute(&mut *tx)
    .await
    .map_err(|e| match e {
        sqlx::Error::Database(db_err) if db_err.is_unique_violation() => {
            Fel::konflikt(format!("Det finns redan en konteringsmall som heter '{n}'"))
        }
        other => Fel::Databas(other),
    })?;
    if res.rows_affected() == 0 {
        return Err(Fel::saknas("Konteringsmallen finns inte"));
    }
    let sparad: KonteringsmallRadDb =
        sqlx::query_as("SELECT * FROM konteringsmall WHERE id = ? AND foretag_id = ?")
            .bind(id)
            .bind(ctx.id())
            .fetch_one(&mut *tx)
            .await?;
    tx.commit().await?;
    omvandla_db(sparad)
}

/// Tar bort en konteringsmall för företaget.
pub async fn ta_bort(db: &Db, ctx: &ForetagCtx, id: i64) -> Result<()> {
    let mut tx = db.begin_handelse(ctx, "ta_bort_konteringsmall").await?;
    let res = sqlx::query("DELETE FROM konteringsmall WHERE id = ? AND foretag_id = ?")
        .bind(id)
        .bind(ctx.id())
        .execute(&mut *tx)
        .await?;
    if res.rows_affected() == 0 {
        return Err(Fel::saknas("Konteringsmallen finns inte"));
    }
    tx.commit().await?;
    Ok(())
}

/// Sparar en befintlig verifikation som en konteringsmall för företaget.
pub async fn spara_verifikation_som_mall(
    db: &Db,
    ctx: &ForetagCtx,
    verifikation_id: i64,
    namn: &str,
    som_andelar: bool,
) -> Result<Konteringsmall> {
    let ver: Option<(String, String)> = sqlx::query_as(
        "SELECT v.text, v.motpart FROM verifikation v \
         JOIN rakenskapsar r ON r.id = v.ar_id \
         WHERE v.id = ? AND r.foretag_id = ?",
    )
    .bind(verifikation_id)
    .bind(ctx.id())
    .fetch_optional(db.pool())
    .await?;
    let Some((text, motpart)) = ver else {
        return Err(Fel::saknas("Verifikationen finns inte"));
    };
    let rader_db: Vec<(u16, i64)> = sqlx::query_as(
        "SELECT konto_id, ore FROM verifikationrad WHERE verifikation_id = ? ORDER BY id",
    )
    .bind(verifikation_id)
    .fetch_all(db.pool())
    .await?;
    if rader_db.len() < 2 {
        return Err(Fel::regel("Verifikationen har för få rader för att sparas som mall"));
    }

    let mall_rader: Vec<MallRad> = if som_andelar {
        let total_debet: i64 = rader_db.iter().filter(|(_, o)| *o > 0).map(|(_, o)| *o).sum();
        if total_debet <= 0 {
            return Err(Fel::regel("Kunde inte räkna andelar från verifikationen"));
        }
        let storsta_idx = rader_db
            .iter()
            .enumerate()
            .max_by_key(|(_, (_, o))| o.abs())
            .map(|(i, _)| i)
            .unwrap_or(0);
        rader_db
            .into_iter()
            .enumerate()
            .map(|(i, (konto, ore))| MallRad::Andel {
                konto,
                procent: (ore.abs() as f64 * 100.0) / (total_debet as f64),
                kredit: ore < 0,
                avrundningsrad: i == storsta_idx,
            })
            .collect()
    } else {
        rader_db
            .into_iter()
            .enumerate()
            .map(|(i, (konto, ore))| MallRad::Fast {
                konto,
                ore,
                avrundningsrad: i == 0,
            })
            .collect()
    };

    skapa(db, ctx, namn, &text, &motpart, &mall_rader).await
}

/// Beräknar balanserade verifikationsrader från en uppsättning mallrader och ett totalbelopp (i ören).
/// Avrundning i ören hamnar alltid på den bestämda avrundningsraden så att summan alltid blir 0.
pub async fn berakna_rader(
    db: &Db,
    foretag_id: i64,
    rader: &[MallRad],
    total_ore: Option<i64>,
) -> Result<Vec<BeraknadMallRad>> {
    validera_rader(rader)?;
    let kontonamn = kontrollera_aktiva_konton(db, foretag_id, rader).await?;

    let behover_total = rader.iter().any(|r| !matches!(r, MallRad::Fast { .. }));
    let total = match total_ore {
        Some(t) if t > 0 => t,
        Some(_) if behover_total => {
            return Err(Fel::regel("Ange ett belopp större än 0 kr för den här mallen"));
        }
        None if behover_total => {
            return Err(Fel::regel("Ange ett totalbelopp för den här mallen"));
        }
        _ => 0,
    };

    let mut beraknade: Vec<BeraknadMallRad> = Vec::with_capacity(rader.len());
    for rad in rader {
        let ore = match rad {
            MallRad::Fast { ore, .. } => *ore,
            MallRad::Andel { procent, kredit, .. } => {
                let belopp = ((total as f64) * (*procent) / 100.0).round() as i64;
                if *kredit { -belopp } else { belopp }
            }
            MallRad::Moms { sats, kredit, netto, .. } => {
                let s = *sats as i128;
                let moms = avrunda_kvot((total as i128) * s, 100 + s);
                let belopp = if *netto { total - moms } else { moms };
                if *kredit { -belopp } else { belopp }
            }
        };
        let nr = rad.konto();
        beraknade.push(BeraknadMallRad {
            konto: nr,
            kontonamn: kontonamn.get(&nr).cloned().unwrap_or_default(),
            ore,
        });
    }

    // Placera eventuell avrundningsdifferens på den bestämda avrundningsraden.
    let diff: i64 = beraknade.iter().map(|r| r.ore).sum();
    if diff != 0 {
        let avrund_idx = rader
            .iter()
            .position(MallRad::ar_avrundningsrad)
            .or_else(|| rader.iter().position(|r| matches!(r, MallRad::Moms { netto: true, .. })))
            .or_else(|| rader.iter().position(|r| matches!(r, MallRad::Andel { .. })))
            .unwrap_or(0);
        beraknade[avrund_idx].ore -= diff;
    }

    Ok(beraknade)
}

/// Färdiga mallar för vanliga händelser i svensk enskild firma och aktiebolag, med kontrollerad moms.
pub fn fardiga_mallar(form: Bolagsform, momsregistrerad: bool) -> Vec<FardigMall> {
    let kop = |kod: &str, namn: &str, text: &str, konto: u16, sats: u8| {
        let rader = if momsregistrerad {
            vec![
                MallRad::Moms { konto, sats, kredit: false, netto: true, avrundningsrad: true },
                MallRad::Moms { konto: 2641, sats, kredit: false, netto: false, avrundningsrad: false },
                MallRad::Andel { konto: 1930, procent: 100.0, kredit: true, avrundningsrad: false },
            ]
        } else {
            vec![
                MallRad::Andel { konto, procent: 100.0, kredit: false, avrundningsrad: true },
                MallRad::Andel { konto: 1930, procent: 100.0, kredit: true, avrundningsrad: false },
            ]
        };
        FardigMall {
            kod: kod.to_string(),
            namn: namn.to_string(),
            text: text.to_string(),
            motpart: String::new(),
            rader,
        }
    };

    let mut ut = vec![
        kop("kontorsmaterial_25", "Kontorsmaterial (25 % moms)", "Kontorsmaterial", 6110, 25),
        kop("lokalhyra_25", "Lokalhyra (25 % moms)", "Lokalhyra", 5010, 25),
        kop("fika_12", "Representation / mat (12 % moms)", "Representation", 6071, 12),
        kop("facklitteratur_6", "Facklitteratur / resor (6 % moms)", "Facklitteratur", 6970, 6),
        FardigMall {
            kod: "forsaljning_25".to_string(),
            namn: if momsregistrerad {
                "Försäljning tjänst (25 % moms)".to_string()
            } else {
                "Försäljning tjänst".to_string()
            },
            text: "Försäljning tjänst".to_string(),
            motpart: String::new(),
            rader: if momsregistrerad {
                vec![
                    MallRad::Andel { konto: 1930, procent: 100.0, kredit: false, avrundningsrad: false },
                    MallRad::Moms { konto: 3001, sats: 25, kredit: true, netto: true, avrundningsrad: true },
                    MallRad::Moms { konto: 2611, sats: 25, kredit: true, netto: false, avrundningsrad: false },
                ]
            } else {
                vec![
                    MallRad::Andel { konto: 1930, procent: 100.0, kredit: false, avrundningsrad: false },
                    MallRad::Andel { konto: 3001, procent: 100.0, kredit: true, avrundningsrad: true },
                ]
            },
        },
        FardigMall {
            kod: "bankavgift".to_string(),
            namn: "Bankavgift (momsfri)".to_string(),
            text: "Bankavgift".to_string(),
            motpart: "Bank".to_string(),
            rader: vec![
                MallRad::Andel { konto: 6570, procent: 100.0, kredit: false, avrundningsrad: true },
                MallRad::Andel { konto: 1930, procent: 100.0, kredit: true, avrundningsrad: false },
            ],
        },
    ];

    match form {
        Bolagsform::Enskild => {
            ut.push(FardigMall {
                kod: "eget_uttag".to_string(),
                namn: "Eget uttag (enskild firma)".to_string(),
                text: "Eget uttag".to_string(),
                motpart: String::new(),
                rader: vec![
                    MallRad::Andel { konto: 2013, procent: 100.0, kredit: false, avrundningsrad: true },
                    MallRad::Andel { konto: 1930, procent: 100.0, kredit: true, avrundningsrad: false },
                ],
            });
            ut.push(FardigMall {
                kod: "egen_insattning".to_string(),
                namn: "Egen insättning (enskild firma)".to_string(),
                text: "Egen insättning".to_string(),
                motpart: String::new(),
                rader: vec![
                    MallRad::Andel { konto: 1930, procent: 100.0, kredit: false, avrundningsrad: true },
                    MallRad::Andel { konto: 2018, procent: 100.0, kredit: true, avrundningsrad: false },
                ],
            });
        }
        Bolagsform::Ab => {
            ut.push(FardigMall {
                kod: "fskatt_ab".to_string(),
                namn: "Betald F-skatt (aktiebolag)".to_string(),
                text: "Inbetalning F-skatt".to_string(),
                motpart: "Skatteverket".to_string(),
                rader: vec![
                    MallRad::Andel { konto: 2518, procent: 100.0, kredit: false, avrundningsrad: true },
                    MallRad::Andel { konto: 1930, procent: 100.0, kredit: true, avrundningsrad: false },
                ],
            });
        }
        Bolagsform::Hb | Bolagsform::Kb => {}
    }

    ut
}
