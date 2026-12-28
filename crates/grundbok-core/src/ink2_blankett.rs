//! Inkomstdeklaration 2 ruta för ruta: huvudblanketten, INK2R och INK2S.
//!
//! Rutor och fältkoder: Skatteverkets blanketter INK2, INK2R och INK2S 2026P4 (SKV 2002, utgåva 34).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ab::krav_ab;
use crate::ab_bokslut::{self, FONDKONTON};
use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::foretag::Rakenskapsar;
use crate::ink2::{self, Ink2Post, Ink2Underlag, JUSTERINGAR, SPARRAT_UNDERSKOTT};
use crate::ink2_rutor::{Kod, Ruta, EGET_KAPITAL_OCH_SKULDER, RESULTAT, TILLGANGAR};
use crate::tjanst;
use crate::types::{Fel, Result};

const NYCKEL: &str = "ink2_uppgifter";
/// Rutan för varuinköp på 4000–4799: `3.5` eller `3.6`. BAS tillåter båda.
pub const VARUINKOP: &str = "varuinkop";
const OVRIGA_UPPLYSNINGAR: &str = "ovriga_upplysningar";
const FRAGOR: &[(&str, &str, u16, u16)] = &[
    ("uppdragstagare", "Uppdragstagare (t.ex. redovisningskonsult) har biträtt vid upprättandet av årsredovisningen", 8040, 8041),
    ("revision", "Årsredovisningen har varit föremål för revision", 8044, 8045),
];

/// Rutor som bara går att fylla i för hand: (ruta, namn, fältkod).
const HUVUDBLANKETT: &[(&str, &str, u16)] = &[
    ("1.3", "Kreditinstituts underlag för riskskatt", 7131),
    ("1.4", "Underlag för särskild löneskatt på pensionskostnader", 7132),
    ("1.5", "Negativt underlag för särskild löneskatt på pensionskostnader", 7133),
    ("1.6a", "Underlag för avkastningsskatt 15 %: försäkringsföretag m.fl. samt avsatt till pensioner", 7153),
    ("1.6b", "Underlag för avkastningsskatt 15 %: utländska pensionsförsäkringar", 7154),
    ("1.7a", "Underlag för avkastningsskatt 30 %: försäkringsföretag m.fl.", 7155),
    ("1.7b", "Underlag för avkastningsskatt 30 %: utländska kapitalförsäkringar", 7156),
    ("1.8", "Fastighetsavgift: småhus/ägarlägenhet", 80),
    ("1.9", "Fastighetsavgift: hyreshus, bostäder", 93),
    ("1.10", "Fastighetsskatt: småhus/ägarlägenhet, tomtmark, byggnad under uppförande", 84),
    ("1.11", "Fastighetsskatt: hyreshus, tomtmark, bostäder under uppförande", 86),
    ("1.12", "Fastighetsskatt: hyreshus, lokaler", 95),
    ("1.13", "Fastighetsskatt: industrienhet och elproduktionsenhet, värmekraftverk", 96),
    ("1.14", "Fastighetsskatt: elproduktionsenhet, vattenkraftverk", 97),
    ("1.15", "Fastighetsskatt: elproduktionsenhet, vindkraftverk", 98),
    ("1.16", "Underlag för skattereduktion, gåva", 1581),
];
const OVRIGA_UPPGIFTER: &[(&str, &str, u16)] = &[
    ("4.17", "Årets begärda och tidigare års medgivna värdeminskningsavdrag vid årets utgång, byggnader", 8020),
    ("4.18", "Årets begärda och tidigare års medgivna värdeminskningsavdrag vid årets utgång, markanläggningar", 8021),
    ("4.19", "Vid restvärdesavskrivning: återförda belopp för av- och nedskrivning, försäljning, utrangering", 8023),
    ("4.20", "Lån från aktieägare (fysisk person) vid årets utgång", 8026),
    ("4.21", "Pensionskostnader (som ingår i 3.8)", 8022),
    ("4.22", "Koncernbidragsspärrat och fusionsspärrat underskott m.m. (frivillig uppgift)", 8028),
];

/// Kontona bakom de rutor i INK2S som räknas ur bokföringen.
const KONTON_INK2S: &[(&str, &[(u16, u16)])] = &[
    ("4.3a", &[(8900, 8989)]),
    ("4.3b", &[(8070, 8089), (8170, 8189), (8270, 8289), (8370, 8389)]),
    ("4.6d", &[(8810, 8819)]),
    ("4.9+", &[(7820, 7829), (7840, 7849)]),
    // Hjälp för den som fyller i för hand
    ("4.20", &[(2390, 2399), (2893, 2893)]),
    ("4.21", &[(7400, 7499)]),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kalla {
    /// Räknat ur bokföringen
    Bokforing,
    /// En justering i INK2S. Ändras med `ab_spara_skattejusteringar`
    Justering,
    /// Ifyllt för hand. Ändras med `ab_spara_ink2_uppgifter`
    Hand,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlankettRad {
    pub ruta: String,
    pub namn: String,
    /// Skatteverkets fältkod
    pub kod: u16,
    /// Tecknet som är tryckt på blanketten: `+`, `-` eller tomt
    pub tecken: String,
    /// Hela kronor, som det ska stå på blanketten. Ett minus betyder att beloppet har motsatt tecken mot det tryckta.
    pub kronor: Option<i64>,
    pub kalla: Kalla,
    /// Konton med belopp bakom rutan
    pub konton: Vec<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Fraga {
    pub id: String,
    pub text: String,
    /// `ja`, `nej` eller tomt om den inte är besvarad
    pub svar: Option<String>,
    pub kod_ja: u16,
    pub kod_nej: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Blankett {
    pub ar: String,
    pub start: String,
    pub slut: String,
    pub huvudblankett: Vec<BlankettRad>,
    /// Upplysningar lämnas i en särskild skrivelse (fältkod 90)
    pub ovriga_upplysningar: bool,
    pub tillgangar: Vec<BlankettRad>,
    pub eget_kapital_och_skulder: Vec<BlankettRad>,
    pub resultat: Vec<BlankettRad>,
    pub justeringar: Vec<BlankettRad>,
    pub ovriga_uppgifter: Vec<BlankettRad>,
    pub fragor: Vec<Fraga>,
    /// `3.5` eller `3.6`
    pub varuinkop: String,
    pub varningar: Vec<String>,
}

type Uppgifter = BTreeMap<String, Value>;

fn sparade(ar: &Rakenskapsar) -> Uppgifter {
    ab_bokslut::uppgift(ar, NYCKEL).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

/// Rutan för varuinköp det här året. Är den inte vald gäller det senaste valet från ett tidigare år.
pub(crate) async fn varuinkop(db: &Db, ar: &Rakenskapsar) -> Result<String> {
    let mut a = ar.clone();
    loop {
        if let Some(ruta) = sparade(&a).get(VARUINKOP).and_then(Value::as_str) {
            return Ok(ruta.to_string());
        }
        match tjanst::foregaende_ar(db, &a).await? {
            Some(fore) => a = fore,
            None => return Ok("3.6".into()),
        }
    }
}

fn fran_poster(tabell: &[Ruta], poster: &[Ink2Post]) -> Vec<BlankettRad> {
    let mut ut = Vec::new();
    for r in tabell {
        let post = poster.iter().find(|p| p.ruta == r.ruta);
        let mut rad = |kod: u16, tecken: &str, kronor: Option<i64>| {
            ut.push(BlankettRad {
                ruta: r.ruta.into(),
                namn: r.namn.into(),
                kod,
                tecken: tecken.into(),
                kronor,
                kalla: Kalla::Bokforing,
                konton: post.filter(|_| kronor.is_some()).map(|p| p.konton.clone()).unwrap_or_default(),
            });
        };
        let kronor = post.map(|p| p.kronor);
        match r.kod {
            // Balansräkningen har inga tryckta tecken
            Kod::Plus(kod) => rad(kod, if r.ruta.starts_with('3') { "+" } else { "" }, kronor),
            Kod::Minus(kod) => rad(kod, "-", kronor),
            Kod::Bada(plus, minus) => {
                rad(plus, "+", kronor.filter(|k| *k > 0));
                rad(minus, "-", kronor.filter(|k| *k < 0).map(|k| -k));
            }
        }
    }
    ut
}

/// En ruta för plus och en för minus, till exempel överskott och underskott.
fn par(rutor: [(&str, &str, u16); 2], belopp: i64, tecken: [&str; 2]) -> [BlankettRad; 2] {
    let rad = |i: usize, kronor: Option<i64>| BlankettRad {
        ruta: rutor[i].0.into(),
        namn: rutor[i].1.into(),
        kod: rutor[i].2,
        tecken: tecken[i].into(),
        kronor,
        kalla: Kalla::Bokforing,
        konton: Vec::new(),
    };
    [rad(0, (belopp > 0).then_some(belopp)), rad(1, (belopp < 0).then_some(-belopp))]
}

/// Hela blanketten för ett aktiebolags räkenskapsår.
pub async fn berakna(db: &Db, ar: &Rakenskapsar) -> Result<Blankett> {
    krav_ab(db, ar.foretag_id).await?;
    let u: Ink2Underlag = ink2::berakna(db, ar).await?;
    let sparat = sparade(ar);
    let mut varningar = u.varningar.clone();

    let mut konton: BTreeMap<u16, i64> = tjanst::utgaende(db, ar).await?.into_iter().map(|(k, o)| (k, o.raw())).collect();
    konton.extend(tjanst::rorelser(db, ar.id, None, None, true).await?.range(3000..).map(|(k, o)| (*k, o.raw())));
    let bakom = |punkt: &str| -> Vec<u16> {
        match punkt {
            "4.3c" => ink2::EJ_AVDRAG_AB.iter().filter(|k| konton.get(k).is_some_and(|o| *o > 0)).copied().collect(),
            "4.5c" => ink2::EJ_SKATTEPLIKTIGA_AB.iter().filter(|k| konton.get(k).is_some_and(|o| *o < 0)).copied().collect(),
            "4.6a" => konton.range(FONDKONTON).map(|(k, _)| *k).collect(),
            _ => KONTON_INK2S
                .iter()
                .filter(|(p, _)| *p == punkt)
                .flat_map(|(_, i)| i.iter())
                .flat_map(|&(a, b)| konton.range(a..=b).filter(|(_, o)| **o != 0).map(|(k, _)| *k))
                .collect(),
        }
    };
    let for_hand = |rutor: &[(&str, &str, u16)]| -> Vec<BlankettRad> {
        rutor
            .iter()
            .map(|&(ruta, namn, kod)| BlankettRad {
                ruta: ruta.into(),
                namn: namn.into(),
                kod,
                tecken: String::new(),
                kronor: sparat.get(ruta).and_then(Value::as_i64),
                kalla: Kalla::Hand,
                konton: bakom(ruta),
            })
            .collect()
    };

    let arets = u.bokfort_resultat_fore_skatt_kr - u.bokford_skatt_kr;
    let mut huvudblankett = par(
        [("1.1", "Överskott av näringsverksamhet", 7104), ("1.2", "Underskott av näringsverksamhet", 7114)],
        u.skattemassigt_resultat_kr,
        ["", ""],
    )
    .to_vec();
    huvudblankett.extend(for_hand(HUVUDBLANKETT));

    let mut resultat = fran_poster(RESULTAT, &u.resultat);
    resultat.extend(par([("3.26", "Årets resultat, vinst", 7450), ("3.27", "Årets resultat, förlust", 7550)], arets, ["+", "-"]));

    let mut justeringar = par([("4.1", "Årets resultat, vinst", 7650), ("4.2", "Årets resultat, förlust", 7750)], arets, ["+", "-"]).to_vec();
    for (&(punkt, _, _, kod), j) in JUSTERINGAR.iter().zip(&u.justeringar) {
        justeringar.push(BlankettRad {
            ruta: punkt.trim_end_matches(['+', '-']).into(),
            namn: j.namn.clone(),
            kod,
            tecken: if j.tecken > 0 { "+" } else { "-" }.into(),
            kronor: (j.kronor != 0).then_some(j.kronor),
            kalla: Kalla::Justering,
            konton: if j.kronor == 0 || j.sparat { Vec::new() } else { bakom(punkt) },
        });
        if punkt == SPARRAT_UNDERSKOTT && j.kronor != 0 {
            varningar.push("Beloppet på 4.14c ska enligt blanketten också tas upp på 1.2. Lägg till det där själv.".into());
        }
    }
    justeringar.extend(par(
        [("4.15", "Överskott (flyttas till 1.1)", 7670), ("4.16", "Underskott (flyttas till 1.2)", 7770)],
        u.skattemassigt_resultat_kr,
        ["+", "-"],
    ));
    if sparat.contains_key("1.4") && sparat.contains_key("1.5") {
        varningar.push("Fyll i antingen 1.4 eller 1.5, inte båda.".into());
    }

    let fragor = FRAGOR
        .iter()
        .map(|&(id, text, kod_ja, kod_nej)| Fraga {
            id: id.into(),
            text: text.into(),
            svar: sparat.get(id).and_then(Value::as_str).map(str::to_string),
            kod_ja,
            kod_nej,
        })
        .collect();

    Ok(Blankett {
        ar: ar.etikett(),
        start: ar.start.clone(),
        slut: ar.slut.clone(),
        huvudblankett,
        ovriga_upplysningar: sparat.get(OVRIGA_UPPLYSNINGAR).and_then(Value::as_bool).unwrap_or(false),
        tillgangar: fran_poster(TILLGANGAR, &u.tillgangar),
        eget_kapital_och_skulder: fran_poster(EGET_KAPITAL_OCH_SKULDER, &u.eget_kapital_och_skulder),
        resultat,
        justeringar,
        ovriga_uppgifter: for_hand(OVRIGA_UPPGIFTER),
        fragor,
        varuinkop: varuinkop(db, ar).await?,
        varningar,
    })
}

/// Nekar uppgifter som inte finns, och värden av fel slag. `None` är ett borttaget värde.
fn kontrollera(id: &str, varde: Option<&Value>) -> Result<()> {
    let ar_fraga = FRAGOR.iter().any(|(f, ..)| *f == id);
    let ar_belopp = HUVUDBLANKETT.iter().chain(OVRIGA_UPPGIFTER).any(|(r, ..)| *r == id);
    if !(ar_fraga || ar_belopp || id == VARUINKOP || id == OVRIGA_UPPLYSNINGAR) {
        return Err(Fel::regel(format!("Uppgiften {id} finns inte i INK2 eller räknas ur bokföringen")));
    }
    let Some(varde) = varde else { return Ok(()) };
    if ar_belopp {
        if varde.as_i64().is_some_and(|kr| (0..=1_000_000_000_000).contains(&kr)) {
            return Ok(());
        }
        return Err(Fel::regel(format!("Beloppet på {id} skrivs i hela kronor utan minus")));
    }
    let (godkant, krav) = match id {
        VARUINKOP => (matches!(varde.as_str(), Some("3.5" | "3.6")), "\"3.5\" eller \"3.6\""),
        OVRIGA_UPPLYSNINGAR => (varde.is_boolean(), "true eller false"),
        _ => (matches!(varde.as_str(), Some("ja" | "nej")), "\"ja\" eller \"nej\""),
    };
    if !godkant {
        return Err(Fel::regel(format!("Uppgiften {id} ska vara {krav}")));
    }
    Ok(())
}

/// Sparar det i INK2 som Grundbok inte kan räkna ut. `None` tar bort uppgiften.
///
/// Går även när året är avslutat, eftersom deklarationen görs efteråt. Bokföringen ändras inte.
pub async fn spara(db: &Db, ctx: &ForetagCtx, ar_id: i64, nya: &BTreeMap<String, Option<Value>>) -> Result<Blankett> {
    krav_ab(db, ctx.id()).await?;
    for (id, varde) in nya {
        kontrollera(id, varde.as_ref())?;
    }
    let mut tx = db.begin_handelse(ctx, "ab_spara_ink2_uppgifter").await?;
    let ar: Rakenskapsar = sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ? AND foretag_id = ?")
        .bind(ar_id)
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Räkenskapsåret finns inte"))?;
    let mut alla = sparade(&ar);
    for (id, varde) in nya {
        match varde {
            Some(v) => alla.insert(id.clone(), v.clone()),
            None => alla.remove(id),
        };
    }
    let varde = if alla.is_empty() { None } else { Some(serde_json::to_value(&alla)?) };
    ab_bokslut::spara_uppgift(&mut tx, ar.id, NYCKEL, varde).await?;
    let ar: Rakenskapsar =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ?").bind(ar.id).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    berakna(db, &ar).await
}
