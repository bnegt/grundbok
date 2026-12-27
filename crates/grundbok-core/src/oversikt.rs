//! Översikt: nyckeltalskort och månadsvis inkomst-/utgiftsdiagram (inkl. moms).

use chrono::Datelike;
use serde::{Deserialize, Serialize};

use crate::db::Db;
use crate::foretag::{hamta_foretag, Rakenskapsar};
use crate::tjanst;
use crate::types::{Ore, Result};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OversiktsKort {
    pub ar: String,
    pub resultat: Ore,
    pub moms_att_betala_ore: Option<Ore>,
    pub obokforda_bankrader: i64,
    pub kvitton_att_godkanna: i64,
    pub vantande_forslag: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManadsPost {
    pub manad: u32,
    pub in_ore: Ore,
    pub ut_ore: Ore,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManadsOversikt {
    pub ar: String,
    pub manader: Vec<ManadsPost>,
}

/// Nyckeltalskort för ett räkenskapsår (resultat, moms och väntande uppgifter).
pub async fn kort(db: &Db, ar: &Rakenskapsar) -> Result<OversiktsKort> {
    let foretag = hamta_foretag(db, ar.foretag_id).await?;
    let res = -tjanst::resultat(db, ar.id).await?;
    let moms = if foretag.momsregistrerad {
        let rutor = tjanst::momsrutor(db, ar.foretag_id, ar.start_date()?, ar.slut_date()?).await?;
        Some(Ore(*rutor.get("49").unwrap_or(&0) * 100))
    } else {
        None
    };

    let (bank_ny,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM banktransaktion t \
         JOIN bankimport i ON i.id = t.imp_id \
         WHERE i.foretag_id = ? AND t.status = 'ny'",
    )
    .bind(ar.foretag_id)
    .fetch_one(db.pool())
    .await?;

    let (kvitto_klar,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM underlag WHERE foretag_id = ? AND status = 'klar'",
    )
    .bind(ar.foretag_id)
    .fetch_one(db.pool())
    .await?;

    let (forslag_vantar,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM forslag WHERE foretag_id = ? AND status = 'vantar'",
    )
    .bind(ar.foretag_id)
    .fetch_one(db.pool())
    .await?;

    Ok(OversiktsKort {
        ar: ar.etikett(),
        resultat: res,
        moms_att_betala_ore: moms,
        obokforda_bankrader: bank_ny,
        kvitton_att_godkanna: kvitto_klar,
        vantande_forslag: forslag_vantar,
    })
}

fn konto_slag(konto: u16) -> Option<&'static str> {
    if (3000..4000).contains(&konto) || (8300..8400).contains(&konto) {
        Some("in")
    } else if (4000..7800).contains(&konto)
        || (7900..8000).contains(&konto)
        || (8400..8500).contains(&konto)
        || ((1200..1300).contains(&konto) && konto % 10 != 9)
    {
        Some("ut")
    } else {
        None
    }
}

/// Månadsvisa bokförda inkomster och utgifter (inkl. moms) för diagrammet på översikten.
pub async fn manadsoversikt(db: &Db, ar: &Rakenskapsar) -> Result<ManadsOversikt> {
    let mut in_per = [0i64; 12];
    let mut ut_per = [0i64; 12];

    let rows: Vec<(String, i64, i64)> = sqlx::query_as(
        "SELECT v.datum, r.konto_id, r.ore FROM verifikationrad r \
         JOIN verifikation v ON v.id = r.verifikation_id \
         WHERE v.ar_id = ? AND v.kalla NOT IN ('moms', 'arsavslut')",
    )
    .bind(ar.id)
    .fetch_all(db.pool())
    .await?;

    for (datum_str, konto_id, ore) in rows {
        let Ok(d) = chrono::NaiveDate::parse_from_str(&datum_str, "%Y-%m-%d") else {
            continue;
        };
        let idx = (d.month() - 1) as usize;
        let k = konto_id as u16;
        let slag = konto_slag(k).or(match k {
            2611 | 2621 | 2631 => Some("in"),
            2640 | 2641 => Some("ut"),
            _ => None,
        });
        match slag {
            Some("in") => in_per[idx] += -ore,
            Some("ut") => ut_per[idx] += ore,
            _ => {}
        }
    }

    let manader = (1..=12u32)
        .map(|m| ManadsPost {
            manad: m,
            in_ore: Ore(in_per[(m - 1) as usize]),
            ut_ore: Ore(ut_per[(m - 1) as usize]),
        })
        .collect();
    Ok(ManadsOversikt {
        ar: ar.etikett(),
        manader,
    })
}
