//! Kundregistret som CSV-fil: export, granskning av en fil och import.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use crate::bankfil::{poster, AVGRANSARE};
use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::faktura::{andra_kund_i, Kund, UppdateraKund};
use crate::types::{Fel, Result};

/// Så många kunder kan importeras på en gång.
const MAX_ANTAL: usize = 10_000;

/// Fältets namn, rubriken i exporten och andra rubriker som känns igen. Ordningen avgör vilket fält som får välja först,
/// så att till exempel "E-postadress" inte tas för adressen.
const FALT: [(&str, &str, &[&str]); 11] = [
    ("epost", "E-post", &["epost", "e-postadress", "mejl", "mail", "email", "e-mail"]),
    ("momsregnr", "Momsregistreringsnummer", &["momsregnr", "momsreg.nr", "momsnummer", "vat-nummer", "vat-nr", "vat number", "vat"]),
    ("orgnr", "Organisationsnummer", &["orgnr", "org.nr", "org nr", "org-nr", "org.nummer", "personnummer", "organisation number"]),
    ("postnr", "Postnummer", &["postnr", "post nr", "zip", "zip code", "postal code"]),
    ("ort", "Ort", &["postort", "stad", "city"]),
    ("land", "Land", &["country"]),
    ("adress", "Adress", &["postadress", "gatuadress", "utdelningsadress", "adress 1", "address", "street"]),
    ("referens", "Referens", &["er referens", "kontaktperson", "kontakt", "reference"]),
    ("betalningsvillkor", "Betalningsvillkor", &["villkor", "payment terms"]),
    ("aktiv", "Aktiv", &["active"]),
    ("namn", "Namn", &["kundnamn", "företagsnamn", "företag", "kund", "name", "customer name", "customer"]),
];

/// Ordningen i exporten.
const EXPORT: [&str; 11] =
    ["namn", "orgnr", "momsregnr", "referens", "adress", "postnr", "ort", "land", "epost", "betalningsvillkor", "aktiv"];

/// En cell som ett kalkylprogram annars hade räknat ut som en formel.
fn ar_formel(s: &str) -> bool {
    s.trim_start_matches('\'').starts_with(['=', '+', '-', '@', '\t', '\r'])
}

/// Sätter en apostrof först i det som kan tolkas som en formel. [`las_cell`] tar bort den igen.
fn skriv_cell(s: &str) -> String {
    if ar_formel(s) { format!("'{s}") } else { s.to_string() }
}

fn las_cell(s: &str) -> &str {
    s.strip_prefix('\'').filter(|rest| ar_formel(rest)).unwrap_or(s).trim()
}

/// Alla kunder som en CSV-fil för svenska kalkylprogram: semikolon och UTF-8 med BOM.
pub async fn exportera(db: &Db, foretag_id: i64) -> Result<Vec<u8>> {
    let kunder: Vec<Kund> = sqlx::query_as("SELECT * FROM kund WHERE foretag_id = ? ORDER BY namn, id")
        .bind(foretag_id)
        .fetch_all(db.pool())
        .await?;
    let mut ut = csv::WriterBuilder::new()
        .delimiter(b';')
        .terminator(csv::Terminator::CRLF)
        .from_writer("\u{feff}".as_bytes().to_vec());
    let fel = |e: csv::Error| Fel::regel(format!("Filen kunde inte skapas: {e}"));
    let rubrik = |nyckel: &&str| FALT.iter().find(|(n, ..)| n == nyckel).map_or("", |(_, r, _)| r);
    ut.write_record(EXPORT.iter().map(rubrik)).map_err(fel)?;
    for k in kunder {
        let villkor = k.betalningsvillkor.map(|v| v.to_string()).unwrap_or_default();
        let falt = [&k.namn, &k.orgnr, &k.momsregnr, &k.referens, &k.adress, &k.postnr, &k.ort, &k.land, &k.epost];
        let celler = falt.into_iter().map(|s| skriv_cell(s));
        ut.write_record(celler.chain([villkor, if k.aktiv { "Ja" } else { "Nej" }.to_string()])).map_err(fel)?;
    }
    ut.into_inner().map_err(|e| Fel::regel(format!("Filen kunde inte skapas: {e}")))
}

/// Vilken kolumn, räknat från noll, som innehåller vilket fält.
pub type Kundkolumner = BTreeMap<String, usize>;

#[derive(Debug, Clone, Serialize)]
pub struct GranskadKund {
    /// Radnumret i filen.
    pub rad: usize,
    /// Uppgifterna i filen. Tomma celler är utelämnade.
    pub uppgifter: UppdateraKund,
    /// Kunden som redan finns, om någon.
    pub kund_id: Option<i64>,
    /// Fälten som skulle ändras på den kund som finns.
    pub andrar: Vec<String>,
    /// Varför raden inte går att importera.
    pub fel: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Kundgranskning {
    pub rubriker: Vec<String>,
    /// De första raderna som de står i filen.
    pub prov: Vec<Vec<String>>,
    pub kolumner: Kundkolumner,
    /// Tomt om ingen kolumn har kundens namn.
    pub rader: Vec<GranskadKund>,
}

fn gissa_kolumner(rubriker: &[String]) -> Kundkolumner {
    let sma: Vec<String> = rubriker.iter().map(|r| r.trim().to_lowercase()).collect();
    let mut ut = Kundkolumner::new();
    // Hela rubriker först, så att en delvis träff aldrig tar en kolumn som passar bättre någon annanstans
    for hel in [true, false] {
        for (nyckel, rubrik, andra) in FALT {
            if ut.contains_key(nyckel) {
                continue;
            }
            let rubrik = rubrik.to_lowercase();
            let mut namn = std::iter::once(rubrik.as_str()).chain(andra.iter().copied());
            let traff = namn.find_map(|n| {
                (0..sma.len()).find(|i| {
                    !ut.values().any(|v| v == i) && if hel { sma[*i] == n } else { n.chars().count() > 5 && sma[*i].contains(n) }
                })
            });
            if let Some(i) = traff {
                ut.insert(nyckel.to_string(), i);
            }
        }
    }
    ut
}

/// Siffrorna i ett organisationsnummer, utan århundradet i ett personnummer.
fn orgnr_nyckel(s: &str) -> String {
    let siffror: String = s.chars().filter(char::is_ascii_digit).collect();
    if siffror.len() == 12 { siffror[2..].to_string() } else { siffror }
}

fn namn_nyckel(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn tolka_kund(cell: impl Fn(&str) -> Option<String>) -> (UppdateraKund, Option<String>) {
    let mut fel = None;
    let betalningsvillkor = cell("betalningsvillkor").and_then(|s| {
        // "30" eller "30 dagar"
        let tal = s.split_whitespace().next().and_then(|t| t.parse::<i64>().ok()).filter(|v| (0..=365).contains(v));
        if tal.is_none() {
            fel = Some(format!("Betalningsvillkoret ”{s}” är inte ett antal dagar"));
        }
        tal
    });
    let aktiv = cell("aktiv").and_then(|s| match s.to_lowercase().as_str() {
        "ja" | "j" | "1" | "true" | "yes" | "aktiv" => Some(true),
        "nej" | "n" | "0" | "false" | "no" | "inaktiv" => Some(false),
        _ => {
            fel = Some(format!("Aktiv ska vara Ja eller Nej, inte ”{s}”"));
            None
        }
    });
    let u = UppdateraKund {
        namn: cell("namn"),
        orgnr: cell("orgnr"),
        momsregnr: cell("momsregnr"),
        referens: cell("referens"),
        adress: cell("adress"),
        postnr: cell("postnr"),
        ort: cell("ort"),
        land: cell("land"),
        epost: cell("epost"),
        betalningsvillkor,
        aktiv,
    };
    if u.namn.is_none() {
        fel = Some("Namnet saknas".into());
    }
    (u, fel)
}

fn skillnader(k: &Kund, u: &UppdateraKund) -> Vec<String> {
    let text = [
        ("namn", &k.namn, &u.namn),
        ("orgnr", &k.orgnr, &u.orgnr),
        ("momsregnr", &k.momsregnr, &u.momsregnr),
        ("referens", &k.referens, &u.referens),
        ("adress", &k.adress, &u.adress),
        ("postnr", &k.postnr, &u.postnr),
        ("ort", &k.ort, &u.ort),
        ("land", &k.land, &u.land),
        ("epost", &k.epost, &u.epost),
    ];
    let mut ut: Vec<String> =
        text.iter().filter(|(_, fore, ny)| ny.as_ref().is_some_and(|n| n != fore.trim())).map(|(n, ..)| n.to_string()).collect();
    if u.betalningsvillkor.is_some() && u.betalningsvillkor != k.betalningsvillkor {
        ut.push("betalningsvillkor".into());
    }
    if u.aktiv.is_some_and(|a| a != k.aktiv) {
        ut.push("aktiv".into());
    }
    ut
}

/// Kunden som raden gäller. Organisationsnumret avgör. Har någon av dem inget nummer jämförs namnet.
fn finns<'a>(kunder: &'a [Kund], u: &UppdateraKund) -> Option<&'a Kund> {
    let nr = orgnr_nyckel(u.orgnr.as_deref().unwrap_or(""));
    let namn = namn_nyckel(u.namn.as_deref().unwrap_or(""));
    let samma_namn = |k: &&Kund| namn_nyckel(&k.namn) == namn;
    let samma_nr = || kunder.iter().filter(|k| !nr.is_empty() && orgnr_nyckel(&k.orgnr) == nr);
    samma_nr()
        .find(samma_namn)
        .or_else(|| samma_nr().next())
        .or_else(|| kunder.iter().filter(samma_namn).find(|k| nr.is_empty() || orgnr_nyckel(&k.orgnr).is_empty()))
}

/// Läser en CSV-fil och jämför den med kunderna som finns. Sparar inget.
pub async fn granska(db: &Db, foretag_id: i64, innehall: &str, kolumner: Option<Kundkolumner>) -> Result<Kundgranskning> {
    // Avgränsaren är den som ger flest kända rubriker
    let rader = AVGRANSARE
        .iter()
        .map(|a| poster(innehall, *a))
        .max_by_key(|p| {
            let forsta: Vec<String> = match p.first() {
                Some((_, Ok(r))) => r.iter().map(String::from).collect(),
                _ => Vec::new(),
            };
            (gissa_kolumner(&forsta).len(), forsta.len())
        })
        .unwrap_or_default();
    let mut rader = rader.into_iter();
    let rubriker: Vec<String> = match rader.next() {
        Some((_, Ok(r))) => r.iter().map(|s| s.trim().to_string()).collect(),
        _ => return Err(Fel::regel("Filen är tom eller går inte att läsa")),
    };
    let rader: Vec<_> = rader.filter(|(_, p)| !p.as_ref().is_ok_and(|p| p.iter().all(|c| c.trim().is_empty()))).collect();
    if rader.len() > MAX_ANTAL {
        return Err(Fel::regel(format!("Filen har fler än {MAX_ANTAL} kunder. Dela upp den.")));
    }
    let kolumner = kolumner.unwrap_or_else(|| gissa_kolumner(&rubriker));
    if let Some(okand) = kolumner.keys().find(|k| !FALT.iter().any(|(n, ..)| n == k)) {
        return Err(Fel::regel(format!("Okänt fält '{okand}'")));
    }
    let prov = rader
        .iter()
        .filter_map(|(_, p)| p.as_ref().ok())
        .take(5)
        .map(|p| p.iter().map(|c| las_cell(c).to_string()).collect())
        .collect();
    let mut ut = Kundgranskning { rubriker, prov, kolumner, rader: Vec::new() };
    if !ut.kolumner.contains_key("namn") {
        return Ok(ut);
    }

    let kunder: Vec<Kund> =
        sqlx::query_as("SELECT * FROM kund WHERE foretag_id = ? ORDER BY id").bind(foretag_id).fetch_all(db.pool()).await?;
    let mut sedda: HashMap<(String, String), usize> = HashMap::new();
    let mut uppdaterade: HashMap<i64, usize> = HashMap::new();
    for (rad, post) in rader {
        let post = match post {
            Ok(p) => p,
            Err(e) => {
                let fel = Some(format!("Raden går inte att läsa: {e}"));
                ut.rader.push(GranskadKund { rad, uppgifter: UppdateraKund::default(), kund_id: None, andrar: Vec::new(), fel });
                continue;
            }
        };
        let (mut uppgifter, mut fel) = tolka_kund(|falt| {
            let cell = las_cell(post.get(*ut.kolumner.get(falt)?)?);
            (!cell.is_empty()).then(|| cell.to_string())
        });
        let kund = finns(&kunder, &uppgifter);
        // Samma nummer med eller utan bindestreck är ingen ändring
        if let (Some(k), Some(nr)) = (kund, uppgifter.orgnr.as_mut()) {
            if orgnr_nyckel(nr) == orgnr_nyckel(&k.orgnr) {
                *nr = k.orgnr.trim().to_string();
            }
        }
        let nyckel = (namn_nyckel(uppgifter.namn.as_deref().unwrap_or("")), orgnr_nyckel(uppgifter.orgnr.as_deref().unwrap_or("")));
        if fel.is_none() {
            let tidigare = match kund {
                Some(k) => uppdaterade.insert(k.id, rad),
                None => sedda.insert(nyckel, rad),
            };
            fel = tidigare.map(|r| format!("Samma kund som på rad {r}"));
        }
        let andrar = kund.map(|k| skillnader(k, &uppgifter)).unwrap_or_default();
        ut.rader.push(GranskadKund { rad, kund_id: kund.map(|k| k.id), uppgifter, andrar, fel });
    }
    Ok(ut)
}

/// En kund att importera. Med `kund_id` ändras den som finns, annars läggs en ny till.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Importkund {
    #[serde(default)]
    pub kund_id: Option<i64>,
    #[serde(flatten)]
    pub uppgifter: UppdateraKund,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Importsvar {
    pub nya: usize,
    pub andrade: usize,
}

/// Sparar alla kunder som en händelse, eller ingen om någon av dem har fel.
pub async fn importera(db: &Db, ctx: &ForetagCtx, kunder: &[Importkund]) -> Result<Importsvar> {
    if kunder.is_empty() {
        return Err(Fel::regel("Välj minst en kund"));
    }
    if kunder.len() > MAX_ANTAL {
        return Err(Fel::regel(format!("Högst {MAX_ANTAL} kunder kan importeras på en gång")));
    }
    let mut svar = Importsvar { nya: 0, andrade: 0 };
    let mut tx = db.begin_handelse(ctx, "importera_kunder").await?;
    for k in kunder {
        if let Some(id) = k.kund_id {
            andra_kund_i(&mut tx, ctx, id, &k.uppgifter).await?;
            svar.andrade += 1;
            continue;
        }
        let u = &k.uppgifter;
        let text = |v: &Option<String>| v.as_deref().unwrap_or("").trim().to_string();
        let namn = text(&u.namn);
        if namn.is_empty() {
            return Err(Fel::regel("Ange kundens namn"));
        }
        if u.betalningsvillkor.is_some_and(|v| v < 0) {
            return Err(Fel::regel(format!("Betalningsvillkoret för {namn} kan inte vara negativt")));
        }
        sqlx::query(
            "INSERT INTO kund (foretag_id, namn, orgnr, momsregnr, referens, adress, postnr, ort, land, epost, betalningsvillkor, aktiv) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(ctx.id())
        .bind(namn)
        .bind(text(&u.orgnr))
        .bind(text(&u.momsregnr))
        .bind(text(&u.referens))
        .bind(text(&u.adress))
        .bind(text(&u.postnr))
        .bind(text(&u.ort))
        .bind(text(&u.land))
        .bind(text(&u.epost))
        .bind(u.betalningsvillkor)
        .bind(u.aktiv.unwrap_or(true))
        .execute(&mut *tx)
        .await?;
        svar.nya += 1;
    }
    tx.commit().await?;
    Ok(svar)
}
