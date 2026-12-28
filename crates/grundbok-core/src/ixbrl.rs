//! Årsredovisningen enligt K2 som iXBRL-fil i Bolagsverkets format, ur samma [`K2Arsredovisning`] som PDF:en.
//!
//! Källor:
//! - Bolagsverket, "Tillämpningsanvisning för årsredovisningar i iXBRL-format" 1.8 (2023-11-10). Siffror inom
//!   parentes i koden är punkter där.
//! - Bolagsverket, "Kombinationer av taxonomirapporter" 1.4 (2025-05-24): K2 2024-09-12 hör ihop med
//!   fastställelseintyget 2020-12-01.
//! - Taxonomipaketet 2024-09-12, revision 2025-03-12, från taxonomier.se. Revision 2026-08-31 har nya poster för
//!   räkenskapsår som börjar efter 2025-12-31. Den är inte inlagd, så de åren nekas.
//!
//! Kontrollera ändringar med `tools/ixbrl/validera.sh`, som kör Arelle mot taxonomipaketet.

use std::collections::BTreeMap;
use std::fmt::Write;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::ab_bokslut::{self, Stammoprotokoll};
use crate::db::Db;
use crate::foretag::Rakenskapsar;
use crate::ink2_blankett;
use crate::k2_ab::{self, K2Arsredovisning, K2Rad, Not, Slag};
use crate::k2_poster::{self, Del};
use crate::tjanst;
use crate::types::{idag, Fel, Result};

/// Räkenskapsår som börjar från och med den första till och med den sista dagen stöds.
const FORSTA_START: &str = "2024-07-01";
const SISTA_START: &str = "2025-12-31";

const SCHEMAN: [&str; 3] = [
    "http://xbrl.taxonomier.se/se/fr/gaap/k2-all/ab/risbs/2024-09-12/se-k2-ab-risbs-2024-09-12.xsd",
    "http://xbrl.taxonomier.se/se/fr/gaap/coa/rplc/2020-12-01/se-coa-rplc-2020-12-01.xsd",
    "http://xbrl.taxonomier.se/se/fr/misc/race/2017-09-30/se-misc-race-2017-09-30.xsd",
];

const NAMNRYMDER: &[(&str, &str)] = &[
    ("ix", "http://www.xbrl.org/2013/inlineXBRL"),
    ("ixt", "http://www.xbrl.org/inlineXBRL/transformation/2015-02-26"),
    ("xbrli", "http://www.xbrl.org/2003/instance"),
    ("link", "http://www.xbrl.org/2003/linkbase"),
    ("xlink", "http://www.w3.org/1999/xlink"),
    ("iso4217", "http://www.xbrl.org/2003/iso4217"),
    ("se-gen-base", "http://www.taxonomier.se/se/fr/gen-base/2021-10-31"),
    ("se-cd-base", "http://www.taxonomier.se/se/fr/cd-base/2021-10-31"),
    ("se-mem-base", "http://www.taxonomier.se/se/fr/mem-base/2021-10-31"),
    ("se-gaap-ext", "http://www.taxonomier.se/se/fr/gaap/gaap-ext/2024-09-12"),
    ("se-bol-base", "http://www.bolagsverket.se/se/fr/comp-base/2020-12-01"),
    ("se-misc-base", "http://www.taxonomier.se/se/fr/misc-base/2017-09-30"),
    ("se-k2-type", "http://www.taxonomier.se/se/fr/k2/datatype"),
];

/// Roller som får intyga att stämman har fastställt årsredovisningen, enligt taxonomin.
pub const ROLLER: &[&str] = &["Styrelseledamot", "Styrelsesuppleant", "Verkställande direktör", "Likvidator", "Likvidatorssuppleant"];

/// Begreppet för varje post i resultat- och balansräkningen.
const POSTER: &[(&str, &str)] = &[
    ("nettoomsattning", "Nettoomsattning"),
    ("lagerforandring", "ForandringLagerProdukterIArbeteFardigaVarorPagaendeArbetenAnnansRakning"),
    ("aktiverat_arbete", "AktiveratArbeteEgenRakning"),
    ("ovriga_rorelseintakter", "OvrigaRorelseintakter"),
    ("ravaror", "RavarorFornodenheterKostnader"),
    ("handelsvaror", "HandelsvarorKostnader"),
    ("ovriga_externa", "OvrigaExternaKostnader"),
    ("personalkostnader", "Personalkostnader"),
    ("avskrivningar", "AvskrivningarNedskrivningarMateriellaImmateriellaAnlaggningstillgangar"),
    ("nedskrivning_omsattning", "NedskrivningarOmsattningstillgangarUtoverNormalaNedskrivningar"),
    ("ovriga_rorelsekostnader", "OvrigaRorelsekostnader"),
    ("resultat_koncern", "ResultatAndelarKoncernforetag"),
    ("resultat_intresse", "ResultatAndelarIntresseforetagGemensamtStyrda"),
    ("resultat_agarintresse", "ResultatOvrigaforetagAgarintresse"),
    ("resultat_finansiella_anlaggning", "ResultatOvrigaFinansiellaAnlaggningstillgangar"),
    ("ranteintakter", "OvrigaRanteintakterLiknandeResultatposter"),
    ("nedskrivning_finansiella", "NedskrivningarFinansiellaAnlaggningstillgangarKortfristigaPlaceringar"),
    ("rantekostnader", "RantekostnaderLiknandeResultatposter"),
    ("erhallna_koncernbidrag", "ErhallnaKoncernbidrag"),
    ("lamnade_koncernbidrag", "LamnadeKoncernbidrag"),
    ("andring_periodiseringsfonder", "ForandringPeriodiseringsfond"),
    ("andring_overavskrivningar", "ForandringOveravskrivningar"),
    ("ovriga_dispositioner", "OvrigaBokslutsdispositioner"),
    ("skatt", "SkattAretsResultat"),
    ("ovriga_skatter", "OvrigaSkatter"),
    ("tecknat_ej_inbetalt", "TecknatEjInbetaltKapital"),
    ("koncessioner", "KoncessionerPatentLicenserVarumarkenLiknandeRattigheter"),
    ("hyresratter", "HyresratterLiknandeRattigheter"),
    ("goodwill", "Goodwill"),
    ("forskott_immateriella", "ForskottImmateriellaAnlaggningstillgangar"),
    ("byggnader", "ByggnaderMark"),
    ("maskiner", "MaskinerAndraTekniskaAnlaggningar"),
    ("inventarier", "InventarierVerktygInstallationer"),
    ("annans_fastighet", "ForbattringsutgifterAnnansFastighet"),
    ("ovriga_materiella", "OvrigaMateriellaAnlaggningstillgangar"),
    ("pagaende_nyanlaggningar", "PagaendeNyanlaggningarForskottMateriellaAnlaggningstillgangar"),
    ("andelar_koncern", "AndelarKoncernforetag"),
    ("fordringar_koncern_lang", "FordringarKoncernforetagLangfristiga"),
    ("andelar_intresse", "AndelarIntresseforetagGemensamtStyrdaForetag"),
    ("fordringar_intresse_lang", "FordringarIntresseforetagGemensamtStyrdaForetagLangfristiga"),
    ("agarintressen", "AgarintressenOvrigaForetag"),
    ("fordringar_agarintresse_lang", "FordringarOvrigaForetagAgarintresseLangfristiga"),
    ("langfristiga_vardepapper", "AndraLangfristigaVardepappersinnehav"),
    ("lan_delagare", "LanDelagareNarstaende"),
    ("langfristiga_fordringar", "AndraLangfristigaFordringar"),
    ("lager_ravaror", "LagerRavarorFornodenheter"),
    ("lager_tillverkning", "LagerVarorUnderTillverkning"),
    ("lager_fardiga", "LagerFardigaVarorHandelsvaror"),
    ("lager_ovrigt", "OvrigaLagertillgangar"),
    ("pagaende_arbete_tillgang", "PagaendeArbetenAnnansRakningOmsattningstillgangar"),
    ("forskott_leverantorer", "ForskottTillLeverantorer"),
    ("kundfordringar", "Kundfordringar"),
    ("fordringar_koncern", "FordringarKoncernforetagKortfristiga"),
    ("fordringar_intresse", "FordringarIntresseforetagGemensamtStyrdaForetagKortfristiga"),
    ("fordringar_agarintresse", "FordringarOvrigaforetagAgarintresseKortfristiga"),
    ("ovriga_fordringar", "OvrigaFordringarKortfristiga"),
    ("upparbetad_ej_fakturerad", "UpparbetadEjFaktureradIntakt"),
    ("forutbetalda", "ForutbetaldaKostnaderUpplupnaIntakter"),
    ("placeringar_koncern", "AndelarKoncernforetagKortfristiga"),
    ("placeringar", "OvrigaKortfristigaPlaceringar"),
    ("kassa_bank", "KassaBankExklRedovisningsmedel"),
    ("redovisningsmedel", "Redovisningsmedel"),
    ("aktiekapital", "Aktiekapital"),
    ("ej_registrerat", "EjRegistreratAktiekapital"),
    ("bunden_overkursfond", "OverkursfondBunden"),
    ("uppskrivningsfond", "Uppskrivningsfond"),
    ("reservfond", "Reservfond"),
    ("fri_overkursfond", "Overkursfond"),
    ("balanserat_resultat", "BalanseratResultat"),
    ("arets_resultat", "AretsResultatEgetKapital"),
    ("periodiseringsfonder", "Periodiseringsfonder"),
    ("overavskrivningar", "AckumuleradeOveravskrivningar"),
    ("ovriga_obeskattade", "OvrigaObeskattadeReserver"),
    ("pension_tryggande", "AvsattningarPensionerLiknandeForpliktelserEnligtLag"),
    ("pension_ovriga", "OvrigaAvsattningarPensionerLiknandeForpliktelser"),
    ("avsattningar", "OvrigaAvsattningar"),
    ("obligationslan", "Obligationslan"),
    ("kontokredit_lang", "CheckrakningskreditLangfristig"),
    ("kreditinstitut_lang", "OvrigaLangfristigaSkulderKreditinstitut"),
    ("skulder_koncern_lang", "SkulderKoncernforetagLangfristiga"),
    ("skulder_intresse_lang", "SkulderIntresseforetagGemensamtStyrdaForetagLangfristiga"),
    ("skulder_agarintresse_lang", "SkulderOvrigaForetagAgarintresseLangfristiga"),
    ("skulder_ovriga_lang", "OvrigaLangfristigaSkulder"),
    ("kontokredit", "CheckrakningskreditKortfristig"),
    ("kreditinstitut", "OvrigaKortfristigaSkulderKreditinstitut"),
    ("forskott_kunder", "ForskottFranKunder"),
    ("pagaende_arbete_skuld", "PagaendeArbetenAnnansRakningKortfristigaSkulder"),
    ("fakturerad_ej_upparbetad", "FaktureradEjUpparbetadIntakt"),
    ("leverantorsskulder", "Leverantorsskulder"),
    ("vaxelskulder", "Vaxelskulder"),
    ("skulder_koncern", "SkulderKoncernforetagKortfristiga"),
    ("skulder_intresse", "SkulderIntresseforetagGemensamtStyrdaForetagKortfristiga"),
    ("skulder_agarintresse", "SkulderOvrigaForetagAgarintresseKortfristiga"),
    ("skatteskulder", "Skatteskulder"),
    ("ovriga_skulder", "OvrigaKortfristigaSkulder"),
    ("upplupna", "UpplupnaKostnaderForutbetaldaIntakter"),
];

/// Begreppet för varje summeringsrad.
const SUMMOR: &[(&str, &str)] = &[
    ("Summa rörelseintäkter, lagerförändringar m.m.", "RorelseintakterLagerforandringarMm"),
    ("Summa rörelsekostnader", "Rorelsekostnader"),
    ("Rörelseresultat", "Rorelseresultat"),
    ("Summa finansiella poster", "FinansiellaPoster"),
    ("Resultat efter finansiella poster", "ResultatEfterFinansiellaPoster"),
    ("Summa bokslutsdispositioner", "Bokslutsdispositioner"),
    ("Resultat före skatt", "ResultatForeSkatt"),
    ("Årets resultat", "AretsResultat"),
    ("Summa immateriella anläggningstillgångar", "ImmateriellaAnlaggningstillgangar"),
    ("Summa materiella anläggningstillgångar", "MateriellaAnlaggningstillgangar"),
    ("Summa finansiella anläggningstillgångar", "FinansiellaAnlaggningstillgangar"),
    ("Summa anläggningstillgångar", "Anlaggningstillgangar"),
    ("Summa varulager m.m.", "VarulagerMm"),
    ("Summa kortfristiga fordringar", "KortfristigaFordringar"),
    ("Summa kortfristiga placeringar", "KortfristigaPlaceringar"),
    ("Summa kassa och bank", "KassaBank"),
    ("Summa omsättningstillgångar", "Omsattningstillgangar"),
    ("SUMMA TILLGÅNGAR", "Tillgangar"),
    ("Summa bundet eget kapital", "BundetEgetKapital"),
    ("Summa fritt eget kapital", "FrittEgetKapital"),
    ("Summa eget kapital", "EgetKapital"),
    ("Summa obeskattade reserver", "ObeskattadeReserver"),
    ("Summa avsättningar", "Avsattningar"),
    ("Summa långfristiga skulder", "LangfristigaSkulder"),
    ("Summa kortfristiga skulder", "KortfristigaSkulder"),
    ("SUMMA EGET KAPITAL OCH SKULDER", "EgetKapitalSkulder"),
];

/// Debetbegrepp i resultaträkningen. En kostnad visas med minus men är plus i taxonomin.
const KOSTNADER: &[&str] = &[
    "RavarorFornodenheterKostnader",
    "HandelsvarorKostnader",
    "OvrigaExternaKostnader",
    "Personalkostnader",
    "AvskrivningarNedskrivningarMateriellaImmateriellaAnlaggningstillgangar",
    "NedskrivningarOmsattningstillgangarUtoverNormalaNedskrivningar",
    "OvrigaRorelsekostnader",
    "Rorelsekostnader",
    "NedskrivningarFinansiellaAnlaggningstillgangarKortfristigaPlaceringar",
    "RantekostnaderLiknandeResultatposter",
    "LamnadeKoncernbidrag",
    "SkattAretsResultat",
    "OvrigaSkatter",
];

/// Kolumn i tabellen över eget kapital: rubrik, begrepp för saldot och ordet i begreppen för ändringar.
const EK_KOLUMNER: &[(&str, &str, &str)] = &[
    ("Aktiekapital", "Aktiekapital", "Aktiekapital"),
    ("Ej registrerat aktiekapital", "EjRegistreratAktiekapital", "EjRegistreratAktiekapital"),
    ("Bunden överkursfond", "OverkursfondBunden", "BundenOverkursfond"),
    ("Uppskrivningsfond", "Uppskrivningsfond", "Uppskrivningsfond"),
    ("Reservfond", "Reservfond", "Reservfond"),
    ("Fri överkursfond", "Overkursfond", "Overkursfond"),
    ("Balanserat resultat", "BalanseratResultat", "BalanseratResultat"),
    ("Årets resultat", "AretsResultatEgetKapital", "AretsResultat"),
    ("Totalt", "EgetKapital", "Totalt"),
];

/// Ändringar i eget kapital som taxonomin har begrepp för: rad, begreppets slut och kolumnerna det finns för.
/// Begrepp som själva säger att något minskar är plus i filen men visas med minus, som i Bolagsverkets exempel.
const EK_ANDRINGAR: &[(&str, &str, &[&str])] = &[
    ("Utdelning enligt stämman", "Utdelning", &["Overkursfond", "BalanseratResultat", "AretsResultat", "Totalt"]),
    ("Balanseras i ny räkning", "BalanserasNyRakning", &["Overkursfond", "BalanseratResultat", "AretsResultat", "Totalt"]),
    ("Nyemission", "Nyemission", &["Aktiekapital", "EjRegistreratAktiekapital", "BundenOverkursfond", "Overkursfond", "Totalt"]),
    (
        "Fondemission",
        "Fondemission",
        &["Aktiekapital", "EjRegistreratAktiekapital", "BundenOverkursfond", "Reservfond", "Overkursfond", "BalanseratResultat", "AretsResultat", "Totalt"],
    ),
    ("Minskning av aktiekapitalet", "MinskningAktiekapital", &["BalanseratResultat", "Totalt"]),
    ("Erhållna aktieägartillskott", "ErhallnaAktieagartillskott", &["BalanseratResultat", "Totalt"]),
    ("Återbetalda aktieägartillskott", "AterbetalningAktieagartillskott", &["Overkursfond", "BalanseratResultat", "AretsResultat", "Totalt"]),
    ("Årets resultat", "AretsResultat", &["AretsResultat", "Totalt"]),
];

const EK_MINSKAR: &[&str] = &["Utdelning", "AterbetalningAktieagartillskott"];

/// Noter med bara text: rubrik, begrepp och om det gäller balansdagen.
const TEXTNOTER: &[(&str, &str, bool)] = &[
    ("Redovisningsprinciper", "RedovisningsVarderingsprinciper", false),
    ("Exceptionella intäkter och kostnader", "NotExceptionellaIntakterKostnader", false),
    ("Ställda säkerheter", "NotStalldaSakerheter", true),
    ("Eventualförpliktelser", "NotEventualforpliktelser", true),
    ("Lån och säkerheter till styrelse och ledning", "NotLanSakerheterAtagandenFormanLedandeBefattningshavare", false),
    ("Väsentliga händelser efter räkenskapsårets slut", "NotVasentligaHandelserRakenskapsaretsSlut", false),
    ("Övriga upplysningar", "NotAndraOvrigaUpplysningar", false),
];

const STIL: &str = "body{font:10.5pt/1.4 Arial,Helvetica,sans-serif;color:#000;background:#fff;max-width:19cm;margin:1cm auto;padding:0 .5cm}\
h1{font-size:20pt;margin:0 0 .3em}h2{font-size:15pt;margin:1.4em 0 .4em}h3{font-size:12pt;margin:1.2em 0 .3em}h4{font-size:10.5pt;margin:1em 0 .2em}\
p{margin:0 0 .6em}table{border-collapse:collapse;width:100%;margin:0 0 1em}th,td{text-align:left;vertical-align:bottom;padding:.15em .4em .15em 0}th.tal{padding-left:.8em}\
.tal{text-align:right;white-space:nowrap}.summa td{font-weight:bold;border-top:1px solid #000}.under{page-break-inside:avoid;break-inside:avoid;margin:1.5em 0}\
.sida{page-break-before:always;break-before:page}h2,h3,h4{page-break-after:avoid;break-after:avoid}tr{page-break-inside:avoid;break-inside:avoid}\
@page{size:A4;margin:2cm 1.5cm;@bottom-right{content:\"Sida \" counter(page) \" av \" counter(pages);font:9pt Arial,sans-serif}}\
@media print{body{margin:0;padding:0;max-width:none}}";

/// Det som bara den som lämnar in vet.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Intyg {
    /// Den som intygar fastställelsen och skriver under hos Bolagsverket
    pub tilltalsnamn: String,
    pub efternamn: String,
    pub roll: String,
    /// Bekräftelse på att bolaget inte har någon revisor
    pub utan_revisor: bool,
    /// Datum per underskrift, för dem som saknar det i årsredovisningen
    pub underskriftsdatum: Vec<String>,
}

/// Skapar filen. Nekas med alla skäl på en gång om något saknas.
pub async fn fil(db: &Db, ar: &Rakenskapsar, intyg: &Intyg) -> Result<Vec<u8>> {
    if ar.start.as_str() < FORSTA_START || ar.start.as_str() > SISTA_START {
        return Err(Fel::regel(format!(
            "Filen till Bolagsverket stöds för räkenskapsår som börjar {FORSTA_START} till {SISTA_START}. Året börjar {}, och Bolagsverkets begrepp för det är inte inlagda.",
            ar.start
        )));
    }
    let mut k2 = k2_ab::berakna(db, ar).await?;
    for (u, datum) in k2.uppgifter.underskrifter.iter_mut().zip(&intyg.underskriftsdatum) {
        if u.datum.is_empty() {
            u.datum.clone_from(datum);
        }
    }
    let stamma = ab_bokslut::stammoprotokoll(db, ar).await?;
    let revision = ink2_blankett::berakna(db, ar).await?.fragor.iter().any(|f| f.id == "revision" && f.svar.as_deref() == Some("ja"));
    let mut hinder = k2.fel.clone();
    hinder.extend(kontrollera(&k2, &stamma, intyg, revision));
    if !hinder.is_empty() {
        return Err(Fel::regel(hinder.join(" ")));
    }
    let ut = Dokument::ny(&k2, perioder(db, ar).await?).skriv(&stamma, intyg, idag())?;
    Ok(ut.into_bytes())
}

fn ar_datum(s: &str) -> bool {
    s.len() == 10 && NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

/// För- och efternamn. Det sista ordet är efternamnet.
fn dela_namn(namn: &str) -> Option<(&str, &str)> {
    namn.trim().rsplit_once(char::is_whitespace).map(|(f, e)| (f.trim(), e))
}

fn kontrollera(k2: &K2Arsredovisning, stamma: &Stammoprotokoll, intyg: &Intyg, revision: bool) -> Vec<String> {
    let mut fel = Vec::new();
    let mut krav = |ok: bool, text: String| {
        if !ok {
            fel.push(text);
        }
    };
    krav(k2.avslutat, "Avsluta räkenskapsåret först.".into());
    krav(!revision, "Bolaget har revisor enligt inkomstdeklarationen. Grundbok kan inte märka upp en revisionsberättelse, så den här filen går inte att använda.".into());
    krav(revision || intyg.utan_revisor, "Bekräfta att bolaget inte har revisor. Med revisor ska revisionsberättelsen följa med, och det stöds inte.".into());
    let nr = k2.orgnr.as_bytes();
    krav(
        nr.len() == 11 && nr[6] == b'-' && nr.iter().enumerate().all(|(i, b)| i == 6 || b.is_ascii_digit()),
        "Organisationsnumret under Företaget ska skrivas NNNNNN-NNNN.".into(),
    );
    match &stamma.datum {
        None => krav(false, "Registrera årsstämmans beslut först.".into()),
        Some(d) => krav(
            d.as_str() > k2.slut.as_str() && *d <= idag().to_string(),
            "Årsstämman ska vara efter räkenskapsårets slut och får inte ligga i framtiden.".into(),
        ),
    }
    let u = &k2.uppgifter;
    krav(!u.underskrifter.is_empty(), "Fyll i vilka som har skrivit under årsredovisningen.".into());
    for p in &u.underskrifter {
        krav(dela_namn(&p.namn).is_some(), format!("Skriv både för- och efternamn för {}.", p.namn));
        krav(!p.roll.trim().is_empty(), format!("Ange rollen för {}.", p.namn));
        krav(ar_datum(&p.datum), format!("Ange vilken dag {} skrev under årsredovisningen.", p.namn));
    }
    krav(
        !intyg.tilltalsnamn.trim().is_empty() && !intyg.efternamn.trim().is_empty(),
        "Ange för- och efternamn på den som intygar att stämman har fastställt årsredovisningen.".into(),
    );
    krav(ROLLER.contains(&intyg.roll.as_str()), format!("Rollen för den som intygar ska vara någon av {}.", ROLLER.join(", ")));
    fel
}

/// Årets och de tre föregående årens första och sista dag. År som inte finns i Grundbok räknas som tolv månader.
async fn perioder(db: &Db, ar: &Rakenskapsar) -> Result<Vec<(NaiveDate, NaiveDate)>> {
    let mut ut = vec![(ar.start_date()?, ar.slut_date()?)];
    let mut fore = tjanst::foregaende_ar(db, ar).await?;
    while ut.len() < 4 {
        let nasta = match &fore {
            Some(a) => (a.start_date()?, a.slut_date()?),
            None => {
                let start = ut[ut.len() - 1].0;
                (start - chrono::Months::new(12), start - chrono::Duration::days(1))
            }
        };
        ut.push(nasta);
        fore = match fore {
            Some(a) => tjanst::foregaende_ar(db, &a).await?,
            None => None,
        };
    }
    Ok(ut)
}

/// Text för XML. Styrtecken får inte finnas i XML alls.
fn esc(s: &str) -> String {
    let mut ut = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => ut.push_str("&amp;"),
            '<' => ut.push_str("&lt;"),
            '>' => ut.push_str("&gt;"),
            '"' => ut.push_str("&quot;"),
            '\t' | '\n' | '\r' => ut.push(' '),
            c if c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}') => {}
            c => ut.push(c),
        }
    }
    ut
}

/// Beloppet utan tecken, med hårt mellanslag mellan tusental.
fn siffror(kr: i64) -> String {
    let s = kr.unsigned_abs().to_string();
    let mut ut = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            ut.push('\u{a0}');
        }
        ut.push(c);
    }
    ut
}

fn sla_upp(tabell: &[(&str, &'static str)], nyckel: &str) -> Option<&'static str> {
    tabell.iter().find(|(k, _)| *k == nyckel).map(|(_, v)| *v)
}

/// Tillgångsposten med det namnet. Den kan saknas i balansräkningen om allt är sålt.
fn tillgangspost(namn: &str) -> Option<&'static str> {
    k2_poster::tillgangar(false).iter().find_map(|d| match d {
        Del::Post(id, n, _) if n.to_lowercase() == namn.to_lowercase() => Some(*id),
        _ => None,
    })
}

/// Begreppet för en rad i en anläggningsnot, och -1 om det är plus i filen när det visas med minus.
/// `None` ger en rad utan märkning.
fn notbegrepp(post: &str, rad: &str) -> Option<(String, i64)> {
    let bas = sla_upp(POSTER, post)?;
    let fordran = matches!(post, "fordringar_koncern_lang" | "fordringar_intresse_lang" | "fordringar_agarintresse_lang" | "lan_delagare" | "langfristiga_fordringar");
    let andelar = matches!(post, "andelar_koncern" | "andelar_intresse" | "agarintressen" | "langfristiga_vardepapper");
    let pagaende = matches!(post, "forskott_immateriella" | "pagaende_nyanlaggningar");
    if rad == "Redovisat värde" {
        return Some((bas.to_string(), 1));
    }
    // Två fordringsposter har "Langfristiga" bara i det redovisade värdet
    let bas = match post {
        "fordringar_intresse_lang" | "fordringar_agarintresse_lang" => bas.trim_end_matches("Langfristiga"),
        _ => bas,
    };
    let (slut, tecken) = match rad {
        "Ingående anskaffningsvärden" | "Utgående anskaffningsvärden" if post == "forskott_immateriella" => ("BetaldaForskott", 1),
        "Ingående anskaffningsvärden" | "Utgående anskaffningsvärden" => ("Anskaffningsvarden", 1),
        "Ingående avskrivningar" | "Utgående avskrivningar" if !fordran && !andelar && !pagaende => ("Avskrivningar", -1),
        "Ingående nedskrivningar" | "Utgående nedskrivningar" => ("Nedskrivningar", -1),
        _ if fordran || pagaende => return None,
        "Inköp" if post == "goodwill" => return None,
        "Inköp" if matches!(post, "andelar_intresse" | "agarintressen") => ("AnskaffningsvardenInkop", 1),
        "Inköp" => ("ForandringAnskaffningsvardenInkop", 1),
        "Försäljningar och utrangeringar" if matches!(post, "andelar_intresse" | "agarintressen") => ("AnskaffningsvardenForsaljningar", -1),
        "Försäljningar och utrangeringar" if andelar => ("ForandringAnskaffningsvardenForsaljningar", -1),
        "Försäljningar och utrangeringar" => ("ForandringAnskaffningsvardenForsaljningarUtrangeringar", -1),
        "Återförda avskrivningar" if !andelar => ("ForandringAvskrivningarAterfordaAvskrivningarForsaljningarRespUtrangeringar", 1),
        "Årets avskrivningar" if !andelar => ("ForandringAvskrivningarAretsAvskrivningar", -1),
        "Återförda nedskrivningar" => ("ForandringNedskrivningarAterfordaNedskrivningar", 1),
        "Årets nedskrivningar" => ("ForandringNedskrivningarAretsNedskrivningar", -1),
        _ => return None,
    };
    Some((format!("{bas}{slut}"), tecken))
}

/// Tupeln för nyttjandeperioden och om posten är immateriell.
fn avskrivningstupel(post: &str) -> Option<(&'static str, bool)> {
    Some(match post {
        "koncessioner" => ("AvskrivningsprincipImmateriellaAnlaggningstillgangarKoncessionerPatentLicenserVarumarkenLiknandeRattigheterTuple", true),
        "hyresratter" => ("AvskrivningsprincipImmateriellaAnlaggningstillgangarHyresratterLiknandeRattigheterTuple", true),
        "goodwill" => ("AvskrivningsprincipImmateriellaAnlaggningstillgangarGoodwillTuple", true),
        "byggnader" => ("AvskrivningsprincipMateriellaAnlaggningstillgangarByggnaderTuple", false),
        "maskiner" => ("AvskrivningsprincipMateriellaAnlaggningstillgangarMaskinerAndraTekniskaAnlaggningarTuple", false),
        "inventarier" => ("AvskrivningsprincipMateriellaAnlaggningstillgangarInventarierVerktygInstallationerTuple", false),
        "annans_fastighet" => ("AvskrivningsprincipMateriellaAnlaggningstillgangarForbattringsutgifterAnnansFastighetTuple", false),
        "ovriga_materiella" => ("AvskrivningsprincipMateriellaAnlaggningstillgangarOvrigaMateriellaAnlaggningstillgangarTuple", false),
        _ => return None,
    })
}

struct Dokument<'a> {
    k2: &'a K2Arsredovisning,
    perioder: Vec<(NaiveDate, NaiveDate)>,
    /// Samma begrepp och period ska ha samma värde överallt (2.7.1)
    fakta: BTreeMap<(String, String), String>,
    krock: Option<String>,
    dolt: String,
    otaggat: bool,
}

impl<'a> Dokument<'a> {
    fn ny(k2: &'a K2Arsredovisning, perioder: Vec<(NaiveDate, NaiveDate)>) -> Self {
        Dokument { k2, perioder, fakta: BTreeMap::new(), krock: None, dolt: String::new(), otaggat: false }
    }

    fn notera(&mut self, namn: &str, ctx: &str, varde: &str) {
        if let Some(fore) = self.fakta.insert((namn.into(), ctx.into()), varde.into()) {
            if fore != varde {
                self.krock.get_or_insert_with(|| format!("{namn} är både {fore} och {varde} för {ctx}"));
            }
        }
    }

    /// Ett belopp i hela kronor. Minus visas utanför märkningen. `sign` anges när värdet är negativt för begreppet (2.10.6).
    fn tal(&mut self, begrepp: &str, ctx: &str, visat: i64, tecken: i64) -> String {
        let varde = visat * tecken;
        self.notera(begrepp, ctx, &varde.to_string());
        format!(
            "{}<ix:nonFraction name=\"se-gen-base:{begrepp}\" contextRef=\"{ctx}\" unitRef=\"SEK\" decimals=\"0\" scale=\"0\" format=\"ixt:numcommadecimal\"{}>{}</ix:nonFraction>",
            if visat < 0 { "-" } else { "" },
            if varde < 0 { " sign=\"-\"" } else { "" },
            siffror(visat)
        )
    }

    fn otaggat(&mut self, visat: i64) -> String {
        self.otaggat = true;
        format!("{}{}", if visat < 0 { "-" } else { "" }, siffror(visat))
    }

    fn text(&mut self, begrepp: &str, ctx: &str, text: &str) -> String {
        self.notera(begrepp, ctx, text);
        format!("<ix:nonNumeric name=\"{begrepp}\" contextRef=\"{ctx}\">{}</ix:nonNumeric>", esc(text.trim()))
    }

    /// Fält i en tupel. De får ha olika värden i olika tupler.
    fn i_tupel(tupel: &str, ordning: usize, begrepp: &str, ctx: &str, text: &str) -> String {
        format!(
            "<ix:nonNumeric name=\"{begrepp}\" contextRef=\"{ctx}\" tupleRef=\"{tupel}\" order=\"{ordning}\">{}</ix:nonNumeric>",
            esc(text.trim())
        )
    }

    /// Flera stycken under ett begrepp
    fn stycken(&mut self, begrepp: &str, ctx: &str, text: &str) -> String {
        let p: String = text.lines().map(str::trim).filter(|r| !r.is_empty()).map(|r| format!("<p>{}</p>", esc(r))).collect();
        format!("<div><ix:nonNumeric name=\"se-gen-base:{begrepp}\" contextRef=\"{ctx}\">{p}</ix:nonNumeric></div>\n")
    }

    fn rakning(&mut self, rubrik: &str, rader: &[K2Rad], ctx: &str, kolumner: [String; 2]) -> String {
        let fore = rader.iter().any(|r| r.foregaende_kr.is_some());
        let mut ut = format!(
            "<h2 class=\"sida\">{rubrik}</h2>\n<table>\n<thead><tr><th></th><th>Not</th><th class=\"tal\">{}</th>{}</tr></thead>\n<tbody>\n",
            kolumner[0],
            if fore { format!("<th class=\"tal\">{}</th>", kolumner[1]) } else { String::new() }
        );
        for r in rader {
            let namn = esc(&r.namn);
            let begrepp = match r.slag {
                Slag::Rubrik | Slag::Underrubrik => {
                    let h = if r.slag == Slag::Rubrik { "h3" } else { "h4" };
                    let _ = writeln!(ut, "<tr><td colspan=\"{}\"><{h}>{namn}</{h}></td></tr>", if fore { 4 } else { 3 });
                    continue;
                }
                Slag::Post => sla_upp(POSTER, &r.id),
                Slag::Summa => sla_upp(SUMMOR, &r.namn),
            };
            let cell = |d: &mut Self, kr: Option<i64>, nr: usize| match (kr, begrepp) {
                (None, _) => String::new(),
                (Some(kr), Some(b)) => d.tal(b, &format!("{ctx}{nr}"), kr, if KOSTNADER.contains(&b) { -1 } else { 1 }),
                (Some(kr), None) => d.otaggat(kr),
            };
            let (nu, da) = (cell(self, r.kronor, 0), cell(self, r.foregaende_kr, 1));
            let _ = writeln!(
                ut,
                "<tr{}><td>{namn}</td><td>{}</td><td class=\"tal\">{nu}</td>{}</tr>",
                if r.slag == Slag::Summa { " class=\"summa\"" } else { "" },
                r.not.map(|n| format!("<a href=\"#not{n}\">{n}</a>")).unwrap_or_default(),
                if fore { format!("<td class=\"tal\">{da}</td>") } else { String::new() }
            );
        }
        ut.push_str("</tbody>\n</table>\n");
        ut
    }

    fn flerarsoversikt(&mut self) -> String {
        let k2 = self.k2;
        let mut ut = String::from("<h3>Flerårsöversikt</h3>\n<table>\n<thead><tr><th></th>");
        for a in &k2.flerarsoversikt {
            let _ = write!(ut, "<th class=\"tal\">{}</th>", esc(&a.ar));
        }
        ut.push_str("</tr></thead>\n<tbody>\n<tr><td>Nettoomsättning</td>");
        for (i, a) in k2.flerarsoversikt.iter().enumerate() {
            let _ = write!(ut, "<td class=\"tal\">{}</td>", self.tal("Nettoomsattning", &format!("period{i}"), a.nettoomsattning_kr, 1));
        }
        ut.push_str("</tr>\n<tr><td>Resultat efter finansiella poster</td>");
        for (i, a) in k2.flerarsoversikt.iter().enumerate() {
            let _ = write!(ut, "<td class=\"tal\">{}</td>", self.tal("ResultatEfterFinansiellaPoster", &format!("period{i}"), a.resultat_efter_fin_kr, 1));
        }
        ut.push_str("</tr>\n<tr><td>Soliditet (%)</td>");
        for (i, a) in k2.flerarsoversikt.iter().enumerate() {
            let minus = a.soliditet_procent < 0.0;
            let tal = format!("{:.1}", a.soliditet_procent.abs()).replace('.', ",");
            let ctx = format!("balans{i}");
            self.notera("Soliditet", &ctx, &tal);
            let _ = write!(
                ut,
                "<td class=\"tal\">{}<ix:nonFraction name=\"se-gen-base:Soliditet\" contextRef=\"{ctx}\" unitRef=\"procent\" decimals=\"3\" scale=\"-2\" format=\"ixt:numcommadecimal\"{}>{tal}</ix:nonFraction></td>",
                if minus { "-" } else { "" },
                if minus { " sign=\"-\"" } else { "" }
            );
        }
        ut.push_str("</tr>\n</tbody>\n</table>\n");
        if !k2.uppgifter.omsattning_kommentar.trim().is_empty() {
            ut += &self.stycken("KommentarFlerarsoversikt", "period0", &k2.uppgifter.omsattning_kommentar);
        }
        ut
    }

    fn eget_kapital(&mut self) -> String {
        let ek = &self.k2.eget_kapital;
        let kolumner: Vec<_> = ek.kolumner.iter().map(|k| EK_KOLUMNER.iter().find(|(namn, ..)| namn == k)).collect();
        let mut ut = String::from("<h3>Förändringar i eget kapital</h3>\n<table>\n<thead><tr><th></th>");
        for k in &ek.kolumner {
            let _ = write!(ut, "<th class=\"tal\">{}</th>", esc(k));
        }
        ut.push_str("</tr></thead>\n<tbody>\n");
        let sist = ek.rader.len().saturating_sub(1);
        for (nr, (namn, belopp)) in ek.rader.iter().enumerate() {
            let _ = write!(ut, "<tr{}><td>{}</td>", if nr == 0 || nr == sist { " class=\"summa\"" } else { "" }, esc(namn));
            for (kolumn, &kr) in kolumner.iter().zip(belopp) {
                let begrepp = kolumn.and_then(|(_, saldo, andring)| match nr {
                    0 => Some((saldo.to_string(), "balans1", 1)),
                    _ if nr == sist => Some((saldo.to_string(), "balans0", 1)),
                    _ if namn == "Minskning av aktiekapitalet" && *andring == "Aktiekapital" => {
                        Some(("ForandringEgetKapitalAktiekapitalOverforingFrittEgetKapitalAterbetalningAktieagare".into(), "period0", -1))
                    }
                    _ => EK_ANDRINGAR
                        .iter()
                        .find(|(rad, _, finns)| rad == namn && finns.contains(andring))
                        .map(|(_, slut, _)| {
                            let minskar = EK_MINSKAR.contains(slut) || *slut == "MinskningAktiekapital" && *andring == "Totalt";
                            (format!("ForandringEgetKapital{andring}{slut}"), "period0", if minskar { -1 } else { 1 })
                        }),
                });
                let cell = match begrepp {
                    // En tom cell är ingen uppgift
                    _ if kr == 0 && nr != sist => "0".to_string(),
                    Some((b, ctx, tecken)) => self.tal(&b, ctx, kr, tecken),
                    None => self.otaggat(kr),
                };
                let _ = write!(ut, "<td class=\"tal\">{cell}</td>");
            }
            ut.push_str("</tr>\n");
        }
        ut.push_str("</tbody>\n</table>\n");
        ut
    }

    fn disposition(&mut self) -> String {
        let d = self.k2.disposition.clone();
        let mut ut = String::from("<h3>Resultatdisposition</h3>\n<p>Till årsstämmans förfogande står:</p>\n<table><tbody>\n");
        let rad = |namn: &str, tal: String, summa: bool| {
            format!("<tr{}><td>{}</td><td class=\"tal\">{tal}</td></tr>\n", if summa { " class=\"summa\"" } else { "" }, esc(namn))
        };
        for (namn, kr) in &d.medel {
            let begrepp = EK_KOLUMNER.iter().find(|(k, ..)| k == namn).map(|(_, b, _)| *b);
            let tal = match begrepp {
                Some(b) => self.tal(b, "balans0", *kr, 1),
                None => self.otaggat(*kr),
            };
            ut += &rad(namn, tal, false);
        }
        ut += &rad("Summa", self.tal("FrittEgetKapital", "balans0", d.till_forfogande_kr, 1), true);
        ut += "</tbody></table>\n<p>Styrelsen föreslår att medlen disponeras så här:</p>\n<table><tbody>\n";
        ut += &rad("Utdelning till aktieägarna", self.tal("ForslagDispositionUtdelning", "balans0", d.utdelning_kr, 1), false);
        ut += &rad("Balanseras i ny räkning", self.tal("ForslagDispositionBalanserasINyRakning", "balans0", d.balanseras_kr, 1), false);
        ut += &rad("Summa", self.tal("ForslagDisposition", "balans0", d.till_forfogande_kr, 1), true);
        ut += "</tbody></table>\n";
        if d.utdelning_kr > 0 && !self.k2.uppgifter.yttrande_utdelning.trim().is_empty() {
            ut += "<h4>Styrelsens yttrande om utdelningen</h4>\n";
            ut += &self.stycken("StyrelsensYttrandeVinstutdelning", "period0", &self.k2.uppgifter.yttrande_utdelning);
        }
        ut
    }

    fn principer(&mut self, not: &Not) -> String {
        let mut ut = String::from("<div><ix:nonNumeric name=\"se-gen-base:RedovisningsVarderingsprinciper\" contextRef=\"period0\">");
        for (i, t) in not.text.iter().enumerate() {
            // Nyttjandeperioden har egna begrepp, och de mest detaljerade ska användas (2.3.2)
            let period = t.strip_prefix("Nyttjandeperiod för ").and_then(|r| r.split_once(": ")).and_then(|(namn, r)| {
                let (period, slut) = r.split_once(". ")?;
                Some((namn, period, slut, avskrivningstupel(tillgangspost(namn)?)?))
            });
            if let Some((namn, period, slut, (tupel, immateriell))) = period {
                let id = format!("avskrivning{i}");
                let _ = write!(self.dolt, "<ix:tuple name=\"se-gaap-ext:{tupel}\" tupleID=\"{id}\"/>");
                let bas = if immateriell { "AvskrivningsprincipImmateriellAnlaggningstillgang" } else { "AvskrivningsprincipMateriellAnlaggningstillgang" };
                let falt = |nr, slut: &str, text: &str| Self::i_tupel(&id, nr, &format!("se-gen-base:{bas}{slut}"), "period0", text);
                let _ = write!(ut, "<p>Nyttjandeperiod för {}: {}. {}</p>", falt(1, "Benamning", namn), falt(2, "Nyttjandeperiod", period), esc(slut));
            } else {
                let _ = write!(ut, "<p>{}</p>", esc(t));
            }
        }
        ut.push_str("</ix:nonNumeric></div>\n");
        ut
    }

    fn not(&mut self, not: &Not) -> String {
        let mut ut = format!("<h3 id=\"not{}\">Not {} {}</h3>\n", not.nr, not.nr, esc(&not.rubrik));
        if not.rubrik == "Redovisningsprinciper" {
            return ut + &self.principer(not);
        }
        if not.rubrik == "Medelantalet anställda" {
            let fore = not.text.iter().find_map(|t| t.strip_prefix("Föregående år var det ")?.trim_end_matches('.').parse::<u32>().ok());
            ut += "<table><tbody>\n";
            for (rubrik, ctx, antal) in [("Räkenskapsåret", "period0", self.k2.medelantal_anstallda), ("Föregående år", "period1", fore)] {
                let Some(antal) = antal else { continue };
                self.notera("MedelantaletAnstallda", ctx, &antal.to_string());
                let _ = writeln!(ut, "<tr><td>Medelantalet anställda, {}</td><td class=\"tal\"><ix:nonFraction name=\"se-gen-base:MedelantaletAnstallda\" contextRef=\"{ctx}\" unitRef=\"antal-anstallda\" decimals=\"0\" scale=\"0\">{antal}</ix:nonFraction></td></tr>", rubrik.to_lowercase());
            }
            return ut + "</tbody></table>\n";
        }
        if let Some((_, begrepp, balansdag)) = TEXTNOTER.iter().find(|(r, ..)| *r == not.rubrik) {
            return ut + &self.stycken(begrepp, if *balansdag { "balans0" } else { "period0" }, &not.text.join("\n"));
        }
        for t in &not.text {
            self.otaggat = true;
            let _ = writeln!(ut, "<p>{}</p>", esc(t));
        }
        ut += "<table><tbody>\n";
        let post = tillgangspost(&not.rubrik);
        for (namn, kr) in &not.belopp {
            let ctx = match namn.as_str() {
                n if n.starts_with("Ingående") => "balans1",
                n if n.starts_with("Utgående") || n == "Redovisat värde" => "balans0",
                _ => "period0",
            };
            let tal = if not.rubrik == "Långfristiga skulder" {
                self.tal("LangfristigaSkulderForfallerSenare5Ar", "balans0", *kr, 1)
            } else {
                match post.and_then(|p| notbegrepp(p, namn)) {
                    Some((b, tecken)) => self.tal(&b, ctx, *kr, tecken),
                    None => self.otaggat(*kr),
                }
            };
            let summa = namn.starts_with("Utgående") || namn == "Redovisat värde";
            let _ = writeln!(ut, "<tr{}><td>{}</td><td class=\"tal\">{tal}</td></tr>", if summa { " class=\"summa\"" } else { "" }, esc(namn));
        }
        ut + "</tbody></table>\n"
    }

    fn intyg(&mut self, stamma: &Stammoprotokoll, intyg: &Intyg, skapad: NaiveDate) -> String {
        let d = &self.k2.disposition;
        let godkant = stamma.utdelning_kr == d.utdelning_kr;
        let mening = format!(
            "Årsstämman beslöt att {}godkänna styrelsens förslag till {}.",
            if godkant { "" } else { "inte " },
            if d.till_forfogande_kr < 0 { "behandling av ansamlad förlust" } else { "vinstdisposition" }
        );
        let begrepp = if godkant { "Godkanna" } else { "InteGodkanna" };
        let mut beslut = self.text(&format!("se-bol-base:ArsstammaResultatDisposition{begrepp}StyrelsensForslag"), "balans0", &mening);
        if !godkant {
            let text = format!(
                "Stämman beslutade i stället att dela ut {} kr till aktieägarna och att balansera {} kr i ny räkning.",
                siffror(stamma.utdelning_kr),
                stamma.till_forfogande_kr - stamma.utdelning_kr
            );
            let _ = write!(beslut, " {}", self.text("se-bol-base:ArsstammaResultatDispositionBeslutstext", "balans0", &text));
        }
        let fastst = self.text("se-bol-base:FaststallelseResultatBalansrakning", "balans0", "Jag intygar att resultaträkningen och balansräkningen har fastställts på årsstämma");
        let dag = self.text("se-bol-base:Arsstamma", "balans0", stamma.datum.as_deref().unwrap_or_default());
        let original = self.text(
            "se-bol-base:IntygandeOriginalInnehall",
            "balans0",
            "Jag intygar att innehållet i dessa elektroniska handlingar överensstämmer med originalen och att originalen undertecknats av samtliga personer som enligt lag ska underteckna dessa.",
        );
        let elektroniskt = self.text("se-bol-base:UnderskriftFaststallelseintygElektroniskt", "balans0", "Elektroniskt underskriven av");
        let person = |d: &mut Self, slut: &str, text: &str| d.text(&format!("se-bol-base:UnderskriftFaststallelseintygForetradare{slut}"), "period0", text);
        let (fornamn, efternamn, roll) =
            (person(self, "Tilltalsnamn", &intyg.tilltalsnamn), person(self, "Efternamn", &intyg.efternamn), person(self, "Foretradarroll", &intyg.roll));
        format!(
            "<div id=\"id-innehall-faststallelseintyg\">\n<h2>Fastställelseintyg</h2>\n\
             <div><ix:nonNumeric name=\"se-bol-base:ArsstammaIntygande\" contextRef=\"balans0\"><p>{fastst} {dag}.</p><p>{beslut}</p></ix:nonNumeric></div>\n\
             <p>{original}</p>\n<p>{elektroniskt}:<br/>{fornamn} {efternamn}, {roll}<br/>\
             <ix:nonNumeric name=\"se-bol-base:UnderskriftFastallelseintygDatum\" contextRef=\"balans0\" id=\"ID_DATUM_UNDERTECKNANDE_FASTSTALLELSEINTYG\">{skapad}</ix:nonNumeric></p>\n</div>\n"
        )
    }

    fn underskrifter(&mut self) -> String {
        let u = &self.k2.uppgifter;
        let mut ut = String::from("<h2>Underskrifter</h2>\n");
        if !u.ort.trim().is_empty() {
            let _ = writeln!(ut, "<p>{}</p>", self.text("se-gen-base:UndertecknandeArsredovisningOrt", "period0", &u.ort));
        }
        for (i, p) in u.underskrifter.iter().enumerate() {
            let id = format!("underskrift{i}");
            let (fornamn, efternamn) = dela_namn(&p.namn).unwrap_or(("", &p.namn));
            let _ = write!(self.dolt, "<ix:tuple name=\"se-gaap-ext:UnderskriftArsredovisningForetradareTuple\" tupleID=\"{id}\"/>");
            let falt = |nr, namn: &str, text: &str| Self::i_tupel(&id, nr, &format!("se-gen-base:{namn}"), "period0", text);
            let _ = writeln!(
                ut,
                "<div class=\"under\"><p>{} {}<br/>{}<br/>{}</p></div>",
                falt(1, "UnderskriftHandlingTilltalsnamn", fornamn),
                falt(2, "UnderskriftHandlingEfternamn", efternamn),
                falt(3, "UnderskriftHandlingRoll", &p.roll),
                falt(4, "UndertecknandeDatum", &p.datum)
            );
        }
        ut
    }

    fn skriv(mut self, stamma: &Stammoprotokoll, intyg: &Intyg, skapad: NaiveDate) -> Result<String> {
        let k2 = self.k2;
        let u = &k2.uppgifter;
        let avger = match () {
            () if k2.i_likvidation => "FinansiellRapportLikvidatornAvgerArsredovisningMember",
            () if u.underskrifter.iter().any(|p| matches!(p.roll.to_lowercase().trim(), "vd" | "verkställande direktör")) => {
                "FinansiellRapportStyrelsenVerkstallandeDirektorenAvgerArsredovisningMember"
            }
            () => "FinansiellRapportStyrelsenAvgerArsredovisningMember",
        };
        for (begrepp, varde) in [
            ("se-cd-base:SprakHandlingUpprattadList", "se-mem-base:SprakSvenskaMember"),
            ("se-cd-base:LandForetagetsSateList", "se-mem-base:LandSverigeMember"),
            ("se-cd-base:RedovisningsvalutaHandlingList", "se-mem-base:ValutaSvenskaKronorMember"),
            ("se-cd-base:BeloppsformatList", "se-mem-base:BeloppsformatNormalformMember"),
            ("se-gen-base:FinansiellRapportList", &format!("se-mem-base:{avger}")),
        ] {
            let t = self.text(begrepp, "period0", varde);
            self.dolt += &t;
        }

        let mut b = String::new();
        let (namn, orgnr) = (self.text("se-cd-base:ForetagetsNamn", "period0", &k2.foretag_namn), self.text("se-cd-base:Organisationsnummer", "period0", &k2.orgnr));
        let (start, slut) = (self.text("se-cd-base:RakenskapsarForstaDag", "period0", &k2.start), self.text("se-cd-base:RakenskapsarSistaDag", "period0", &k2.slut));
        let _ = write!(b, "<h1>Årsredovisning</h1>\n<p><strong>{namn}</strong>, org.nr {orgnr}<br/>Räkenskapsåret {start} – {slut}</p>\n");
        b += &self.intyg(stamma, intyg, skapad);

        b += "<h2 class=\"sida\">Förvaltningsberättelse</h2>\n<p>Beloppen är i hela svenska kronor.</p>\n<h3>Verksamheten</h3>\n<h4>Allmänt om verksamheten</h4>\n";
        b += &self.stycken("AllmantVerksamheten", "period0", &u.verksamhet);
        let _ = writeln!(b, "<p>Bolaget har sitt säte i {}.</p>", self.text("se-cd-base:ForetagetsSate", "period0", &k2.sate));
        for (rubrik, begrepp, text) in [
            ("Väsentliga händelser under räkenskapsåret", "VasentligaHandelserRakenskapsaret", &u.handelser),
            ("Egna aktier", "EgnaAktier", &u.egna_aktier),
        ] {
            if !text.trim().is_empty() {
                let _ = writeln!(b, "<h4>{rubrik}</h4>");
                b += &self.stycken(begrepp, "period0", text);
            }
        }
        b += &self.flerarsoversikt();
        b += &self.eget_kapital();
        b += &self.disposition();

        let dagar = |p: &(NaiveDate, NaiveDate)| format!("{} – {}", p.0, p.1);
        let perioder = [dagar(&self.perioder[0]), dagar(&self.perioder[1])];
        let balansdagar = [self.perioder[0].1.to_string(), self.perioder[1].1.to_string()];
        b += &self.rakning("Resultaträkning", &k2.resultat, "period", perioder);
        b += &self.rakning("Balansräkning, tillgångar", &k2.tillgangar, "balans", balansdagar.clone());
        b += &self.rakning("Balansräkning, eget kapital och skulder", &k2.ek_och_skulder, "balans", balansdagar);
        b += "<h2 class=\"sida\">Noter</h2>\n";
        for not in &k2.noter {
            b += &self.not(not);
        }
        b += &self.underskrifter();

        if let Some(krock) = &self.krock {
            return Err(Fel::regel(format!("Samma uppgift har olika värden i årsredovisningen: {krock}")));
        }
        let status = self.otaggat.to_string();
        let status = self.text("se-misc-base:ArsredovisningEjTaggadInformation", "period0", &status);
        self.dolt += &status;
        Ok(self.omslut(&b))
    }

    /// Huvudet, med bara de perioder som används
    fn omslut(&self, kropp: &str) -> String {
        let k2 = self.k2;
        let mut ut = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<html xmlns=\"http://www.w3.org/1999/xhtml\"");
        for (p, uri) in NAMNRYMDER {
            let _ = write!(ut, " xmlns:{p}=\"{uri}\"");
        }
        let _ = write!(
            ut,
            " xml:lang=\"sv\">\n<head>\n<meta http-equiv=\"Content-Type\" content=\"text/html; charset=UTF-8\"/>\n\
             <title>{} {} - Årsredovisning {} - {}</title>\n<meta name=\"programvara\" content=\"Grundbok\"/>\n<meta name=\"programversion\" content=\"{}\"/>\n\
             <style type=\"text/css\">{STIL}</style>\n</head>\n<body>\n<div style=\"display:none\"><ix:header>\n<ix:hidden>{}</ix:hidden>\n<ix:references>",
            esc(&k2.orgnr),
            esc(&k2.foretag_namn),
            k2.start,
            k2.slut,
            env!("CARGO_PKG_VERSION"),
            self.dolt
        );
        for s in SCHEMAN {
            let _ = write!(ut, "<link:schemaRef xlink:type=\"simple\" xlink:href=\"{s}\"/>");
        }
        ut.push_str("</ix:references>\n<ix:resources>\n");
        for (i, (start, slut)) in self.perioder.iter().enumerate() {
            for (id, tid) in [
                (format!("period{i}"), format!("<xbrli:startDate>{start}</xbrli:startDate><xbrli:endDate>{slut}</xbrli:endDate>")),
                (format!("balans{i}"), format!("<xbrli:instant>{slut}</xbrli:instant>")),
            ] {
                if kropp.contains(&format!("contextRef=\"{id}\"")) {
                    let _ = writeln!(
                        ut,
                        "<xbrli:context id=\"{id}\"><xbrli:entity><xbrli:identifier scheme=\"http://www.bolagsverket.se\">{}</xbrli:identifier></xbrli:entity><xbrli:period>{tid}</xbrli:period></xbrli:context>",
                        esc(&k2.orgnr)
                    );
                }
            }
        }
        for (id, matt) in [("SEK", "iso4217:SEK"), ("procent", "xbrli:pure"), ("antal-anstallda", "se-k2-type:AntalAnstallda")] {
            let _ = writeln!(ut, "<xbrli:unit id=\"{id}\"><xbrli:measure>{matt}</xbrli:measure></xbrli:unit>");
        }
        let _ = write!(ut, "</ix:resources>\n</ix:header></div>\n{kropp}</body>\n</html>\n");
        ut
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alla_poster_och_summor_har_ett_begrepp() {
        let tabeller = [k2_poster::RESULTAT.to_vec(), k2_poster::tillgangar(false), k2_poster::eget_kapital_och_skulder(false)];
        let mut begrepp = Vec::new();
        for d in tabeller.iter().flatten() {
            match d {
                Del::Post(id, ..) => begrepp.push(sla_upp(POSTER, id).unwrap_or_else(|| panic!("{id} saknas"))),
                Del::Summa(namn, _) => begrepp.push(sla_upp(SUMMOR, namn).unwrap_or_else(|| panic!("{namn} saknas"))),
                _ => {}
            }
        }
        assert_eq!(begrepp.len(), POSTER.len() + SUMMOR.len());
        begrepp.sort_unstable();
        begrepp.dedup();
        assert_eq!(begrepp.len(), POSTER.len() + SUMMOR.len());
        // Kolumnerna i eget kapital heter som posterna
        for d in &tabeller[2] {
            if let Del::Post(_, namn, konton) = d {
                assert!(!(2080..=2099).contains(&konton[0].0) || EK_KOLUMNER.iter().any(|(k, ..)| k == namn), "{namn} saknas");
            }
        }
    }

    #[test]
    fn text_kan_inte_bli_kod() {
        assert_eq!(esc("a<b> & \"c\"\u{0}\u{b}\nd"), "a&lt;b&gt; &amp; &quot;c&quot; d");
        assert_eq!((siffror(-1_234_567), siffror(12)), ("1\u{a0}234\u{a0}567".into(), "12".into()));
        assert_eq!((dela_namn("Eva Maria Test"), dela_namn("Eva")), (Some(("Eva Maria", "Test")), None));
    }
}
