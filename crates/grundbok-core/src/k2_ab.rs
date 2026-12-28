//! Årsredovisning för aktiebolag enligt K2, BFNAR 2016:10. Siffror inom parentes i koden är punkter där.
//!
//! Kontrollerat mot BFN:s vägledning uppdaterad 2024-12-13 (räkenskapsår från 2024-07-01) och mot lydelsen enligt
//! BFNAR 2025:2 (räkenskapsår som börjar efter 2025-12-31).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::ab::krav_ab;
use crate::ab_bokslut::{self, spara_uppgift};
use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::foretag::{hamta_foretag, Rakenskapsar};
use crate::inventarier::Inventarie;
use crate::k2_poster::{self, Del, Omfang, ARETS_RESULTAT, BALANSERAT, FRI_OVERKURSFOND};
use crate::kontoplan;
use crate::tjanst;
use crate::types::{avrunda_kvot, Fel, Ore, Result};

const NYCKEL: &str = "k2";
/// Räkenskapsår som börjar efter den här dagen följer lydelsen enligt BFNAR 2025:2.
const SISTA_START_GAMLA: &str = "2025-12-31";
/// Tidigare än så är vägledningen inte kontrollerad.
const FORSTA_START_KONTROLLERAD: &str = "2024-07-01";

/// Det som utesluter K2 och som inte syns i bokföringen: (id, fråga, gäller bara den nya lydelsen).
const HINDER: &[(&str, &str, bool)] = &[
    (
        "storre",
        "Är bolaget ett större företag? Det är det om minst två av gränserna har överskridits vart och ett av de två senaste åren: 50 anställda, 40 miljoner kr i balansomslutning, 80 miljoner kr i nettoomsättning.",
        false,
    ),
    ("publikt", "Är bolaget publikt?", false),
    ("koncern", "Är bolaget moderbolag i en större koncern, eller upprättar det koncernredovisning?", false),
    ("filial", "Har eller har bolaget haft en filial utomlands under året?", true),
    ("aktieersattning", "Har bolaget betalat varor, tjänster eller löner med aktier, optioner eller liknande under året?", true),
    ("konvertibler", "Har eller har bolaget haft egna konvertibler eller liknande lån under året?", true),
    (
        "krypto",
        "Har eller har bolaget haft kryptotillgångar under året? Svara nej om de bara någon enstaka gång använts som betalning.",
        true,
    ),
    (
        "byggnader_skatt",
        "Kommer minst 75 % av nettoomsättningen från byggnader, eller finns det en väsentlig uppskjuten skatteskuld? Svara nej om högst en av de här gränserna har överskridits vart och ett av de två senaste åren: 3 anställda, 1,5 miljoner kr i balansomslutning, 3 miljoner kr i nettoomsättning. Svara också nej om det är en engångshändelse och bolaget använde K2 förra året.",
        true,
    ),
];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TidigareAr {
    pub ar: String,
    pub nettoomsattning_kr: i64,
    pub resultat_efter_fin_kr: i64,
    pub soliditet_procent: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Underskrift {
    pub namn: String,
    pub roll: String,
    /// Dagen personen skrev under. Tomt blir en linje att fylla i för hand.
    pub datum: String,
}

/// Det i årsredovisningen som inte går att räkna ur bokföringen. Tomma texter kommer inte med.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct K2Uppgifter {
    /// Svar på frågorna om bolaget får använda K2. `true` betyder att det inte får det.
    pub hinder: BTreeMap<String, bool>,
    pub verksamhet: String,
    pub handelser: String,
    pub egna_aktier: String,
    pub omsattning_kommentar: String,
    /// Åren före Grundbok i flerårsöversikten, det senaste först
    pub tidigare_ar: Vec<TidigareAr>,
    /// Styrelsens förslag. Används också i stämmoprotokollet tills stämman har beslutat.
    pub utdelning_kr: i64,
    pub yttrande_utdelning: String,
    pub medelantal_anstallda: Option<u32>,
    /// Nyttjandeperiod per post i anläggningstillgångarna, till exempel `{"byggnader": "50 år"}`
    pub nyttjandeperioder: BTreeMap<String, String>,
    pub principer: String,
    pub skulder_over_fem_ar_kr: Option<i64>,
    pub exceptionella_poster: String,
    pub sakerheter: String,
    pub eventualforpliktelser: String,
    pub lan_till_ledningen: String,
    pub handelser_efter: String,
    pub ovriga_noter: String,
    pub ort: String,
    /// Dagen då styrelsen beslutade om årsredovisningen
    pub datum: String,
    pub underskrifter: Vec<Underskrift>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Slag {
    Rubrik,
    Underrubrik,
    Post,
    Summa,
}

/// En rad i resultat- eller balansräkningen, i K2:s ordning.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct K2Rad {
    pub slag: Slag,
    /// Bara på poster
    pub id: String,
    pub namn: String,
    /// Kostnader är minus i resultaträkningen. Skulder och eget kapital är plus i balansräkningen.
    pub kronor: Option<i64>,
    pub foregaende_kr: Option<i64>,
    /// Numret på noten som hör till posten
    pub not: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlerarsRad {
    pub ar: String,
    pub nettoomsattning_kr: i64,
    pub resultat_efter_fin_kr: i64,
    pub soliditet_procent: f64,
}

/// Förändringar i eget kapital (6 kap. 2 § ÅRL). Varje rad har ett belopp per kolumn och sist totalen.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EgetKapitalTabell {
    pub kolumner: Vec<String>,
    pub rader: Vec<(String, Vec<i64>)>,
}

/// Hela det fria egna kapitalet (5.8).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Resultatdisposition {
    pub medel: Vec<(String, i64)>,
    pub till_forfogande_kr: i64,
    pub utdelning_kr: i64,
    pub balanseras_kr: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Not {
    pub nr: usize,
    pub rubrik: String,
    pub text: Vec<String>,
    pub belopp: Vec<(String, i64)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct K2Fraga {
    pub id: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct K2Arsredovisning {
    pub foretag_namn: String,
    pub orgnr: String,
    pub sate: String,
    pub i_likvidation: bool,
    pub ar: String,
    pub start: String,
    pub slut: String,
    /// Innan året är avslutat är PDF:en ett utkast
    pub avslutat: bool,
    /// Rubriken på kolumnen med jämförelsetal
    pub foregaende_ar: Option<String>,
    pub flerarsoversikt: Vec<FlerarsRad>,
    pub eget_kapital: EgetKapitalTabell,
    pub disposition: Resultatdisposition,
    pub resultat: Vec<K2Rad>,
    pub tillgangar: Vec<K2Rad>,
    pub ek_och_skulder: Vec<K2Rad>,
    pub summa_tillgangar_kr: i64,
    pub summa_ek_skulder_kr: i64,
    pub arets_resultat_kr: i64,
    pub medelantal_anstallda: Option<u32>,
    pub har_lonekostnader: bool,
    pub noter: Vec<Not>,
    pub uppgifter: K2Uppgifter,
    /// Uppgifterna är hämtade från förra året och inte sparade för det här
    pub uppgifter_foreslagna: bool,
    pub fragor: Vec<K2Fraga>,
    /// Poster där nyttjandeperioden måste anges för hand
    pub saknar_nyttjandeperiod: Vec<K2Fraga>,
    /// Hindrar att årsredovisningen upprättas
    pub fel: Vec<String>,
    pub varningar: Vec<String>,
}

type Saldon = BTreeMap<u16, i64>;
type Poster = BTreeMap<&'static str, i64>;

fn kronor(ore: i64) -> i64 {
    avrunda_kvot(i128::from(ore), 100)
}

fn nya_lydelsen(ar: &Rakenskapsar) -> bool {
    ar.start.as_str() > SISTA_START_GAMLA
}

/// Avrundar till hela kronor så att summan blir `total`. Beloppen närmast nästa krona justeras först.
fn avrunda(ore: &Poster, total: i64) -> Poster {
    let mut kr: Poster = ore.iter().map(|(&id, o)| (id, o.div_euclid(100))).collect();
    let mut ordning: Vec<&'static str> = ore.iter().filter(|(_, o)| **o != 0).map(|(&id, _)| id).collect();
    ordning.sort_by_key(|id| std::cmp::Reverse(ore[id].rem_euclid(100)));
    let kvar = total - kr.values().sum::<i64>();
    let antal = ordning.len() as i64;
    // Större skillnad än så är inte avrundning
    if antal == 0 || kvar.abs() > antal + 1 {
        return ore.iter().map(|(&id, &o)| (id, kronor(o))).collect();
    }
    if kvar < 0 {
        ordning.reverse();
    }
    for id in ordning.iter().cycle().take(kvar.unsigned_abs() as usize) {
        *kr.get_mut(id).expect("posten finns") += kvar.signum();
    }
    kr
}

/// Öre per post. Konton som K2 inte har någon post för läggs i `utan_post`.
fn summera(tabell: &[Del], saldon: &Saldon, tecken: i64, varuinkop: &'static str, utan_post: &mut BTreeMap<u16, i64>) -> Poster {
    let mut ut = Poster::new();
    for (&konto, &ore) in saldon.iter().filter(|(_, o)| **o != 0) {
        let post = if (4000..=4799).contains(&konto) { Some(varuinkop) } else { k2_poster::hitta(tabell, konto) };
        match post {
            Some(id) => *ut.entry(id).or_default() += ore * tecken,
            None => *utan_post.entry(konto).or_default() += ore,
        }
    }
    ut
}

/// Ett års siffror i hela kronor, där resultat- och balansräkningen går ihop.
struct Siffror {
    /// Saknas när bara den ingående balansen är känd
    resultat: Option<Poster>,
    tillgangar: Poster,
    skulder: Poster,
    arets_resultat: i64,
    balans_ore: i64,
    utan_post: BTreeMap<u16, i64>,
}

fn balansera(nya: bool, ub: &Saldon, resultat_ore: i64, resultat: Option<Poster>, mut utan_post: BTreeMap<u16, i64>) -> Siffror {
    let del = |fran: u16, till: u16| -> Saldon { ub.range(fran..till).map(|(&k, &o)| (k, o)).collect() };
    let tillg_ore = summera(&k2_poster::tillgangar(nya), &del(0, 2000), 1, "", &mut utan_post);
    let mut skuld_ore = summera(&k2_poster::eget_kapital_och_skulder(nya), &del(2000, 3000), -1, "", &mut utan_post);
    skuld_ore.remove(ARETS_RESULTAT);
    let balans_ore = tillg_ore.values().sum::<i64>() - skuld_ore.values().sum::<i64>() - resultat_ore;
    let summa = kronor(tillg_ore.values().sum());
    let arets_resultat = kronor(resultat_ore);
    let mut skulder = avrunda(&skuld_ore, summa - arets_resultat);
    skulder.insert(ARETS_RESULTAT, arets_resultat);
    Siffror { resultat, tillgangar: avrunda(&tillg_ore, summa), skulder, arets_resultat, balans_ore, utan_post }
}

async fn siffror(db: &Db, ar: &Rakenskapsar, nya: bool) -> Result<Siffror> {
    let ror: Saldon = tjanst::rorelser(db, ar.id, None, None, true).await?.range(3000..8990).map(|(&k, o)| (k, o.raw())).collect();
    let varuinkop = if crate::ink2_blankett::varuinkop(db, ar).await? == "3.5" { k2_poster::RAVAROR } else { k2_poster::HANDELSVAROR };
    let mut utan_post = BTreeMap::new();
    let ore = summera(k2_poster::RESULTAT, &ror, -1, varuinkop, &mut utan_post);
    let resultat_ore: i64 = ore.values().sum();
    let ub: Saldon = tjanst::utgaende(db, ar).await?.into_iter().map(|(k, o)| (k, o.raw())).collect();
    Ok(balansera(nya, &ub, resultat_ore, Some(avrunda(&ore, kronor(resultat_ore))), utan_post))
}

/// Balansen när det första året i Grundbok började. Förra årets resultat ligger på 2098 eller 2099.
async fn siffror_ur_ingaende(db: &Db, ar: &Rakenskapsar, nya: bool) -> Result<Option<Siffror>> {
    let mut ib: Saldon = tjanst::ingaende(db, ar).await?.into_iter().map(|(k, o)| (k, o.raw())).collect();
    if ib.is_empty() {
        return Ok(None);
    }
    let resultat = -[kontoplan::FOREGAENDE_RESULTAT, kontoplan::ARETS_RESULTAT_AB].iter().filter_map(|k| ib.remove(k)).sum::<i64>();
    Ok(Some(balansera(nya, &ib, resultat, None, BTreeMap::new())))
}

/// Raderna med rubriker och summor. Poster utan belopp båda åren utelämnas, och grupper utan poster.
fn rader(tabell: &[Del], i_ar: &Poster, fore: Option<&Poster>) -> Vec<K2Rad> {
    let mut ut: Vec<K2Rad> = Vec::new();
    // Summorna för gruppen, rubriken och allt, och om de har någon post
    let mut summor = [(0, 0, false); 3];
    let nolla = |s: &mut [(i64, i64, bool); 3], till: usize| s[..till].fill((0, 0, false));
    let rad = |slag, id: &str, namn: &str, kr: Option<(i64, i64)>| K2Rad {
        slag,
        id: id.into(),
        namn: namn.into(),
        kronor: kr.map(|k| k.0),
        foregaende_kr: kr.filter(|_| fore.is_some()).map(|k| k.1),
        not: None,
    };
    let mut vantar: [Option<&str>; 2] = [None, None];
    for d in tabell {
        match *d {
            Del::Rubrik(namn) => {
                nolla(&mut summor, 2);
                vantar = [Some(namn), None];
            }
            Del::Underrubrik(namn) => {
                nolla(&mut summor, 1);
                vantar[1] = Some(namn);
            }
            Del::Post(id, namn, _) => {
                let belopp = |p: &Poster| p.get(id).copied().unwrap_or(0);
                let (kr, f) = (belopp(i_ar), fore.map_or(0, belopp));
                if kr == 0 && f == 0 {
                    continue;
                }
                for (i, slag) in [Slag::Rubrik, Slag::Underrubrik].into_iter().enumerate() {
                    if let Some(namn) = vantar[i].take() {
                        ut.push(rad(slag, "", namn, None));
                    }
                }
                summor.iter_mut().for_each(|s| *s = (s.0 + kr, s.1 + f, true));
                ut.push(rad(Slag::Post, id, namn, Some((kr, f))));
            }
            Del::Summa(namn, omfang) => {
                let (kr, f, finns) = summor[omfang as usize];
                if finns || omfang == Omfang::Allt {
                    ut.push(rad(Slag::Summa, "", namn, Some((kr, f))));
                }
            }
        }
    }
    ut
}

fn summa(rader: &[K2Rad], namn: &str) -> i64 {
    rader.iter().find(|r| r.slag == Slag::Summa && r.namn == namn).and_then(|r| r.kronor).unwrap_or(0)
}

/// Skattesatsen för årets uppskjutna skatt i obeskattade reserver (5.5 och exempel 5 a).
fn egetkapitaldel(ar: &Rakenskapsar) -> f64 {
    let skatt = match ar.start.get(..4).and_then(|a| a.parse::<i32>().ok()).unwrap_or(2021) {
        2021.. => 0.206,
        2019..=2020 => 0.214,
        _ => 0.22,
    };
    1.0 - skatt
}

fn flerarsrad(ar: &Rakenskapsar, s: &Siffror) -> FlerarsRad {
    let resultat = s.resultat.as_ref();
    let summor = resultat.map(|r| rader(k2_poster::RESULTAT, r, None)).unwrap_or_default();
    let grupp = |poster: &[&str]| -> i64 { poster.iter().filter_map(|p| s.skulder.get(p)).sum() };
    let ek = grupp(&[k2_poster::AKTIEKAPITAL, "ej_registrerat", "bunden_overkursfond", "uppskrivningsfond", "reservfond", FRI_OVERKURSFOND, BALANSERAT, ARETS_RESULTAT]);
    let obeskattat = grupp(&["periodiseringsfonder", "overavskrivningar", "ovriga_obeskattade"]);
    let balans: i64 = s.tillgangar.values().sum();
    let soliditet = if balans > 0 { (ek as f64 + obeskattat as f64 * egetkapitaldel(ar)) / balans as f64 * 100.0 } else { 0.0 };
    FlerarsRad {
        ar: ar.etikett(),
        nettoomsattning_kr: resultat.and_then(|r| r.get(k2_poster::NETTOOMSATTNING).copied()).unwrap_or(0),
        resultat_efter_fin_kr: summa(&summor, k2_poster::EFTER_FINANSIELLA),
        soliditet_procent: (soliditet * 10.0).round() / 10.0,
    }
}

/// Varierar omsättningen mer än 30 % mellan två år i följd (5.5)?
fn varierar(oversikt: &[FlerarsRad]) -> bool {
    oversikt.windows(2).any(|a| {
        let (nu, fore) = (i128::from(a[0].nettoomsattning_kr), i128::from(a[1].nettoomsattning_kr));
        (nu - fore).abs() * 100 > fore.abs() * 30
    })
}

struct Rad {
    ver: i64,
    kalla: String,
    konto: u16,
    ore: i64,
}

/// Årets rader på verifikationer som rör kontona. Verifikationer som rättats samma år och rättelserna är inte med.
async fn arets_rader(db: &Db, ar_id: i64, fran: u16, till: u16) -> Result<Vec<Rad>> {
    let rader: Vec<(i64, String, i64, i64)> = sqlx::query_as(
        "SELECT v.id, v.kalla, r.konto_id, r.ore FROM verifikationrad r JOIN verifikation v ON v.id = r.verifikation_id \
         WHERE v.ar_id = ?1 AND v.kalla <> 'arsavslut' \
           AND EXISTS (SELECT 1 FROM verifikationrad e WHERE e.verifikation_id = v.id AND e.konto_id BETWEEN ?2 AND ?3) \
           AND NOT EXISTS (SELECT 1 FROM verifikation x WHERE x.rattar_id = v.id AND x.ar_id = v.ar_id) \
           AND NOT EXISTS (SELECT 1 FROM verifikation a WHERE a.id = v.rattar_id AND a.ar_id = v.ar_id) \
         ORDER BY v.id, r.id",
    )
    .bind(ar_id)
    .bind(fran)
    .bind(till)
    .fetch_all(db.pool())
    .await?;
    Ok(rader.into_iter().map(|(ver, kalla, konto, ore)| Rad { ver, kalla, konto: konto as u16, ore }).collect())
}

fn ek_post(tabell: &[Del], konto: u16) -> Option<&'static str> {
    match konto {
        // Förra årets resultat står för sig tills det har balanserats
        kontoplan::FOREGAENDE_RESULTAT | kontoplan::ARETS_RESULTAT_AB => Some(ARETS_RESULTAT),
        2080..=2099 => k2_poster::hitta(tabell, konto),
        _ => None,
    }
}

/// Raderna i exempel 5 b, valda efter vilka konton verifikationen rör.
async fn eget_kapital(db: &Db, ar: &Rakenskapsar, nya: bool, i_ar: &Siffror, fore: Option<&Siffror>) -> Result<EgetKapitalTabell> {
    const BALANSERAS: &str = "Balanseras i ny räkning";
    const UTDELNING: &str = "Utdelning enligt stämman";
    const ORDNING: &[&str] = &[
        UTDELNING,
        BALANSERAS,
        "Nyemission",
        "Fondemission",
        "Registrering av aktiekapital",
        "Minskning av aktiekapitalet",
        "Erhållna aktieägartillskott",
        "Återbetalda aktieägartillskott",
        "Förändring av uppskrivningsfond",
        "Övriga förändringar",
    ];
    let tabell = k2_poster::eget_kapital_och_skulder(nya);
    let mut andring: BTreeMap<&str, Poster> = BTreeMap::new();
    let mut lagg = |rad: &'static str, post: &'static str, ore: i64| *andring.entry(rad).or_default().entry(post).or_default() += ore;

    let rader = arets_rader(db, ar.id, 2080, 2099).await?;
    let forra_resultatet = |k: u16| matches!(k, kontoplan::FOREGAENDE_RESULTAT | kontoplan::ARETS_RESULTAT_AB);
    let kvar_att_balansera = -tjanst::ingaende(db, ar)
        .await?
        .into_iter()
        .map(|(k, o)| (k, o.raw()))
        .chain(rader.iter().map(|r| (r.konto, r.ore)))
        .filter(|(k, _)| forra_resultatet(*k))
        .map(|(_, o)| o)
        .sum::<i64>();
    for ver in rader.chunk_by(|a, b| a.ver == b.ver) {
        let har = |konton: &[u16]| ver.iter().any(|r| konton.contains(&r.konto));
        let bara_ek = ver.iter().all(|r| (2080..=2099).contains(&r.konto));
        let mut poster = Poster::new();
        for r in ver {
            if let Some(post) = ek_post(&tabell, r.konto) {
                *poster.entry(post).or_default() -= r.ore;
            }
        }
        let netto: i64 = poster.values().sum();
        let slag = if har(&[2097, 2098, 2099]) && !har(&[2081, 2082]) || har(&[kontoplan::OUTTAGEN_UTDELNING]) {
            // Utdelningen skiljs från det som flyttas mellan posterna
            if netto != 0 {
                *poster.entry(BALANSERAT).or_default() -= netto;
                lagg(if har(&[kontoplan::OUTTAGEN_UTDELNING]) { UTDELNING } else { "Övriga förändringar" }, BALANSERAT, netto);
            }
            BALANSERAS
        } else if har(&[2082]) && ver.iter().all(|r| matches!(r.konto, 2081 | 2082)) {
            "Registrering av aktiekapital"
        } else if har(&[2081, 2082]) {
            match netto {
                _ if bara_ek => "Fondemission",
                0.. => "Nyemission",
                _ => "Minskning av aktiekapitalet",
            }
        } else if har(&[2093]) && netto != 0 {
            if netto > 0 { "Erhållna aktieägartillskott" } else { "Återbetalda aktieägartillskott" }
        } else if har(&[2085]) {
            "Förändring av uppskrivningsfond"
        } else {
            "Övriga förändringar"
        };
        poster.into_iter().for_each(|(post, ore)| lagg(slag, post, ore));
    }
    // Det som ligger kvar på 2098 vid årets slut redovisas som balanserat resultat
    if kvar_att_balansera != 0 {
        lagg(BALANSERAS, ARETS_RESULTAT, -kvar_att_balansera);
        lagg(BALANSERAS, BALANSERAT, kvar_att_balansera);
    }

    let tomt = Poster::new();
    let ingang = fore.map_or(&tomt, |f| &f.skulder);
    let kr = |p: &Poster, post: &str| p.get(post).copied().unwrap_or(0);
    let andring: BTreeMap<&str, Poster> =
        andring.into_iter().map(|(rad, p)| (rad, p.into_iter().map(|(post, o)| (post, kronor(o))).collect())).collect();
    let kolumner: Vec<(&'static str, &'static str)> = tabell
        .iter()
        .filter_map(|d| match d {
            Del::Post(id, namn, konton) if (2080..=2099).contains(&konton[0].0) => Some((*id, *namn)),
            _ => None,
        })
        .filter(|(id, _)| {
            *id == ARETS_RESULTAT || kr(&i_ar.skulder, id) != 0 || kr(ingang, id) != 0 || andring.values().any(|p| kr(p, id) != 0)
        })
        .collect();
    let mut ut: Vec<(String, Vec<i64>)> = Vec::new();
    let mut rad = |namn: &str, belopp: Vec<i64>, alltid: bool| {
        if alltid || belopp.iter().any(|b| *b != 0) {
            let total = belopp.iter().sum();
            ut.push((namn.to_string(), belopp.into_iter().chain([total]).collect()));
        }
    };
    let per_kolumn = |p: &Poster| kolumner.iter().map(|(id, _)| kr(p, id)).collect::<Vec<i64>>();
    rad("Belopp vid årets ingång", per_kolumn(ingang), true);
    for namn in ORDNING {
        if let Some(p) = andring.get(namn) {
            rad(namn, per_kolumn(p), false);
        }
    }
    // Det som skiljer mot balansräkningen: ören, eller något som inte gick att förklara ur verifikationerna
    let rest: Vec<i64> = kolumner
        .iter()
        .map(|(id, _)| {
            let resultat = if *id == ARETS_RESULTAT { i_ar.arets_resultat } else { 0 };
            kr(&i_ar.skulder, id) - kr(ingang, id) - resultat - andring.values().map(|p| kr(p, id)).sum::<i64>()
        })
        .collect();
    rad(if rest.iter().all(|r| r.abs() <= 3) { "Avrundning" } else { "Ej förklarad skillnad" }, rest, false);
    rad("Årets resultat", kolumner.iter().map(|(id, _)| if *id == ARETS_RESULTAT { i_ar.arets_resultat } else { 0 }).collect(), true);
    rad("Belopp vid årets utgång", per_kolumn(&i_ar.skulder), true);
    Ok(EgetKapitalTabell { kolumner: kolumner.iter().map(|(_, namn)| namn.to_string()).chain(["Totalt".into()]).collect(), rader: ut })
}

/// Ackumulerade avskrivningar slutar på 9 och nedskrivningar på 8 i BAS.
#[derive(Clone, Copy, PartialEq)]
enum Vardeslag {
    Anskaffning,
    Avskrivning,
    Nedskrivning,
}

fn vardeslag(post: &str, konto: u16) -> Vardeslag {
    match konto % 10 {
        _ if k2_poster::PAGAENDE.contains(&post) => Vardeslag::Anskaffning,
        _ if matches!(konto, 1337 | 1347) => Vardeslag::Nedskrivning,
        9 if konto < 1300 => Vardeslag::Avskrivning,
        8 | 9 => Vardeslag::Nedskrivning,
        _ => Vardeslag::Anskaffning,
    }
}

struct Anlaggning {
    post: &'static str,
    not: Not,
    skrivs_av: bool,
}

/// Anskaffningsvärden, avskrivningar och nedskrivningar per post (5 kap. 8 § ÅRL och 18.10).
async fn anlaggningar(db: &Db, ar: &Rakenskapsar, tabell: &[Del], redovisat: &Poster) -> Result<Vec<Anlaggning>> {
    use Vardeslag::{Anskaffning, Avskrivning, Nedskrivning};
    let ib = tjanst::ingaende(db, ar).await?;
    let arets = arets_rader(db, ar.id, 1000, 1399).await?;
    let mut ut = Vec::new();
    for d in tabell {
        let Del::Post(post, namn, konton) = *d else { continue };
        if konton[0].0 >= 1400 {
            continue;
        }
        let har = |k: u16| konton.iter().any(|&(a, b)| (a..=b).contains(&k));
        let ingang = |slag| -> i64 { ib.iter().filter(|(k, _)| har(**k) && vardeslag(post, **k) == slag).map(|(_, o)| o.raw()).sum() };
        // En avskrivning kan vara bokförd direkt på tillgången
        let rorelse = |slag, plus: bool| -> i64 {
            arets
                .iter()
                .filter(|r| har(r.konto) && (r.ore > 0) == plus)
                .filter(|r| {
                    let radens = match vardeslag(post, r.konto) {
                        Anskaffning if r.kalla == "avskrivning" => Avskrivning,
                        s => s,
                    };
                    radens == slag
                })
                .map(|r| r.ore)
                .sum()
        };
        let mut belopp: Vec<(String, i64)> = Vec::new();
        let mut utgang = 0;
        for (slag, ord) in [(Avskrivning, "avskrivningar"), (Nedskrivning, "nedskrivningar")] {
            let (ing, ater, nya) = (kronor(ingang(slag)), kronor(rorelse(slag, true)), kronor(rorelse(slag, false)));
            if ing == 0 && ater == 0 && nya == 0 {
                continue;
            }
            belopp.push((format!("Ingående {ord}"), ing));
            belopp.push((format!("Återförda {ord}"), ater));
            belopp.push((format!("Årets {ord}"), nya));
            belopp.push((format!("Utgående {ord}"), ing + ater + nya));
            utgang += ing + ater + nya;
        }
        let redovisat = redovisat.get(post).copied().unwrap_or(0);
        let (kopt, salt) = (kronor(rorelse(Anskaffning, true)), kronor(rorelse(Anskaffning, false)));
        let utg_ansk = redovisat - utgang;
        if utg_ansk == 0 && kopt == 0 && salt == 0 && belopp.is_empty() {
            continue;
        }
        let skrivs_av = belopp.iter().any(|(n, _)| n.ends_with(" avskrivningar"));
        let mut alla = vec![
            // Räknas baklänges från balansräkningen, så att noten alltid går ihop
            ("Ingående anskaffningsvärden".to_string(), utg_ansk - kopt - salt),
            ("Inköp".to_string(), kopt),
            ("Försäljningar och utrangeringar".to_string(), salt),
            ("Utgående anskaffningsvärden".to_string(), utg_ansk),
        ];
        alla.append(&mut belopp);
        alla.push(("Redovisat värde".to_string(), redovisat));
        alla.retain(|(n, b)| *b != 0 || n.contains("gående ") || n == "Redovisat värde");
        ut.push(Anlaggning { post, not: Not { rubrik: namn.into(), belopp: alla, ..Not::default() }, skrivs_av });
    }
    Ok(ut)
}

/// Nyttjandeperioden ur inventarieregistret, till exempel "3–5 år".
fn period_ur_registret(inventarier: &[Inventarie], tabell: &[Del], post: &str) -> Option<String> {
    let tider: BTreeSet<i64> = inventarier
        .iter()
        .filter(|i| k2_poster::hitta(tabell, i.konto_id as u16) == Some(post))
        .filter_map(|i| i.anvandningstid)
        .collect();
    let (min, max) = (tider.first()?, tider.last()?);
    Some(if min == max { format!("{min} år") } else { format!("{min}–{max} år") })
}

fn sparade(ar: &Rakenskapsar) -> Option<K2Uppgifter> {
    let mut u: K2Uppgifter = serde_json::from_value(ab_bokslut::uppgift(ar, NYCKEL)?).ok()?;
    u.utdelning_kr = foreslagen_utdelning(ar);
    Some(u)
}

pub(crate) fn foreslagen_utdelning(ar: &Rakenskapsar) -> i64 {
    ab_bokslut::uppgift(ar, "disposition").and_then(|d| d["utdelning_kr"].as_i64()).unwrap_or(0)
}

/// Årets uppgifter, eller ett förslag från förra året med det som brukar vara lika.
fn uppgifter(ar: &Rakenskapsar, fore: Option<&Rakenskapsar>, foretagets_verksamhet: &str) -> (K2Uppgifter, bool) {
    if let Some(u) = sparade(ar) {
        return (u, false);
    }
    let gammal = fore.and_then(sparade).unwrap_or_default();
    let verksamhet = if gammal.verksamhet.is_empty() { foretagets_verksamhet.into() } else { gammal.verksamhet };
    let underskrifter = gammal.underskrifter.into_iter().map(|u| Underskrift { datum: String::new(), ..u }).collect();
    let forslag = K2Uppgifter {
        verksamhet,
        principer: gammal.principer,
        nyttjandeperioder: gammal.nyttjandeperioder,
        ort: gammal.ort,
        underskrifter,
        utdelning_kr: foreslagen_utdelning(ar),
        ..K2Uppgifter::default()
    };
    let finns = forslag != K2Uppgifter::default();
    (forslag, finns)
}

/// Fritt eget kapital som det står i balansräkningen. Stämmoprotokollet använder samma belopp.
pub(crate) async fn fritt_eget_kapital_kr(db: &Db, ar: &Rakenskapsar) -> Result<i64> {
    let s = siffror(db, ar, nya_lydelsen(ar)).await?;
    Ok([FRI_OVERKURSFOND, BALANSERAT, ARETS_RESULTAT].iter().filter_map(|p| s.skulder.get(p)).sum())
}

/// Sammanställer årsredovisningen. Det som saknas står i `fel` och `varningar`.
pub async fn berakna(db: &Db, ar: &Rakenskapsar) -> Result<K2Arsredovisning> {
    berakna_med_anstallda(db, ar, None).await
}

/// Som [`berakna`], med medelantalet anställda (5 kap. 20 § ÅRL) i stället för det sparade.
/// Utan antal är det 0 om inga löner är bokförda på 7000–7399.
pub async fn berakna_med_anstallda(db: &Db, ar: &Rakenskapsar, medelantal_anstallda: Option<u32>) -> Result<K2Arsredovisning> {
    krav_ab(db, ar.foretag_id).await?;
    let f = hamta_foretag(db, ar.foretag_id).await?;
    let nya = nya_lydelsen(ar);
    let (tabell_t, tabell_s) = (k2_poster::tillgangar(nya), k2_poster::eget_kapital_och_skulder(nya));
    let mut fel = Vec::new();
    let mut varningar = Vec::new();

    let i_ar = siffror(db, ar, nya).await?;
    let foregaende = tjanst::foregaende_ar(db, ar).await?;
    let fore = match &foregaende {
        // Jämförelsetalen ställs upp som årets siffror
        Some(fa) => Some(siffror(db, fa, nya).await?),
        None => siffror_ur_ingaende(db, ar, nya).await?,
    };
    let (u, uppgifter_foreslagna) = uppgifter(ar, foregaende.as_ref(), &f.verksamhet);

    // Balansen och kontona
    for (konto, ore) in &i_ar.utan_post {
        fel.push(format!("Konto {konto} har {} kr men ingen post i K2. Flytta beloppet till ett annat konto.", Ore(*ore).kr()));
    }
    if i_ar.utan_post.is_empty() && i_ar.balans_ore != 0 {
        fel.push(format!("Balansräkningen går inte ihop. Skillnaden är {} kr.", Ore(i_ar.balans_ore).kr()));
    }
    for (konto, ore) in fore.iter().flat_map(|s| &s.utan_post) {
        varningar.push(format!("Förra året: konto {konto} har {} kr men ingen post i K2, så beloppet saknas i jämförelsetalen.", Ore(*ore).kr()));
    }
    if fore.as_ref().is_some_and(|s| s.resultat.is_none()) {
        varningar.push("Förra årets resultaträkning finns inte i Grundbok. Skriv in jämförelsetalen för hand (3 kap. 5 § ÅRL).".into());
    }
    if ar.start.as_str() < FORSTA_START_KONTROLLERAD {
        varningar.push(format!("Årsredovisningen är kontrollerad mot K2-reglerna för räkenskapsår från {FORSTA_START_KONTROLLERAD}. Det här året är äldre."));
    }

    // Får bolaget använda K2? (1.1–1.1C)
    let fragor: Vec<K2Fraga> =
        HINDER.iter().filter(|(_, _, bara_nya)| nya || !bara_nya).map(|(id, text, _)| K2Fraga { id: (*id).into(), text: (*text).into() }).collect();
    if fragor.iter().any(|f| !u.hinder.contains_key(&f.id)) {
        fel.push("Svara på alla frågor om bolaget får använda K2.".into());
    }
    for fraga in fragor.iter().filter(|f| u.hinder.get(&f.id) == Some(&true)) {
        fel.push(format!("Bolaget får inte använda K2, eftersom svaret är ja på frågan: {}", fraga.text));
    }

    // Förvaltningsberättelsen
    if f.sate.trim().is_empty() {
        fel.push("Fyll i bolagets säte under Företaget (5.2).".into());
    }
    if u.verksamhet.trim().is_empty() {
        fel.push("Beskriv vilken verksamhet bolaget bedriver (5.3).".into());
    }
    let mut flerarsoversikt = vec![flerarsrad(ar, &i_ar)];
    let (mut aldst, mut aldsta) = (ar.clone(), foregaende.clone());
    while let Some(a) = aldsta.filter(|_| flerarsoversikt.len() < 4) {
        flerarsoversikt.push(flerarsrad(&a, &siffror(db, &a, nya).await?));
        aldsta = tjanst::foregaende_ar(db, &a).await?;
        aldst = a;
    }
    for t in u.tidigare_ar.iter().take(4 - flerarsoversikt.len()) {
        flerarsoversikt.push(FlerarsRad {
            ar: t.ar.clone(),
            nettoomsattning_kr: t.nettoomsattning_kr,
            resultat_efter_fin_kr: t.resultat_efter_fin_kr,
            soliditet_procent: t.soliditet_procent,
        });
    }
    if flerarsoversikt.len() < 4 && !tjanst::ingaende(db, &aldst).await?.is_empty() {
        varningar.push("Bolaget är äldre än året i Grundbok. Fyll i de tidigare åren i flerårsöversikten, sammanlagt fyra år (5.5).".into());
    }
    if varierar(&flerarsoversikt) && u.omsattning_kommentar.trim().is_empty() {
        fel.push("Nettoomsättningen varierar mer än 30 % mellan åren. Skriv en kommentar om varför (5.5).".into());
    }
    let ek = eget_kapital(db, ar, nya, &i_ar, fore.as_ref()).await?;
    if ek.rader.iter().any(|(namn, _)| namn == "Ej förklarad skillnad") {
        varningar.push("Förändringarna i eget kapital går inte att förklara helt ur verifikationerna. Kontrollera tabellen.".into());
    }

    // Resultatdispositionen (5.8)
    let post_kr = |id: &str| i_ar.skulder.get(id).copied().unwrap_or(0);
    let medel: Vec<(String, i64)> = [(FRI_OVERKURSFOND, "Fri överkursfond"), (BALANSERAT, "Balanserat resultat"), (ARETS_RESULTAT, "Årets resultat")]
        .into_iter()
        .map(|(id, namn)| (namn.to_string(), post_kr(id)))
        .filter(|(namn, kr)| *kr != 0 || namn == "Årets resultat")
        .collect();
    let fritt: i64 = medel.iter().map(|(_, kr)| kr).sum();
    let disposition = Resultatdisposition { medel, till_forfogande_kr: fritt, utdelning_kr: u.utdelning_kr, balanseras_kr: fritt - u.utdelning_kr };
    if u.utdelning_kr > fritt.max(0) {
        fel.push(format!("Den föreslagna utdelningen är större än fritt eget kapital, {fritt} kr (17 kap. 3 § ABL)."));
    }
    if u.utdelning_kr > 0 && u.yttrande_utdelning.trim().is_empty() {
        fel.push("Styrelsen måste motivera att utdelningen är försvarlig (18 kap. 4 § ABL). Fyll i yttrandet.".into());
    }
    let summa_ek: i64 = ek.rader.last().and_then(|(_, b)| b.last()).copied().unwrap_or(0);
    if summa_ek * 2 < post_kr(k2_poster::AKTIEKAPITAL) {
        varningar.push("Eget kapital är mindre än halva aktiekapitalet. Styrelsen ska genast upprätta en kontrollbalansräkning (25 kap. 13 § ABL), och det ska stå bland händelserna efter årets slut (18.22).".into());
    }

    // Noterna (18.2): principer, noter till poster och sist övriga
    let ror = tjanst::rorelser(db, ar.id, None, None, true).await?;
    let har_lonekostnader = ror.iter().any(|(&k, v)| (7000..=7399).contains(&k) && !v.is_zero());
    let anstallda = medelantal_anstallda.or(u.medelantal_anstallda).or((!har_lonekostnader).then_some(0));
    if anstallda.is_none() {
        fel.push("Det finns bokförda lönekostnader under året. Ange medelantal_anstallda (5 kap. 20 § ÅRL).".into());
    }
    let inventarier: Vec<Inventarie> = sqlx::query_as("SELECT * FROM inventarie WHERE foretag_id = ? AND anskaffad <= ? ORDER BY id")
        .bind(ar.foretag_id)
        .bind(&ar.slut)
        .fetch_all(db.pool())
        .await?;
    let anlaggning = anlaggningar(db, ar, &tabell_t, &i_ar.tillgangar).await?;
    let mut principer = vec!["Årsredovisningen är upprättad enligt årsredovisningslagen och Bokföringsnämndens allmänna råd (BFNAR 2016:10) om årsredovisning i mindre företag (K2).".to_string()];
    let mut saknar_nyttjandeperiod = Vec::new();
    for a in anlaggning.iter().filter(|a| a.skrivs_av) {
        let egen = u.nyttjandeperioder.get(a.post).map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
        let registret = period_ur_registret(&inventarier, &tabell_t, a.post);
        if registret.is_none() {
            saknar_nyttjandeperiod.push(K2Fraga { id: a.post.into(), text: a.not.rubrik.clone() });
        }
        match egen.or(registret) {
            Some(p) => principer.push(format!("Nyttjandeperiod för {}: {p}. Avskrivningen är linjär om inget annat anges.", a.not.rubrik.to_lowercase())),
            None => fel.push(format!("Ange nyttjandeperioden för {} (18.4).", a.not.rubrik.to_lowercase())),
        }
    }
    if ror.iter().any(|(&k, v)| (8850..=8859).contains(&k) && !v.is_zero()) || post_kr("overavskrivningar") != 0 {
        principer.push("Skillnaden mellan avskrivning enligt plan och skattemässig avskrivning redovisas som överavskrivning.".into());
    }
    principer.extend(stycken(&u.principer));
    for a in &anlaggning {
        // Registret och bokföringen ska ha samma anskaffningsvärden
        let register: i64 = inventarier
            .iter()
            .filter(|i| i.avgang.is_empty() || i.avgang_datum.as_deref().is_some_and(|d| d > ar.slut.as_str()))
            .filter(|i| k2_poster::hitta(&tabell_t, i.konto_id as u16) == Some(a.post))
            .map(|i| i.anskaffning_ore)
            .sum();
        let bokfort = a.not.belopp.iter().find(|(n, _)| n == "Utgående anskaffningsvärden").map_or(0, |(_, b)| *b);
        if register != 0 && (kronor(register) - bokfort).abs() > 1 {
            varningar.push(format!(
                "{}: anskaffningsvärdet är {bokfort} kr i bokföringen men {} kr i inventarieregistret. Kontrollera noten.",
                a.not.rubrik,
                kronor(register)
            ));
        }
    }

    let mut noter = vec![Not { rubrik: "Redovisningsprinciper".into(), text: principer, ..Not::default() }];
    let mut notnummer: BTreeMap<&str, usize> = BTreeMap::new();
    notnummer.insert(k2_poster::PERSONALKOSTNADER, 2);
    let fore_anstallda = foregaende.as_ref().and_then(sparade).and_then(|u| u.medelantal_anstallda);
    let mut anstalldtext = vec![match anstallda {
        Some(0) => "Bolaget har inte haft några anställda under räkenskapsåret. Medelantalet anställda är 0.".to_string(),
        Some(n) => format!("Medelantalet anställda under räkenskapsåret är {n}."),
        None => "Medelantalet anställda är inte ifyllt.".to_string(),
    }];
    anstalldtext.extend(fore_anstallda.map(|n| format!("Föregående år var det {n}.")));
    noter.push(Not { rubrik: "Medelantalet anställda".into(), text: anstalldtext, ..Not::default() });
    let textnot = |rubrik: &str, text: &str| Some(stycken(text)).filter(|t| !t.is_empty()).map(|text| Not { rubrik: rubrik.into(), text, ..Not::default() });
    noter.extend(textnot("Exceptionella intäkter och kostnader", &u.exceptionella_poster));
    for a in anlaggning {
        noter.push(a.not);
        notnummer.insert(a.post, noter.len());
    }
    if let Some(kr) = u.skulder_over_fem_ar_kr.filter(|kr| *kr != 0) {
        noter.push(Not { rubrik: "Långfristiga skulder".into(), belopp: vec![("Skulder som ska betalas senare än fem år efter balansdagen".into(), kr)], ..Not::default() });
    }
    noter.extend(textnot("Ställda säkerheter", &u.sakerheter));
    noter.extend(textnot("Eventualförpliktelser", &u.eventualforpliktelser));
    noter.extend(textnot("Lån och säkerheter till styrelse och ledning", &u.lan_till_ledningen));
    noter.extend(textnot("Väsentliga händelser efter räkenskapsårets slut", &u.handelser_efter));
    noter.extend(textnot("Övriga upplysningar", &u.ovriga_noter));
    noter.iter_mut().enumerate().for_each(|(i, n)| n.nr = i + 1);
    if u.underskrifter.is_empty() {
        varningar.push("Ingen underskrift är ifylld. Alla i styrelsen och en eventuell vd ska skriva under (2 kap. 7 § ÅRL).".into());
    }

    let mut resultat = rader(k2_poster::RESULTAT, i_ar.resultat.as_ref().unwrap_or(&Poster::new()), fore.as_ref().and_then(|s| s.resultat.as_ref()));
    let mut tillgangar = rader(&tabell_t, &i_ar.tillgangar, fore.as_ref().map(|s| &s.tillgangar));
    let mut ek_och_skulder = rader(&tabell_s, &i_ar.skulder, fore.as_ref().map(|s| &s.skulder));
    for r in resultat.iter_mut().chain(&mut tillgangar).chain(&mut ek_och_skulder) {
        r.not = notnummer.get(r.id.as_str()).copied();
    }

    Ok(K2Arsredovisning {
        foretag_namn: if f.i_likvidation { format!("{} i likvidation", f.namn) } else { f.namn },
        orgnr: f.orgnr,
        sate: f.sate,
        i_likvidation: f.i_likvidation,
        ar: ar.etikett(),
        start: ar.start.clone(),
        slut: ar.slut.clone(),
        avslutat: ar.stangt,
        foregaende_ar: match (&foregaende, &fore) {
            (Some(a), _) => Some(a.etikett()),
            (None, Some(_)) => Some("Föregående år".into()),
            (None, None) => None,
        },
        flerarsoversikt,
        eget_kapital: ek,
        disposition,
        summa_tillgangar_kr: summa(&tillgangar, "SUMMA TILLGÅNGAR"),
        summa_ek_skulder_kr: summa(&ek_och_skulder, "SUMMA EGET KAPITAL OCH SKULDER"),
        resultat,
        tillgangar,
        ek_och_skulder,
        arets_resultat_kr: i_ar.arets_resultat,
        medelantal_anstallda: anstallda,
        har_lonekostnader,
        noter,
        uppgifter: u,
        uppgifter_foreslagna,
        fragor,
        saknar_nyttjandeperiod,
        fel,
        varningar,
    })
}

fn stycken(text: &str) -> Vec<String> {
    text.lines().map(str::trim).filter(|r| !r.is_empty()).map(str::to_string).collect()
}

fn kontrollera(u: &K2Uppgifter) -> Result<()> {
    if let Some(id) = u.hinder.keys().find(|id| !HINDER.iter().any(|(h, ..)| h == id)) {
        return Err(Fel::regel(format!("Frågan {id} finns inte")));
    }
    let nya = k2_poster::tillgangar(true);
    let finns = |id: &str| nya.iter().any(|d| matches!(d, Del::Post(p, _, konton) if *p == id && konton[0].0 < 1300));
    if let Some(id) = u.nyttjandeperioder.keys().find(|id| !finns(id)) {
        return Err(Fel::regel(format!("Posten {id} finns inte bland anläggningstillgångarna")));
    }
    if u.utdelning_kr < 0 || u.skulder_over_fem_ar_kr.is_some_and(|kr| kr < 0) {
        return Err(Fel::regel("Belopp skrivs utan minus"));
    }
    if u.tidigare_ar.len() > 3 {
        return Err(Fel::regel("Flerårsöversikten har högst tre tidigare år"));
    }
    if u.tidigare_ar.iter().any(|t| t.ar.trim().is_empty() || !t.soliditet_procent.is_finite()) {
        return Err(Fel::regel("Ange vilket år varje rad i flerårsöversikten gäller"));
    }
    if u.underskrifter.iter().any(|p| p.namn.trim().is_empty()) {
        return Err(Fel::regel("Ange namnet på alla som ska skriva under"));
    }
    for datum in u.underskrifter.iter().map(|p| &p.datum).chain([&u.datum]).filter(|d| !d.is_empty()) {
        chrono::NaiveDate::parse_from_str(datum, "%Y-%m-%d").map_err(|_| Fel::regel(format!("{datum} är inte ett datum (ÅÅÅÅ-MM-DD)")))?;
    }
    Ok(())
}

/// Sparar det som inte går att räkna ur bokföringen. Allt ersätts. Går även när året är avslutat, tills
/// årsredovisningen är undertecknad. Redan upprättade årsredovisningar ändras inte.
pub async fn spara(db: &Db, ctx: &ForetagCtx, ar_id: i64, u: &K2Uppgifter) -> Result<K2Arsredovisning> {
    krav_ab(db, ctx.id()).await?;
    kontrollera(u)?;
    let mut tx = db.begin_handelse(ctx, "ab_spara_k2_uppgifter").await?;
    let hamta = "SELECT * FROM rakenskapsar WHERE id = ? AND foretag_id = ?";
    let ar: Rakenskapsar = sqlx::query_as(hamta)
        .bind(ar_id)
        .bind(ctx.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Fel::saknas("Räkenskapsåret finns inte"))?;
    crate::arsbokslut::neka_om_undertecknat(&mut tx, ctx.id(), ar.id).await?;
    // Utdelningen har en egen plats, eftersom stämmoprotokollet läser den
    let mut varde = serde_json::to_value(u)?;
    varde.as_object_mut().expect("uppgifterna är ett objekt").remove("utdelning_kr");
    spara_uppgift(&mut tx, ar.id, NYCKEL, Some(varde)).await?;
    let disposition = (u.utdelning_kr > 0).then(|| serde_json::json!({ "utdelning_kr": u.utdelning_kr }));
    spara_uppgift(&mut tx, ar.id, "disposition", disposition).await?;
    let ar: Rakenskapsar = sqlx::query_as(hamta).bind(ar_id).bind(ctx.id()).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    berakna(db, &ar).await
}
