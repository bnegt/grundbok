//! Single-lane Command Architecture (CQRS) för Grundbok.
//!
//! Alla skrivande åtgärder – oavsett om de kommer från HTTP-API:et, ett UI, en Python/Django-klient,
//! MCP-förslag eller en modul – uttrycks som en `Command` och går genom exakt samma `execute()`-kanal.
//! Det ger enhetlig behörighetskontroll, provkörning (`dry_run`), idempotency och automatisk publicering
//! av domänhändelser till moduler och webhooks.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::angra::{self, Angra};
use crate::ab;
use crate::ab_bokslut;
use crate::ai_providers;
use crate::avlasning;
use crate::bank;
use crate::betalning;
use crate::bokslut;
use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::delagare;
use crate::dokument;
use crate::egen_lon;
use crate::faktura::{self, NyFakturaRad};
use crate::filstore::FileStore;
use crate::foretag::{self, Rakenskapsar};
use crate::handelselogg::{self, Forsok};
use crate::forslag;
use crate::kundfil;
use crate::inventarier;
use crate::modul::{self, DomanHandelse, HandelseArtikelRad, ModulRegistry};
use crate::moms;
use crate::periodisering;
use crate::planenlig;
use crate::sie;
use crate::tjanst::{self, NyRad, NyVerifikation, ProvkorResultat, VerifikationMedRader};
use crate::types::{Fel, Ore, Result};
use crate::underlag;
use crate::webhooks;

/// Enhetligt kommando för alla skrivande åtgärder i Grundbok.
///
/// Serialiseras som `{"command": "<namn>", "payload": { ... }}` så att API, UI och klienter
/// delar exakt samma datastruktur.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "command", content = "payload", rename_all = "snake_case")]
pub enum Command {
    BokforVerifikation {
        datum: NaiveDate,
        text: String,
        motpart: String,
        #[serde(default)]
        hanvisning: String,
        #[serde(default = "default_manuell")]
        kalla: String,
        rader: Vec<NyRad>,
        #[serde(default)]
        underlag_ids: Vec<i64>,
    },
    KopplaUnderlag {
        verifikation_id: i64,
        underlag_id: i64,
    },
    MakuleraKoppling {
        koppling_id: i64,
        orsak: String,
    },
    LasAvUnderlag {
        underlag_id: i64,
    },
    SparaUnderlagUppgifter {
        underlag_id: i64,
        #[serde(flatten)]
        uppgifter: underlag::UnderlagUppgifter,
    },
    MarkeraBilaga {
        underlag_id: i64,
        #[serde(default)]
        beskrivning: Option<String>,
    },
    /// Ta bort ett underlag som laddats upp av misstag
    TaBortUnderlag {
        underlag_id: i64,
    },
    KompletteraKvitto {
        underlag_id: i64,
        verifikation_id: i64,
        #[serde(default)]
        datum: Option<NaiveDate>,
    },
    BokforUnderlag {
        underlag_id: i64,
        datum: NaiveDate,
        leverantor: String,
        text: String,
        /// Utelämnas för att använda `rader`, eller det som sparats på kvittot
        #[serde(default)]
        kostnadskonto: Option<u16>,
        /// Minus för en retur
        total_ore: Ore,
        #[serde(default)]
        moms_ore: Ore,
        #[serde(default)]
        motkonto: Option<u16>,
        /// Bankraden som är betalningen
        #[serde(default)]
        bankrad_id: Option<i64>,
        /// Egen kontering inklusive moms, utom betalningen
        #[serde(default)]
        rader: Option<Vec<NyRad>>,
        /// `foretag` (standard) eller `privat`
        #[serde(default)]
        betalt_med: Option<String>,
        /// Vem som gjorde utlägget i ett aktiebolag
        #[serde(default)]
        person_id: Option<i64>,
        /// Vem som betalade i ett handels- eller kommanditbolag
        #[serde(default)]
        delagare_id: Option<i64>,
    },
    RattaVerifikation {
        verifikation_id: i64,
        datum: Option<NaiveDate>,
        nya_rader: Option<Vec<NyRad>>,
        text: Option<String>,
    },
    SkapaKund {
        namn: String,
        adress: String,
        ort: String,
        #[serde(default)]
        orgnr: String,
        #[serde(default)]
        postnr: String,
        #[serde(default)]
        epost: String,
        #[serde(default)]
        land: String,
        #[serde(default)]
        momsregnr: String,
        #[serde(default)]
        referens: String,
    },
    UppdateraKund {
        kund_id: i64,
        #[serde(flatten)]
        andring: faktura::UppdateraKund,
    },
    ImporteraKunder {
        kunder: Vec<kundfil::Importkund>,
    },
    SkapaFakturaUtkast {
        kund_id: i64,
        #[serde(default = "default_villkor")]
        betalningsvillkor: i64,
        rader: Vec<NyFakturaRad>,
        #[serde(flatten)]
        texter: faktura::Fakturatexter,
    },
    UppdateraFakturaUtkast {
        faktura_id: i64,
        #[serde(flatten)]
        andring: faktura::UppdateraFakturaUtkast,
    },
    TaBortFakturaUtkast {
        faktura_id: i64,
    },
    UtfardaFaktura {
        faktura_id: i64,
        datum: NaiveDate,
    },
    KrediteraFaktura {
        faktura_id: i64,
        datum: NaiveDate,
        #[serde(default)]
        rader: Option<Vec<NyFakturaRad>>,
        #[serde(default)]
        meddelande: String,
    },
    BetalaKundfaktura {
        faktura_id: i64,
        datum: NaiveDate,
        belopp: Ore,
        #[serde(default)]
        bankkonto: Option<u16>,
        #[serde(default)]
        bankrad_id: Option<i64>,
        #[serde(default)]
        slutbetalning: bool,
    },
    BokforKundforlust {
        faktura_id: i64,
        datum: NaiveDate,
        #[serde(default)]
        belopp: Option<Ore>,
        #[serde(default)]
        anledning: String,
    },
    BetalaLeverantorsfaktura {
        underlag_id: i64,
        datum: NaiveDate,
        belopp: Ore,
        #[serde(default)]
        bankkonto: Option<u16>,
        #[serde(default)]
        bankrad_id: Option<i64>,
        #[serde(default)]
        slutbetalning: bool,
        #[serde(default)]
        kostnadskonto: Option<u16>,
        /// `foretag` (standard) eller `privat`
        #[serde(default)]
        betalt_med: Option<String>,
        /// Vem som gjorde utlägget i ett aktiebolag
        #[serde(default)]
        person_id: Option<i64>,
        /// Vem som betalade i ett handels- eller kommanditbolag
        #[serde(default)]
        delagare_id: Option<i64>,
    },
    SkapaDokument {
        slag: String,
        kund_id: i64,
        datum: NaiveDate,
        #[serde(default = "default_villkor")]
        giltig_dagar: i64,
        rader: Vec<NyFakturaRad>,
        #[serde(flatten)]
        texter: dokument::Dokumenttexter,
    },
    /// Offert eller följesedel som kan ändras tills den får sitt nummer
    SkapaDokumentUtkast {
        #[serde(flatten)]
        dokument: dokument::NyttDokument,
    },
    UppdateraDokumentUtkast {
        dokument_id: i64,
        #[serde(flatten)]
        andring: dokument::UppdateraDokument,
    },
    TaBortDokumentUtkast {
        dokument_id: i64,
    },
    /// Ge utkastet sitt nummer
    UtfardaDokument {
        dokument_id: i64,
        datum: Option<NaiveDate>,
    },
    SvaraPaOffert {
        dokument_id: i64,
        /// `ja`, `nej` eller `oppen`
        svar: String,
    },
    KopieraDokument {
        dokument_id: i64,
    },
    /// Gör ett utkast till följesedel av en offert (`dokument_id`) eller en faktura (`faktura_id`)
    GorFoljesedel {
        dokument_id: Option<i64>,
        faktura_id: Option<i64>,
    },
    /// Gör ett fakturautkast av en offert eller följesedel
    GorFakturaAvDokument {
        dokument_id: i64,
        betalningsvillkor: Option<i64>,
    },
    BokforBankrad {
        bankrad_id: i64,
        motkonto: u16,
        text: Option<String>,
        motpart: String,
    },
    KopplaBankrad {
        bankrad_id: i64,
        verifikation_id: i64,
    },
    IgnoreraBankrad {
        bankrad_id: i64,
    },
    AterstallBankrad {
        bankrad_id: i64,
    },
    MarkeraPrivatUttag {
        bankrad_id: i64,
        privat: bool,
    },
    BokforEgetUttag {
        #[serde(flatten)]
        uttag: delagare::EgetUttag,
    },
    AngraBankimport {
        import_id: i64,
    },
    SkapaBankregel {
        innehaller: String,
        riktning: String,
        konto: u16,
        #[serde(default)]
        namn: String,
        #[serde(default)]
        motpart: String,
        #[serde(default)]
        ore: Ore,
    },
    AndraBankregel {
        regel_id: i64,
        innehaller: String,
        riktning: String,
        konto: u16,
        #[serde(default)]
        namn: String,
        #[serde(default)]
        motpart: String,
        #[serde(default)]
        ore: Ore,
    },
    TaBortBankregel {
        regel_id: i64,
    },
    SkapaAvstamning {
        ar_id: i64,
        konto: u16,
        datum: NaiveDate,
        bank_ore: Ore,
        /// Valfritt. Motorn räknar själv ut saldot och nekar om det här inte stämmer.
        #[serde(default)]
        bokfort_ore: Option<Ore>,
        #[serde(default)]
        forklaring: String,
    },
    SkapaInventarie {
        namn: String,
        konto: u16,
        anskaffad: NaiveDate,
        anskaffning_ore: Ore,
        anvandningstid: Option<u16>,
        #[serde(default)]
        anteckning: String,
        /// Det som redan är avskrivet när ett äldre inventarie läggs in (inte enskild firma)
        #[serde(default)]
        avskrivet_ore: Ore,
        /// Valfritt underlag (faktura/kvitto) som hör till inventariet. Obokfört underlag blir bilaga.
        #[serde(default)]
        underlag_id: Option<i64>,
    },
    UppdateraInventarie {
        inventarie_id: i64,
        #[serde(flatten)]
        andring: inventarier::UppdateraInventarie,
    },
    TaBortInventarie {
        inventarie_id: i64,
    },
    ValjUtanAvskrivning {
        ar_id: i64,
        utan: bool,
    },
    AngraAvskrivning {
        ar_id: i64,
    },
    AvyttraInventarie {
        inventarie_id: i64,
        #[serde(flatten)]
        avyttring: inventarier::Avyttring,
    },
    AngraAvyttring {
        inventarie_id: i64,
    },
    BokforAvskrivningEf {
        ar_id: i64,
        /// `huvud`, `alternativ` eller `full`. Måste anges, så att ingen metod väljs av misstag.
        metod: String,
        #[serde(default = "default_tolv")]
        manader: i32,
    },
    BokforAvskrivningPlanenlig {
        ar_id: i64,
        #[serde(default = "default_true")]
        med_overavskrivning: bool,
    },
    Arsavslut {
        ar_id: i64,
    },
    UpprattaArsbokslut {
        ar_id: i64,
        #[serde(default)]
        upplysningar: Option<crate::arsbokslut::UpplysningarK1>,
        #[serde(default)]
        medelantal_anstallda: Option<u32>,
    },
    UndertecknaArsbokslut {
        arsbokslut_id: i64,
        underlag_id: i64,
    },
    SparaSystemdokumentation {
        text: String,
    },
    BokforBokslutsfordringar {
        ar_id: i64,
    },
    SattPeriodisering {
        rad_id: i64,
        fran: NaiveDate,
        tom: NaiveDate,
    },
    TaBortPeriodisering {
        periodisering_id: i64,
    },
    BokforPeriodisering {
        ar_id: i64,
        poster: Vec<periodisering::Val>,
    },
    AterforPeriodisering {
        ar_id: i64,
    },
    AngraPeriodisering {
        bokning_id: i64,
    },
    BokforMomsperiod {
        start: NaiveDate,
        slut: NaiveDate,
    },
    AterkallaMomsperiod {
        momsperiod_id: i64,
        #[serde(default)]
        datum: Option<NaiveDate>,
    },
    SattIngaendeBalans {
        ar_id: i64,
        rader: Vec<NyRad>,
    },
    ImporteraSie4 {
        innehall: String,
    },
    ForeslaVerifikation {
        motivering: String,
        datum: NaiveDate,
        text: String,
        motpart: String,
        #[serde(default)]
        hanvisning: String,
        #[serde(default = "default_manuell")]
        kalla: String,
        rader: Vec<NyRad>,
    },
    /// Lämna ett annat kommando som förslag, till exempel `bokfor_underlag`
    ForeslaBokforing {
        motivering: String,
        kommando: Box<Command>,
    },
    TaTillbakaForslag {
        forslag_id: i64,
    },
    GodkannForslag {
        forslag_id: i64,
        #[serde(default)]
        svar: String,
    },
    AvslaForslag {
        forslag_id: i64,
        #[serde(default)]
        svar: String,
    },
    AbBokforBolagsskatt {
        ar_id: i64,
        /// Utan belopp räknas skatten ur INK2
        skatt: Option<Ore>,
    },
    /// Vänder årets bolagsskatt, så att den kan räknas om
    AbTaBortBolagsskatt {
        ar_id: i64,
    },
    /// Skattemässiga justeringar i hela kronor, per punkt i INK2S. `null` ger det beräknade beloppet.
    AbSparaSkattejusteringar {
        ar_id: i64,
        justeringar: std::collections::BTreeMap<String, Option<i64>>,
    },
    /// Uppgifter i INK2 som inte går att räkna ur bokföringen, per ruta eller fråga. `null` tar bort uppgiften.
    AbSparaInk2Uppgifter {
        ar_id: i64,
        uppgifter: std::collections::BTreeMap<String, Option<serde_json::Value>>,
    },
    /// Det i årsredovisningen (K2) som inte går att räkna ur bokföringen. Ersätter det som är sparat.
    AbSparaK2Uppgifter {
        ar_id: i64,
        uppgifter: Box<crate::k2_ab::K2Uppgifter>,
    },
    AbSparaGenomgang {
        ar_id: i64,
        /// Alla punkter i `closing/review`
        klara: Vec<String>,
    },
    SparaEgenAnstalld {
        #[serde(flatten)]
        uppgifter: egen_lon::SparaAnstalld,
    },
    BokforEgenLon {
        #[serde(flatten)]
        lon: egen_lon::BokforLon,
    },
    BokforLoneskatt {
        loneutbetalning_id: i64,
        datum: NaiveDate,
    },
    AbBokforPeriodiseringsfond {
        ar_id: i64,
        belopp: Ore,
    },
    AbAterforPeriodiseringsfond {
        ar_id: i64,
        belopp: Ore,
        /// Fondens konto. Utan det tas den äldsta först.
        konto: Option<u16>,
    },
    AbBokforVinstdisposition {
        stamma_datum: NaiveDate,
        /// Valfritt. Motorn läser resultatet på 2098 och nekar om det här inte stämmer.
        #[serde(default)]
        foregaende_resultat: Option<Ore>,
        utdelning: Ore,
        /// Till stämmoprotokollet
        #[serde(default)]
        ordforande: String,
        #[serde(default)]
        justerare: String,
    },
    AbBokforAgarskuld {
        datum: NaiveDate,
        person_id: Option<i64>,
        namn: String,
        slag: String,
        motkonto: u16,
        belopp: Ore,
        text: String,
    },
    AbAvraknaFskatt {
        ar_id: i64,
    },
    LaggTillDelagare {
        plats: u8,
        namn: String,
        slag: String,
        #[serde(default)]
        roll: Option<String>,
        #[serde(default)]
        insats_ore: Ore,
        #[serde(default)]
        nr: String,
        andel_t: i64,
        andel_n: i64,
    },
    UppdateraDelagare {
        delagare_id: i64,
        #[serde(flatten)]
        andring: delagare::UppdateraDelagare,
    },
    /// Bara en delägare som aldrig har använts
    TaBortDelagare {
        delagare_id: i64,
    },
    /// Bekräfta fördelningen av årets resultat före årsavslutet. Utan `delar` gäller andelarna.
    BekraftaResultatfordelning {
        ar_id: i64,
        delar: Option<Vec<delagare::Resultatdel>>,
    },
    RegistreraWebhook {
        url: String,
        #[serde(default)]
        handelser: Vec<String>,
        #[serde(default)]
        hemlighet: String,
    },
    RegistreraExternModul {
        namn: String,
        #[serde(default = "default_version")]
        version: String,
        #[serde(default)]
        beskrivning: String,
        #[serde(default)]
        bas_url: String,
    },
    ValjAiLeverantor {
        leverantor: String,
        modell: String,
        #[serde(default)]
        bas_url: Option<String>,
        #[serde(default)]
        api_nyckel: Option<String>,
        #[serde(default)]
        rensa_nyckel: bool,
    },
    /// Ångrar en händelse ur händelseloggen, om den inte är bokförd.
    AngraHandelse {
        handelse_id: i64,
    },
    UppdateraForetag {
        #[serde(flatten)]
        andring: foretag::UppdateraForetag,
    },
    BytBokforingsmetod {
        metod: String,
    },
    BytMomsperiod {
        momsperiod: String,
    },
    /// Byt bolagsform innan något är bokfört
    BytBolagsform {
        /// `enskild`, `hb`, `kb` eller `ab`
        form: String,
    },
    /// Välj det första räkenskapsåret innan något är bokfört
    SattForstaRakenskapsar {
        start: NaiveDate,
        slut: NaiveDate,
    },
    /// Lägg om eller förkorta det senaste öppna räkenskapsåret (3 kap. 3 § BFL)
    AndraRakenskapsarSlut {
        ar_id: i64,
        slut: NaiveDate,
        #[serde(default)]
        avveckling: bool,
    },
    /// Fortsätt en nummerserie från ett annat program
    SattNastaNummer {
        /// `faktura`, `offert` eller `foljesedel`
        slag: String,
        nummer: i64,
    },
    SparaKontoval {
        konto: u16,
        namn: String,
        #[serde(default)]
        kategori: Option<String>,
        #[serde(default)]
        momskod: Option<String>,
        #[serde(default)]
        aktiv: Option<bool>,
    },
    LaggTillBankkonto {
        konto: u16,
        #[serde(default)]
        kontonr: String,
    },
    TaBortBankkonto {
        konto: u16,
    },
    UppdateraMall {
        #[serde(flatten)]
        andring: foretag::UppdateraMall,
    },
    AktiveraPlugin {
        namn: String,
        version: String,
        #[serde(default)]
        titel: String,
        #[serde(default)]
        ratter: Vec<String>,
    },
    StangAvPlugin {
        namn: String,
    },
    SkapaKonteringsmall {
        namn: String,
        #[serde(default)]
        text: String,
        #[serde(default)]
        motpart: String,
        rader: Vec<crate::konteringsmall::MallRad>,
    },
    UppdateraKonteringsmall {
        mall_id: i64,
        namn: String,
        #[serde(default)]
        text: String,
        #[serde(default)]
        motpart: String,
        rader: Vec<crate::konteringsmall::MallRad>,
    },
    TaBortKonteringsmall {
        mall_id: i64,
    },
    SparaVerifikationSomMall {
        verifikation_id: i64,
        namn: String,
        #[serde(default)]
        som_andelar: bool,
    },
}

fn default_manuell() -> String {
    "manuell".to_string()
}
fn default_villkor() -> i64 {
    30
}
fn default_true() -> bool {
    true
}
fn default_version() -> String {
    "0.1.0".to_string()
}
fn default_tolv() -> i32 {
    12
}

/// Metadata om ett kommando (för UI-upptäckt och OpenAPI-dokumentation).
#[derive(Debug, Clone, Serialize)]
pub struct CommandSpec {
    pub command: &'static str,
    pub kravd_ratt: &'static str,
    pub stoder_dry_run: bool,
    pub angra: Angra,
    pub beskrivning: &'static str,
}

impl Command {
    /// Namnet på kommandot (samma som i JSON `"command"`).
    pub fn namn(&self) -> &'static str {
        match self {
            Self::BokforVerifikation { .. } => "bokfor_verifikation",
            Self::KopplaUnderlag { .. } => "koppla_underlag",
            Self::MakuleraKoppling { .. } => "makulera_koppling",
            Self::LasAvUnderlag { .. } => "las_av_underlag",
            Self::SparaUnderlagUppgifter { .. } => "spara_underlag_uppgifter",
            Self::MarkeraBilaga { .. } => "markera_bilaga",
            Self::TaBortUnderlag { .. } => "ta_bort_underlag",
            Self::KompletteraKvitto { .. } => "komplettera_kvitto",
            Self::BokforUnderlag { .. } => "bokfor_underlag",
            Self::RattaVerifikation { .. } => "ratta_verifikation",
            Self::SkapaKund { .. } => "skapa_kund",
            Self::UppdateraKund { .. } => "uppdatera_kund",
            Self::ImporteraKunder { .. } => "importera_kunder",
            Self::SkapaFakturaUtkast { .. } => "skapa_faktura_utkast",
            Self::UppdateraFakturaUtkast { .. } => "uppdatera_faktura_utkast",
            Self::TaBortFakturaUtkast { .. } => "ta_bort_faktura_utkast",
            Self::UtfardaFaktura { .. } => "utfarda_faktura",
            Self::KrediteraFaktura { .. } => "kreditera_faktura",
            Self::BetalaKundfaktura { .. } => "betala_kundfaktura",
            Self::BokforKundforlust { .. } => "bokfor_kundforlust",
            Self::BetalaLeverantorsfaktura { .. } => "betala_leverantorsfaktura",
            Self::SkapaDokument { .. } => "skapa_dokument",
            Self::SkapaDokumentUtkast { .. } => "skapa_dokument_utkast",
            Self::UppdateraDokumentUtkast { .. } => "uppdatera_dokument_utkast",
            Self::TaBortDokumentUtkast { .. } => "ta_bort_dokument_utkast",
            Self::UtfardaDokument { .. } => "utfarda_dokument",
            Self::SvaraPaOffert { .. } => "svara_pa_offert",
            Self::KopieraDokument { .. } => "kopiera_dokument",
            Self::GorFoljesedel { .. } => "gor_foljesedel",
            Self::GorFakturaAvDokument { .. } => "gor_faktura_av_dokument",
            Self::BokforBankrad { .. } => "bokfor_bankrad",
            Self::KopplaBankrad { .. } => "koppla_bankrad",
            Self::IgnoreraBankrad { .. } => "ignorera_bankrad",
            Self::AterstallBankrad { .. } => "aterstall_bankrad",
            Self::MarkeraPrivatUttag { .. } => "markera_privat_uttag",
            Self::BokforEgetUttag { .. } => "bokfor_eget_uttag",
            Self::AngraBankimport { .. } => "angra_bankimport",
            Self::SkapaBankregel { .. } => "skapa_bankregel",
            Self::AndraBankregel { .. } => "andra_bankregel",
            Self::TaBortBankregel { .. } => "ta_bort_bankregel",
            Self::SkapaAvstamning { .. } => "skapa_avstamning",
            Self::SkapaInventarie { .. } => "skapa_inventarie",
            Self::UppdateraInventarie { .. } => "uppdatera_inventarie",
            Self::TaBortInventarie { .. } => "ta_bort_inventarie",
            Self::ValjUtanAvskrivning { .. } => "valj_utan_avskrivning",
            Self::AngraAvskrivning { .. } => "angra_avskrivning",
            Self::AvyttraInventarie { .. } => "avyttra_inventarie",
            Self::AngraAvyttring { .. } => "angra_avyttring",
            Self::BokforAvskrivningEf { .. } => "bokfor_avskrivning_ef",
            Self::BokforAvskrivningPlanenlig { .. } => "bokfor_avskrivning_planenlig",
            Self::Arsavslut { .. } => "arsavslut",
            Self::UpprattaArsbokslut { .. } => "uppratta_arsbokslut",
            Self::UndertecknaArsbokslut { .. } => "underteckna_arsbokslut",
            Self::SparaSystemdokumentation { .. } => "spara_systemdokumentation",
            Self::BokforBokslutsfordringar { .. } => "bokfor_bokslutsfordringar",
            Self::SattPeriodisering { .. } => "satt_periodisering",
            Self::TaBortPeriodisering { .. } => "ta_bort_periodisering",
            Self::BokforPeriodisering { .. } => "bokfor_periodisering",
            Self::AterforPeriodisering { .. } => "aterfor_periodisering",
            Self::AngraPeriodisering { .. } => "angra_periodisering",
            Self::BokforMomsperiod { .. } => "bokfor_momsperiod",
            Self::AterkallaMomsperiod { .. } => "aterkalla_momsperiod",
            Self::SattIngaendeBalans { .. } => "satt_ingaende_balans",
            Self::ImporteraSie4 { .. } => "importera_sie4",
            Self::ForeslaVerifikation { .. } => "foresla_verifikation",
            Self::ForeslaBokforing { .. } => "foresla_bokforing",
            Self::TaTillbakaForslag { .. } => "ta_tillbaka_forslag",
            Self::GodkannForslag { .. } => "godkann_forslag",
            Self::AvslaForslag { .. } => "avsla_forslag",
            Self::AbBokforBolagsskatt { .. } => "ab_bokfor_bolagsskatt",
            Self::AbTaBortBolagsskatt { .. } => "ab_ta_bort_bolagsskatt",
            Self::AbSparaSkattejusteringar { .. } => "ab_spara_skattejusteringar",
            Self::AbSparaInk2Uppgifter { .. } => "ab_spara_ink2_uppgifter",
            Self::AbSparaK2Uppgifter { .. } => "ab_spara_k2_uppgifter",
            Self::AbSparaGenomgang { .. } => "ab_spara_genomgang",
            Self::SparaEgenAnstalld { .. } => "spara_egen_anstalld",
            Self::BokforEgenLon { .. } => "bokfor_egen_lon",
            Self::BokforLoneskatt { .. } => "bokfor_loneskatt",
            Self::AbBokforPeriodiseringsfond { .. } => "ab_bokfor_periodiseringsfond",
            Self::AbAterforPeriodiseringsfond { .. } => "ab_aterfor_periodiseringsfond",
            Self::AbBokforVinstdisposition { .. } => "ab_bokfor_vinstdisposition",
            Self::AbBokforAgarskuld { .. } => "ab_bokfor_agarskuld",
            Self::AbAvraknaFskatt { .. } => "ab_avrakna_fskatt",
            Self::LaggTillDelagare { .. } => "lagg_till_delagare",
            Self::UppdateraDelagare { .. } => "uppdatera_delagare",
            Self::TaBortDelagare { .. } => "ta_bort_delagare",
            Self::BekraftaResultatfordelning { .. } => "bekrafta_resultatfordelning",
            Self::RegistreraWebhook { .. } => "registrera_webhook",
            Self::RegistreraExternModul { .. } => "registrera_extern_modul",
            Self::AktiveraPlugin { .. } => "aktivera_plugin",
            Self::StangAvPlugin { .. } => "stang_av_plugin",
            Self::SkapaKonteringsmall { .. } => "skapa_konteringsmall",
            Self::UppdateraKonteringsmall { .. } => "uppdatera_konteringsmall",
            Self::TaBortKonteringsmall { .. } => "ta_bort_konteringsmall",
            Self::SparaVerifikationSomMall { .. } => "spara_verifikation_som_mall",
            Self::ValjAiLeverantor { .. } => "valj_ai_leverantor",
            Self::AngraHandelse { .. } => "angra_handelse",
            Self::UppdateraForetag { .. } => "uppdatera_foretag",
            Self::BytBokforingsmetod { .. } => "byt_bokforingsmetod",
            Self::BytMomsperiod { .. } => "byt_momsperiod",
            Self::BytBolagsform { .. } => "byt_bolagsform",
            Self::SattForstaRakenskapsar { .. } => "satt_forsta_rakenskapsar",
            Self::AndraRakenskapsarSlut { .. } => "andra_rakenskapsar_slut",
            Self::SattNastaNummer { .. } => "satt_nasta_nummer",
            Self::SparaKontoval { .. } => "spara_kontoval",
            Self::LaggTillBankkonto { .. } => "lagg_till_bankkonto",
            Self::TaBortBankkonto { .. } => "ta_bort_bankkonto",
            Self::UppdateraMall { .. } => "uppdatera_mall",
        }
    }

    /// Minsta behörighet som krävs för att köra kommandot (`"las"`, `"forslag"`, `"skriv"`, `"admin"`).
    pub fn kravd_ratt(&self, dry_run: bool) -> &'static str {
        if dry_run {
            return "las";
        }
        match self {
            Self::ForeslaVerifikation { .. } | Self::ForeslaBokforing { .. } | Self::TaTillbakaForslag { .. } => "forslag",
            Self::RegistreraWebhook { .. }
            | Self::RegistreraExternModul { .. }
            | Self::AktiveraPlugin { .. }
            | Self::StangAvPlugin { .. }
            | Self::ValjAiLeverantor { .. }
            | Self::UppdateraForetag { .. }
            | Self::BytBokforingsmetod { .. }
            | Self::BytMomsperiod { .. }
            | Self::BytBolagsform { .. }
            | Self::SattForstaRakenskapsar { .. }
            | Self::AndraRakenskapsarSlut { .. }
            | Self::SattNastaNummer { .. }
            | Self::SparaKontoval { .. }
            | Self::LaggTillBankkonto { .. }
            | Self::TaBortBankkonto { .. }
            | Self::UppdateraMall { .. } => "admin",
            _ => "skriv",
        }
    }

    /// Full katalog över alla kommandon i Grundbok (för UI och verktyg).
    pub fn katalog() -> &'static [CommandSpec] {
        &[
            CommandSpec { command: "bokfor_verifikation", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Bokför en ny verifikation i obruten nummerserie (och koppla ev. underlag_ids)" },
            CommandSpec { command: "koppla_underlag", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Nej("Underlaget hör till en bokförd verifikation och måste bevaras."), beskrivning: "Koppla ett uppladdat underlag/kvitto till en befintlig verifikation" },
            CommandSpec { command: "makulera_koppling", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Nej("En markerad koppling kan inte tas tillbaka, men samma underlag kan kopplas igen."), beskrivning: "Markera en felaktig tilläggskoppling mellan underlag och verifikation som makulerad" },
            CommandSpec { command: "las_av_underlag", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Nej("Avläsningen ändrar inget i bokföringen. Läs av igen eller ändra uppgifterna."), beskrivning: "Läs av ett uppladdat kvitto/underlag med vald AI och fyll i ett förslag (bokför inget, betald leverantör kostar pengar)" },
            CommandSpec { command: "spara_underlag_uppgifter", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Spara eller rätta uppgifterna på ett obokfört underlag, och godkänn det som obetald faktura (kontantmetoden)" },
            CommandSpec { command: "markera_bilaga", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Markera ett underlag som bilaga som inte ska bokföras" },
            CommandSpec { command: "ta_bort_underlag", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Nej("Filen är borttagen. Ladda upp den igen."), beskrivning: "Ta bort ett underlag som aldrig har bokförts, och dess fil" },
            CommandSpec { command: "komplettera_kvitto", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Koppla ett kvitto till ett köp som bokförts från banken och bokför momsen" },
            CommandSpec { command: "bokfor_underlag", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Bokför ett uppladdat kvitto/underlag utifrån belopp, moms och kostnadskonto" },
            CommandSpec { command: "ratta_verifikation", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Rätta en verifikation med en vändande (och valfri ersättande) verifikation" },
            CommandSpec { command: "skapa_kund", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Lägg till en ny kund" },
            CommandSpec { command: "uppdatera_kund", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Ändra uppgifter på en befintlig kund" },
            CommandSpec { command: "importera_kunder", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Lägg till flera kunder, eller ändra dem som har kund_id. Alla sparas eller ingen" },
            CommandSpec { command: "skapa_faktura_utkast", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Skapa ett nytt kundfakturautkast" },
            CommandSpec { command: "uppdatera_faktura_utkast", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Ändra ett fakturautkast (huvud och/eller rader) innan utfärdande" },
            CommandSpec { command: "ta_bort_faktura_utkast", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Ta bort ett fakturautkast som ännu inte utfärdats" },
            CommandSpec { command: "utfarda_faktura", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Utfärda och lås faktura, bokför 1510 vid faktureringsmetoden och publicera faktura.utfardad" },
            CommandSpec { command: "kreditera_faktura", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Nej("En kreditfaktura är bokförd. Utfärda en ny faktura i stället."), beskrivning: "Skapa och utfärda kreditfaktura för en utfärdad kundfaktura (hel eller partiell)" },
            CommandSpec { command: "betala_kundfaktura", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Registrera hel- eller delbetalning av kundfaktura (fakturerings- och kontantmetoden, valfri bankrad och växelkurs)" },
            CommandSpec { command: "bokfor_kundforlust", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Bokför konstaterad kundförlust (6351 + momsjustering mot 1510)" },
            CommandSpec { command: "betala_leverantorsfaktura", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Registrera hel- eller delbetalning av leverantörsfaktura (2440 eller kontantmetoden, valfri bankrad och växelkurs)" },
            CommandSpec { command: "skapa_dokument", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Skapa och numrera offert eller följesedel" },
            CommandSpec { command: "skapa_dokument_utkast", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Skapa ett utkast till offert eller följesedel" },
            CommandSpec { command: "uppdatera_dokument_utkast", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Ändra ett utkast till offert eller följesedel" },
            CommandSpec { command: "ta_bort_dokument_utkast", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Ta bort ett utkast till offert eller följesedel" },
            CommandSpec { command: "utfarda_dokument", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Ge ett utkast till offert eller följesedel sitt nummer" },
            CommandSpec { command: "svara_pa_offert", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Spara kundens svar på en offert (ja/nej/oppen)" },
            CommandSpec { command: "kopiera_dokument", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Gör ett nytt utkast av en offert eller följesedel" },
            CommandSpec { command: "gor_foljesedel", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Gör ett utkast till följesedel av en offert eller faktura" },
            CommandSpec { command: "gor_faktura_av_dokument", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Gör ett fakturautkast av en offert eller följesedel" },
            CommandSpec { command: "bokfor_bankrad", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Bokför en importerad bankrad mot valt motkonto" },
            CommandSpec { command: "koppla_bankrad", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Koppla en bankrad till en verifikation som redan är bokförd" },
            CommandSpec { command: "ignorera_bankrad", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Hoppa över en ohantrad bankrad (sätt status till ignorerad)" },
            CommandSpec { command: "aterstall_bankrad", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Ta tillbaka en överhoppad bankrad till status ny" },
            CommandSpec { command: "markera_privat_uttag", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Markera eller avmarkera ett eget uttag från banken som rent privat (påverkar inte bokföringen)" },
            CommandSpec { command: "bokfor_eget_uttag", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Bokför eget uttag i enskild firma, handelsbolag eller kommanditbolag" },
            CommandSpec { command: "angra_bankimport", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Ångra och ta bort en bankimport där ingen rad ännu är bokförd" },
            CommandSpec { command: "skapa_bankregel", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Skapa standardregel för automatiskt förslag på bankrader" },
            CommandSpec { command: "andra_bankregel", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Ändra en befintlig standardregel för bankrader" },
            CommandSpec { command: "ta_bort_bankregel", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Ta bort en standardregel för bankrader" },
            CommandSpec { command: "skapa_avstamning", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Nej("En avstämning är låst. Gör en ny i stället."), beskrivning: "Registrera låst bankavstämning" },
            CommandSpec { command: "skapa_inventarie", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Lägg till post i inventarieförteckningen" },
            CommandSpec { command: "uppdatera_inventarie", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Ändra namn, anteckning eller användningstid på ett inventarie" },
            CommandSpec { command: "ta_bort_inventarie", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Ta bort ett inventarie som inte ingår i en bokförd avskrivning" },
            CommandSpec { command: "valj_utan_avskrivning", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Välj om en enskild firma ska avstå från årets avskrivning" },
            CommandSpec { command: "angra_avskrivning", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Nej("Bokför avskrivningen igen."), beskrivning: "Vänd årets avskrivning, så att den kan bokföras om" },
            CommandSpec { command: "avyttra_inventarie", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Registrera och bokför försäljning eller utrangering av ett inventarie (med provkörning)" },
            CommandSpec { command: "angra_avyttring", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Nej("Avyttringen är redan vänd i bokföringen. Registrera den igen i stället."), beskrivning: "Ångra en registrerad försäljning eller utrangering" },
            CommandSpec { command: "bokfor_avskrivning_ef", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Bokför årets inventarieavskrivning (enskild firma)" },
            CommandSpec { command: "bokfor_avskrivning_planenlig", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Bokför planenlig avskrivning + överavskrivning (HB/KB/AB)" },
            CommandSpec { command: "arsavslut", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Nej("Ett avslutat räkenskapsår kan inte öppnas igen."), beskrivning: "Avsluta och stäng räkenskapsår" },
            CommandSpec { command: "uppratta_arsbokslut", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Nej("Årsbokslutet är räkenskapsinformation och måste bevaras."), beskrivning: "Upprätta och spara årsbokslut/årsredovisning för ett stängt år (med PDF, SHA-256 och ev. U1–U4)" },
            CommandSpec { command: "underteckna_arsbokslut", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Nej("Ett undertecknat årsbokslut är låst."), beskrivning: "Koppla undertecknat exemplar (underlag) till ett upprättat årsbokslut och lås det" },
            CommandSpec { command: "spara_systemdokumentation", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Nej("Systemdokumentationen måste bevaras. Spara en ny version i stället."), beskrivning: "Spara en ny låst version av systemdokumentationen (5 kap. 11 § BFL)" },
            CommandSpec { command: "bokfor_bokslutsfordringar", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Bokför obetalda kund- och leverantörsfakturor mot 1510/2440 på bokslutsdagen (kontantmetoden)" },
            CommandSpec { command: "satt_periodisering", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Ange vilken period en verifikationsrad gäller. Inget bokförs" },
            CommandSpec { command: "ta_bort_periodisering", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Ta bort perioden från en verifikationsrad" },
            CommandSpec { command: "bokfor_periodisering", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Bokför valda periodiseringar på bokslutsdagen, och återföringen om nästa år finns" },
            CommandSpec { command: "aterfor_periodisering", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Återför förra årets periodiseringar på årets första dag" },
            CommandSpec { command: "angra_periodisering", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Nej("Bokför periodiseringen igen."), beskrivning: "Ta ut en bokförd periodisering och dess återföring" },
            CommandSpec { command: "bokfor_momsperiod", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Bokför momsredovisning för period och lås perioden till slutdatum" },
            CommandSpec { command: "aterkalla_momsperiod", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Nej("Momsperioden är redan vänd i bokföringen. Bokför den igen i stället."), beskrivning: "Återkalla senaste momsperioden med vändande verifikation och lås upp perioden" },
            CommandSpec { command: "satt_ingaende_balans", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Kommando, beskrivning: "Ange ingående balans för företagets första räkenskapsår" },
            CommandSpec { command: "importera_sie4", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Nej("De importerade verifikationerna är bokförda. Rätta dem en och en."), beskrivning: "Importera verifikationer från SIE 4-fil" },
            CommandSpec { command: "foresla_verifikation", kravd_ratt: "forslag", stoder_dry_run: true, angra: Angra::Aterstall, beskrivning: "Lämna förslag på verifikation för mänskligt godkännande" },
            CommandSpec { command: "foresla_bokforing", kravd_ratt: "forslag", stoder_dry_run: true, angra: Angra::Nej("Den som lämnade förslaget kan ta tillbaka det med ta_tillbaka_forslag."), beskrivning: "Lämna ett kommando som förslag: bokfor_verifikation, bokfor_underlag, spara_underlag_uppgifter, komplettera_kvitto, bokfor_bankrad, koppla_bankrad, betala_kundfaktura, betala_leverantorsfaktura eller ratta_verifikation" },
            CommandSpec { command: "ta_tillbaka_forslag", kravd_ratt: "forslag", stoder_dry_run: false, angra: Angra::Nej("Lämna ett nytt förslag i stället."), beskrivning: "Ta tillbaka ett eget väntande förslag" },
            CommandSpec { command: "godkann_forslag", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Rattelse, beskrivning: "Godkänn och bokför ett väntande förslag" },
            CommandSpec { command: "avsla_forslag", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Avslå ett väntande förslag" },
            CommandSpec { command: "ab_bokfor_bolagsskatt", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Bokför beräknad bolagsskatt (8910/2512)" },
            CommandSpec { command: "ab_ta_bort_bolagsskatt", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Nej("Bokför bolagsskatten igen."), beskrivning: "Vänd årets bolagsskatt, så att den kan räknas om" },
            CommandSpec { command: "ab_spara_skattejusteringar", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Spara skattemässiga justeringar och tidigare underskott (INK2S)" },
            CommandSpec { command: "ab_spara_ink2_uppgifter", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Spara uppgifter i INK2 som inte går att räkna ur bokföringen, till exempel fastighetsavgift. Går även när året är avslutat" },
            CommandSpec { command: "ab_spara_k2_uppgifter", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Spara texter, noter, resultatdisposition och underskrifter till årsredovisningen (K2). Ersätter det som är sparat" },
            CommandSpec { command: "ab_spara_genomgang", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Spara att bokslutet är genomgånget, med vem och när" },
            CommandSpec { command: "spara_egen_anstalld", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Nej("Lön och födelsedatum döljs i loggen. Ändra uppgifterna direkt under Lön."), beskrivning: "Spara uppgifter för den enda anställda i ett aktiebolag" },
            CommandSpec { command: "bokfor_egen_lon", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Bokför månadens egen lön och arbetsgivaravgifter i ett aktiebolag" },
            CommandSpec { command: "bokfor_loneskatt", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "För över månadens personalskatt (2710) och arbetsgivaravgifter (2731) till skattekontot (1630)" },
            CommandSpec { command: "ab_bokfor_periodiseringsfond", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Bokför avsättning till periodiseringsfond (8811/2120–2129)" },
            CommandSpec { command: "ab_aterfor_periodiseringsfond", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Återför periodiseringsfond till beskattning (2110–2129/8819)" },
            CommandSpec { command: "ab_bokfor_vinstdisposition", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Bokför årsstämmans vinstdisposition och utdelning (2098/2091/2898)" },
            CommandSpec { command: "ab_bokfor_agarskuld", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Rattelse, beskrivning: "Bokför utlägg, ägarlån eller återbetalning på 2893" },
            CommandSpec { command: "ab_avrakna_fskatt", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Rattelse, beskrivning: "Avräkna betald F-skatt (2518) mot beräknad skatt (2512) till 1640/2510" },
            CommandSpec { command: "lagg_till_delagare", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Lägg till delägare i handelsbolag eller kommanditbolag" },
            CommandSpec { command: "uppdatera_delagare", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Ändra en delägares uppgifter eller andel" },
            CommandSpec { command: "ta_bort_delagare", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Ta bort en delägare som aldrig har använts" },
            CommandSpec { command: "bekrafta_resultatfordelning", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Bekräfta hur årets resultat fördelas mellan delägarna" },
            CommandSpec { command: "registrera_webhook", kravd_ratt: "admin", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Registrera HMAC-signerad webhook" },
            CommandSpec { command: "registrera_extern_modul", kravd_ratt: "admin", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Registrera extern modul för UI-upptäckt" },
            CommandSpec { command: "aktivera_plugin", kravd_ratt: "admin", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Aktivera ett installerat plugin för företaget med godkända rättigheter" },
            CommandSpec { command: "stang_av_plugin", kravd_ratt: "admin", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Stäng av ett aktiverat plugin för företaget" },
            CommandSpec { command: "skapa_konteringsmall", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Skapa en konteringsmall för återkommande verifikationer" },
            CommandSpec { command: "uppdatera_konteringsmall", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Ändra en sparad konteringsmall" },
            CommandSpec { command: "ta_bort_konteringsmall", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Ta bort en sparad konteringsmall" },
            CommandSpec { command: "spara_verifikation_som_mall", kravd_ratt: "skriv", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Spara en befintlig verifikation som konteringsmall" },
            CommandSpec { command: "valj_ai_leverantor", kravd_ratt: "admin", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Välj AI-leverantör (ollama, strata, claude, codex, agy) och modell för företaget" },
            CommandSpec { command: "uppdatera_foretag", kravd_ratt: "admin", stoder_dry_run: false, angra: Angra::Kommando, beskrivning: "Ändra företagets adress, betalningsuppgifter och övriga grunduppgifter" },
            CommandSpec { command: "byt_bokforingsmetod", kravd_ratt: "admin", stoder_dry_run: false, angra: Angra::Kommando, beskrivning: "Byt bokföringsmetod (kontant/faktura) om inget öppet räkenskapsår har verifikationer" },
            CommandSpec { command: "satt_nasta_nummer", kravd_ratt: "admin", stoder_dry_run: false, angra: Angra::Nej("Välj det gamla numret med satt_nasta_nummer."), beskrivning: "Välj nästa nummer för fakturor (innan den första är utfärdad), offerter eller följesedlar" },
            CommandSpec { command: "byt_bolagsform", kravd_ratt: "admin", stoder_dry_run: false, angra: Angra::Kommando, beskrivning: "Byt bolagsform (enskild/hb/kb/ab) innan något är bokfört" },
            CommandSpec { command: "satt_forsta_rakenskapsar", kravd_ratt: "admin", stoder_dry_run: false, angra: Angra::Nej("Välj det gamla räkenskapsåret med satt_forsta_rakenskapsar."), beskrivning: "Välj det första räkenskapsårets start och slut (högst 18 månader) innan något är bokfört" },
            CommandSpec { command: "andra_rakenskapsar_slut", kravd_ratt: "admin", stoder_dry_run: false, angra: Angra::Nej("Ändra slutdatumet tillbaka med andra_rakenskapsar_slut."), beskrivning: "Lägg om eller förkorta det senaste öppna räkenskapsåret (högst 18 månader, 3 kap. 3 § BFL)" },
            CommandSpec { command: "byt_momsperiod", kravd_ratt: "admin", stoder_dry_run: false, angra: Angra::Kommando, beskrivning: "Byt momsperiod (ar/kvartal/manad) om inget öppet år har låsta momsperioder" },
            CommandSpec { command: "spara_kontoval", kravd_ratt: "admin", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Lägg till ett eget konto eller ändra företagets namn, momskod eller aktiv-status på ett konto" },
            CommandSpec { command: "lagg_till_bankkonto", kravd_ratt: "admin", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Lägg till eller uppdatera ett bankkonto i 1900-serien" },
            CommandSpec { command: "ta_bort_bankkonto", kravd_ratt: "admin", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Ta bort ett bankkonto från företagets bankkontolista" },
            CommandSpec { command: "angra_handelse", kravd_ratt: "skriv", stoder_dry_run: true, angra: Angra::Aterstall, beskrivning: "Ångra en händelse som inte är bokförd, eller få förslag på rättelse (kräver samma behörighet som det som ångras)" },
            CommandSpec { command: "uppdatera_mall", kravd_ratt: "admin", stoder_dry_run: false, angra: Angra::Aterstall, beskrivning: "Ändra företagets faktura-, offert- och följesedelsmall" },
        ]
    }
}

/// Enhetligt svar från kommandokanalen.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandResponse {
    pub command: String,
    pub dry_run: bool,
    /// Kommandots rad i händelseloggen, till exempel för att ångra. Tomt om inget ändrades.
    #[serde(default)]
    pub handelse_id: Option<i64>,
    pub result: Value,
}

/// Tolkar varifrån en leverantörsfaktura betalas.
pub(crate) fn betalkalla(
    betalt_med: Option<&str>,
    bankkonto: Option<u16>,
    bankrad_id: Option<i64>,
    person_id: Option<i64>,
    delagare_id: Option<i64>,
) -> Result<betalning::Betalkalla> {
    match betalt_med {
        None | Some("foretag") if person_id.is_none() && delagare_id.is_none() => {
            Ok(betalning::Betalkalla::Bank { konto: bankkonto, bankrad_id })
        }
        None | Some("foretag") => {
            Err(Fel::regel("person_id och delagare_id gäller bara när fakturan är betald privat"))
        }
        Some("privat") if bankkonto.is_some() || bankrad_id.is_some() => {
            Err(Fel::regel("En privat betalning har inget bankkonto och ingen bankrad"))
        }
        Some("privat") => Ok(betalning::Betalkalla::Privat { person_id, delagare_id }),
        Some(annat) => {
            Err(Fel::regel(format!("Okänt betalsätt: {annat}. Välj foretag eller privat.")))
        }
    }
}

async fn hamta_ar(db: &Db, foretag_id: i64, ar_id: i64) -> Result<Rakenskapsar> {
    sqlx::query_as("SELECT * FROM rakenskapsar WHERE id = ? AND foretag_id = ?")
        .bind(ar_id)
        .bind(foretag_id)
        .fetch_optional(db.pool())
        .await?
        .ok_or_else(|| Fel::saknas("Räkenskapsåret finns inte"))
}

/// Den enda exekveringskanalen för alla skrivande kommandon i Grundbok.
///
/// Kör domänlogiken, publicerar domänhändelser till `moduler` (både inbyggda moduler och webhooks)
/// och returnerar ett typat `CommandResponse`.
pub async fn execute(
    db: &Db,
    moduler: &ModulRegistry,
    ctx: &ForetagCtx,
    cmd: Command,
    dry_run: bool,
) -> Result<CommandResponse> {
    execute_med_filer(db, None, moduler, ctx, cmd, dry_run).await
}

/// Som [`execute`], med fillagringen som krävs för kommandon som läser uppladdade filer.
pub async fn execute_med_filer(
    db: &Db,
    store: Option<&FileStore>,
    moduler: &ModulRegistry,
    ctx: &ForetagCtx,
    cmd: Command,
    dry_run: bool,
) -> Result<CommandResponse> {
    let cmd_name = cmd.namn().to_string();
    let stoder_dry_run = Command::katalog()
        .iter()
        .any(|k| k.command == cmd_name && k.stoder_dry_run);
    if dry_run && !stoder_dry_run {
        return Err(Fel::regel(format!("Provkörning stöds inte för {cmd_name}")));
    }
    // Allt kommandot sparar hör till samma rad i händelseloggen
    let ctx = &if dry_run { ctx.for_prov(cmd_name.as_str()) } else { ctx.for_kommando(cmd_name.as_str()) };
    match Box::pin(kor(db, store, moduler, ctx, cmd, dry_run)).await {
        Ok(result) => Ok(CommandResponse { command: cmd_name, dry_run, handelse_id: ctx.handelse_id(), result }),
        Err(fel) => {
            if !dry_run {
                let forsok = Forsok {
                    foretag_id: Some(ctx.id()),
                    actor: Some(&ctx.actor),
                    kommando: &cmd_name,
                    orsakad_av: ctx.handelse_id(),
                    ..Forsok::default()
                };
                handelselogg::misslyckades(db, forsok, &fel).await;
            }
            Err(fel)
        }
    }
}

/// Kör kommandot. Funktionen är stor, så anropen läggs på heapen med `Box::pin`. Annars räcker inte trådens
/// stack (2 MB) i en utvecklingsbyggd server.
async fn kor(
    db: &Db,
    store: Option<&FileStore>,
    moduler: &ModulRegistry,
    ctx: &ForetagCtx,
    cmd: Command,
    dry_run: bool,
) -> Result<Value> {
    let result: Value = match cmd {
        Command::BokforVerifikation { datum, text, motpart, hanvisning, kalla, rader, underlag_ids } => {
            let indata = NyVerifikation {
                datum,
                text,
                motpart,
                hanvisning,
                kalla,
                rader,
                rattar_id: None,
                i_last_period: false,
            };
            if dry_run {
                serde_json::to_value(Box::pin(tjanst::provkor(db, ctx, &indata)).await?)?
            } else {
                let ver = Box::pin(tjanst::bokfor_med_underlag(db, ctx, &indata, &underlag_ids)).await?;
                moduler
                    .publicera(
                        db,
                        ctx,
                        &DomanHandelse::VerifikationSkapad {
                            verifikation_id: ver.verifikation.id,
                            nr: ver.nr.clone(),
                        },
                    )
                    .await;
                serde_json::to_value(ver)?
            }
        }
        Command::KopplaUnderlag { verifikation_id, underlag_id } => {
            let kid = Box::pin(underlag::koppla_till_verifikation(db, ctx, verifikation_id, underlag_id)).await?;
            json!({ "koppling_id": kid, "verifikation_id": verifikation_id, "underlag_id": underlag_id })
        }
        Command::MakuleraKoppling { koppling_id, orsak } => {
            serde_json::to_value(Box::pin(underlag::makulera_koppling(db, ctx, koppling_id, &orsak)).await?)?
        }
        Command::LasAvUnderlag { underlag_id } => {
            let store = store.ok_or_else(|| Fel::regel("las_av_underlag kräver tillgång till fillagringen"))?;
            serde_json::to_value(Box::pin(avlasning::las_av(db, store, ctx, underlag_id)).await?)?
        }
        Command::SparaUnderlagUppgifter { underlag_id, uppgifter } => {
            serde_json::to_value(Box::pin(underlag::spara_uppgifter(db, ctx, underlag_id, &uppgifter)).await?)?
        }
        Command::MarkeraBilaga { underlag_id, beskrivning } => {
            serde_json::to_value(Box::pin(underlag::markera_bilaga(db, ctx, underlag_id, beskrivning.as_deref())).await?)?
        }
        Command::TaBortUnderlag { underlag_id } => {
            let store = store.ok_or_else(|| Fel::regel("ta_bort_underlag kräver tillgång till fillagringen"))?;
            Box::pin(underlag::ta_bort(db, store, ctx, underlag_id)).await?;
            json!({ "borttaget_underlag_id": underlag_id })
        }
        Command::KompletteraKvitto { underlag_id, verifikation_id, datum } => {
            if dry_run {
                serde_json::to_value(
                    Box::pin(underlag::provkor_komplettera(db, ctx, underlag_id, verifikation_id, datum)).await?,
                )?
            } else {
                let k = Box::pin(underlag::komplettera(db, ctx, underlag_id, verifikation_id, datum)).await?;
                if let Some(ver) = &k.ny {
                    moduler
                        .publicera(
                            db,
                            ctx,
                            &DomanHandelse::VerifikationSkapad {
                                verifikation_id: ver.verifikation.id,
                                nr: ver.nr.clone(),
                            },
                        )
                        .await;
                }
                serde_json::to_value(k)?
            }
        }
        Command::BokforUnderlag {
            underlag_id,
            datum,
            leverantor,
            text,
            kostnadskonto,
            total_ore,
            moms_ore,
            motkonto,
            bankrad_id,
            rader,
            betalt_med,
            person_id,
            delagare_id,
        } => {
            let k = underlag::KvittoBokforing {
                datum,
                leverantor,
                text,
                kostnadskonto,
                total_ore,
                moms_ore,
                motkonto,
                bankrad_id,
                rader,
                betalt_med,
                person_id,
                delagare_id,
            };
            if dry_run {
                serde_json::to_value(
                    Box::pin(underlag::provkor_bokfor_kvitto(db, ctx, underlag_id, &k))
                    .await?,
                )?
            } else {
                let ver = Box::pin(underlag::bokfor_kvitto(db, ctx, underlag_id, &k))
                .await?;
                moduler
                    .publicera(
                        db,
                        ctx,
                        &DomanHandelse::VerifikationSkapad {
                            verifikation_id: ver.verifikation.id,
                            nr: ver.nr.clone(),
                        },
                    )
                    .await;
                serde_json::to_value(ver)?
            }
        }
        Command::RattaVerifikation { verifikation_id, datum, nya_rader, text } => {
            if dry_run {
                let (vandning, ny) = Box::pin(tjanst::provkor_ratta(db, ctx, verifikation_id, datum, nya_rader, text)).await?;
                json!({ "vandning": vandning, "ny": ny })
            } else {
                let (vandning, ny) = Box::pin(tjanst::ratta(db, ctx, verifikation_id, datum, nya_rader, text)).await?;
                json!({ "vandning": vandning, "ny": ny })
            }
        }
        Command::SkapaKund {
            namn,
            adress,
            ort,
            orgnr,
            postnr,
            epost,
            land,
            momsregnr,
            referens,
        } => {
            let k = Box::pin(faktura::skapa_kund(db, ctx, &namn, &adress, &ort, &orgnr)).await?;
            let k = if !postnr.is_empty()
                || !epost.is_empty()
                || !land.is_empty()
                || !momsregnr.is_empty()
                || !referens.is_empty()
            {
                faktura::uppdatera_kund(
                    db,
                    ctx,
                    k.id,
                    &faktura::UppdateraKund {
                        postnr: (!postnr.is_empty()).then_some(postnr),
                        epost: (!epost.is_empty()).then_some(epost),
                        land: (!land.is_empty()).then_some(land),
                        momsregnr: (!momsregnr.is_empty()).then_some(momsregnr),
                        referens: (!referens.is_empty()).then_some(referens),
                        ..Default::default()
                    },
                )
                .await?
            } else {
                k
            };
            serde_json::to_value(k)?
        }
        Command::UppdateraKund { kund_id, andring } => {
            serde_json::to_value(Box::pin(faktura::uppdatera_kund(db, ctx, kund_id, &andring)).await?)?
        }
        Command::ImporteraKunder { kunder } => {
            serde_json::to_value(Box::pin(kundfil::importera(db, ctx, &kunder)).await?)?
        }
        Command::SkapaFakturaUtkast { kund_id, betalningsvillkor, rader, texter } => {
            let f = Box::pin(faktura::skapa_utkast_med_texter(db, ctx, kund_id, betalningsvillkor, &rader, &texter)).await?;
            serde_json::to_value(f)?
        }
        Command::UppdateraFakturaUtkast { faktura_id, andring } => {
            serde_json::to_value(Box::pin(faktura::uppdatera_utkast(db, ctx, faktura_id, &andring)).await?)?
        }
        Command::TaBortFakturaUtkast { faktura_id } => {
            Box::pin(faktura::ta_bort_utkast(db, ctx, faktura_id)).await?;
            json!({ "borttagen": faktura_id })
        }
        Command::UtfardaFaktura { faktura_id, datum } => {
            let u = Box::pin(faktura::utfarda_med_verifikation(db, ctx, faktura_id, datum)).await?;
            Box::pin(fakturasvar(db, ctx, moduler, u, datum, dry_run)).await?
        }
        Command::KrediteraFaktura { faktura_id, datum, rader, meddelande } => {
            let u =
                Box::pin(faktura::kreditera_med_verifikation(db, ctx, faktura_id, datum, rader.as_deref(), &meddelande)).await?;
            Box::pin(fakturasvar(db, ctx, moduler, u, datum, dry_run)).await?
        }
        Command::BetalaKundfaktura { faktura_id, datum, belopp, bankkonto, bankrad_id, slutbetalning } => {
            let ver = betalning::betala_kundfaktura(
                db,
                ctx,
                faktura_id,
                datum,
                belopp,
                bankkonto,
                bankrad_id,
                slutbetalning,
            )
            .await?;
            Box::pin(verifikationssvar(db, ctx, ver, datum, dry_run)).await?
        }
        Command::BokforKundforlust { faktura_id, datum, belopp, anledning } => {
            let ver = Box::pin(betalning::bokfor_kundforlust(db, ctx, faktura_id, datum, belopp, &anledning)).await?;
            Box::pin(verifikationssvar(db, ctx, ver, datum, dry_run)).await?
        }
        Command::BetalaLeverantorsfaktura {
            underlag_id,
            datum,
            belopp,
            bankkonto,
            bankrad_id,
            slutbetalning,
            kostnadskonto,
            betalt_med,
            person_id,
            delagare_id,
        } => {
            let kalla = betalkalla(betalt_med.as_deref(), bankkonto, bankrad_id, person_id, delagare_id)?;
            let ver = betalning::betala_leverantorsfaktura_fran(
                db,
                ctx,
                underlag_id,
                datum,
                belopp,
                kalla,
                slutbetalning,
                kostnadskonto,
            )
            .await?;
            Box::pin(verifikationssvar(db, ctx, ver, datum, dry_run)).await?
        }
        Command::SkapaDokument { slag, kund_id, datum, giltig_dagar, rader, texter } => {
            let ny = dokument::NyttDokument { slag, kund_id, datum: Some(datum), giltig_till: None, rader, texter };
            let dok = Box::pin(dokument::skapa_numrerat(db, ctx, &ny, datum, giltig_dagar)).await?;
            let rader = ny.rader.into_iter().map(|r| HandelseArtikelRad {
                extern_artikel_ref: r.extern_artikel_ref,
                stock_location: String::new(),
                antal_tusendelar: r.antal_tusendelar,
            });
            Box::pin(publicera_dokument(db, moduler, ctx, &dok, rader.collect())).await;
            serde_json::to_value(dok)?
        }
        Command::SkapaDokumentUtkast { dokument } => {
            serde_json::to_value(Box::pin(dokument::skapa_utkast(db, ctx, &dokument)).await?)?
        }
        Command::UppdateraDokumentUtkast { dokument_id, andring } => {
            serde_json::to_value(Box::pin(dokument::uppdatera_utkast(db, ctx, dokument_id, &andring)).await?)?
        }
        Command::TaBortDokumentUtkast { dokument_id } => {
            Box::pin(dokument::ta_bort_utkast(db, ctx, dokument_id)).await?;
            json!({ "borttaget_dokument_id": dokument_id })
        }
        Command::UtfardaDokument { dokument_id, datum } => {
            let (dok, rader) = Box::pin(dokument::utfarda(db, ctx, dokument_id, datum)).await?;
            let rader = rader.into_iter().map(|r| HandelseArtikelRad {
                extern_artikel_ref: r.extern_artikel_ref,
                stock_location: r.stock_location,
                antal_tusendelar: r.antal_tusendelar,
            });
            Box::pin(publicera_dokument(db, moduler, ctx, &dok, rader.collect())).await;
            serde_json::to_value(dok)?
        }
        Command::SvaraPaOffert { dokument_id, svar } => {
            serde_json::to_value(Box::pin(dokument::svara_pa_offert(db, ctx, dokument_id, &svar)).await?)?
        }
        Command::KopieraDokument { dokument_id } => {
            serde_json::to_value(Box::pin(dokument::kopiera(db, ctx, dokument_id)).await?)?
        }
        Command::GorFoljesedel { dokument_id, faktura_id } => {
            let kalla = match (dokument_id, faktura_id) {
                (Some(id), None) => dokument::Kalla::Offert(id),
                (None, Some(id)) => dokument::Kalla::Faktura(id),
                _ => return Err(Fel::regel("Ange antingen dokument_id eller faktura_id")),
            };
            serde_json::to_value(Box::pin(dokument::gor_foljesedel(db, ctx, kalla)).await?)?
        }
        Command::GorFakturaAvDokument { dokument_id, betalningsvillkor } => {
            serde_json::to_value(Box::pin(dokument::till_faktura(db, ctx, dokument_id, betalningsvillkor)).await?)?
        }
        Command::BokforBankrad { bankrad_id, motkonto, text, motpart } => {
            let ver = Box::pin(bank::bokfor_bankrad(db, ctx, bankrad_id, motkonto, text.as_deref(), &motpart)).await?;
            let datum = NaiveDate::parse_from_str(&ver.verifikation.datum, "%Y-%m-%d")
                .map_err(|_| Fel::regel("Ogiltigt verifikationsdatum"))?;
            Box::pin(verifikationssvar(db, ctx, ver, datum, dry_run)).await?
        }
        Command::KopplaBankrad { bankrad_id, verifikation_id } => {
            serde_json::to_value(Box::pin(bank::koppla_bankrad(db, ctx, bankrad_id, verifikation_id)).await?)?
        }
        Command::IgnoreraBankrad { bankrad_id } => {
            serde_json::to_value(Box::pin(bank::ignorera_bankrad(db, ctx, bankrad_id)).await?)?
        }
        Command::AterstallBankrad { bankrad_id } => {
            serde_json::to_value(Box::pin(bank::aterstall_bankrad(db, ctx, bankrad_id)).await?)?
        }
        Command::MarkeraPrivatUttag { bankrad_id, privat } => {
            Box::pin(bank::markera_privat_uttag(db, ctx, bankrad_id, privat)).await?;
            json!({ "bankrad_id": bankrad_id, "privat_uttag": privat })
        }
        Command::BokforEgetUttag { uttag } => {
            if dry_run {
                serde_json::to_value(Box::pin(delagare::provkor_eget_uttag(db, ctx, &uttag)).await?)?
            } else {
                let ver = Box::pin(delagare::bokfor_eget_uttag(db, ctx, &uttag)).await?;
                Box::pin(versvar(db, ctx, ver, false)).await?
            }
        }
        Command::AngraBankimport { import_id } => {
            let antal = Box::pin(bank::angra_bankimport(db, ctx, import_id)).await?;
            json!({ "import_id": import_id, "borttagna_rader": antal })
        }
        Command::SkapaBankregel { innehaller, riktning, konto, namn, motpart, ore } => {
            serde_json::to_value(
                Box::pin(bank::skapa_regel(db, ctx, &innehaller, &riktning, konto, &namn, &motpart, ore)).await?,
            )?
        }
        Command::AndraBankregel { regel_id, innehaller, riktning, konto, namn, motpart, ore } => {
            serde_json::to_value(
                Box::pin(bank::andra_regel(db, ctx, regel_id, &innehaller, &riktning, konto, &namn, &motpart, ore)).await?,
            )?
        }
        Command::TaBortBankregel { regel_id } => {
            Box::pin(bank::ta_bort_regel(db, ctx, regel_id)).await?;
            json!({ "borttagen": regel_id })
        }
        Command::SkapaAvstamning { ar_id, konto, datum, bank_ore, bokfort_ore, forklaring } => {
            serde_json::to_value(
                Box::pin(bank::skapa_avstamning(db, ctx, ar_id, konto, datum, bank_ore, bokfort_ore, &forklaring)).await?,
            )?
        }
        Command::SkapaInventarie {
            namn,
            konto,
            anskaffad,
            anskaffning_ore,
            anvandningstid,
            anteckning,
            avskrivet_ore,
            underlag_id,
        } => {
            serde_json::to_value(
                Box::pin(inventarier::skapa_inventarie_med_underlag(
                    db,
                    ctx,
                    &namn,
                    konto,
                    anskaffad,
                    anskaffning_ore,
                    anvandningstid,
                    &anteckning,
                    avskrivet_ore,
                    underlag_id,
                ))
                .await?,
            )?
        }
        Command::UppdateraInventarie { inventarie_id, andring } => {
            serde_json::to_value(Box::pin(inventarier::uppdatera_inventarie(db, ctx, inventarie_id, &andring)).await?)?
        }
        Command::TaBortInventarie { inventarie_id } => {
            Box::pin(inventarier::ta_bort_inventarie(db, ctx, inventarie_id)).await?;
            json!({ "borttaget_inventarie_id": inventarie_id })
        }
        Command::ValjUtanAvskrivning { ar_id, utan } => {
            serde_json::to_value(Box::pin(inventarier::valj_utan_avskrivning(db, ctx, ar_id, utan)).await?)?
        }
        Command::AngraAvskrivning { ar_id } => {
            let ver = Box::pin(inventarier::angra_avskrivning(db, ctx, ar_id)).await?;
            Box::pin(versvar(db, ctx, ver, dry_run)).await?
        }
        Command::AvyttraInventarie { inventarie_id, avyttring } => {
            if dry_run {
                serde_json::to_value(Box::pin(inventarier::provkor_avyttra(db, ctx, inventarie_id, &avyttring)).await?)?
            } else {
                let (inv, ver) = Box::pin(inventarier::avyttra(db, ctx, inventarie_id, &avyttring)).await?;
                json!({ "inventarie": inv, "verifikation": ver })
            }
        }
        Command::AngraAvyttring { inventarie_id } => {
            serde_json::to_value(Box::pin(inventarier::angra_avyttring(db, ctx, inventarie_id)).await?)?
        }
        Command::BokforAvskrivningEf { ar_id, metod, manader } => {
            let ar = Box::pin(hamta_ar(db, ctx.id(), ar_id)).await?;
            let ver = Box::pin(inventarier::bokfor_avskrivning(db, ctx, &ar, &metod, manader)).await?;
            Box::pin(versvar(db, ctx, ver, dry_run)).await?
        }
        Command::BokforAvskrivningPlanenlig { ar_id, med_overavskrivning } => {
            let ar = Box::pin(hamta_ar(db, ctx.id(), ar_id)).await?;
            let ver = Box::pin(planenlig::bokfor_ar(db, ctx, &ar, med_overavskrivning)).await?;
            Box::pin(versvar(db, ctx, ver, dry_run)).await?
        }
        Command::Arsavslut { ar_id } => {
            // Utan resultat stängs året utan verifikation
            match Box::pin(bokslut::arsavslut(db, ctx, ar_id)).await? {
                Some(ver) => Box::pin(versvar(db, ctx, ver, dry_run)).await?,
                None => Value::Null,
            }
        }
        Command::UpprattaArsbokslut { ar_id, upplysningar, medelantal_anstallda } => {
            let store = store.ok_or_else(|| Fel::regel("uppratta_arsbokslut kräver tillgång till fillagringen"))?;
            let ar = Box::pin(hamta_ar(db, ctx.id(), ar_id)).await?;
            serde_json::to_value(
                Box::pin(crate::arsbokslut::uppratta_med_anstallda(
                    db,
                    store,
                    ctx,
                    &ar,
                    upplysningar.as_ref(),
                    medelantal_anstallda,
                ))
                .await?,
            )?
        }
        Command::UndertecknaArsbokslut { arsbokslut_id, underlag_id } => {
            serde_json::to_value(
                Box::pin(crate::arsbokslut::koppla_undertecknat(db, ctx, arsbokslut_id, underlag_id)).await?,
            )?
        }
        Command::SparaSystemdokumentation { text } => {
            serde_json::to_value(Box::pin(bokslut::spara_dokumentation(db, ctx, &text)).await?)?
        }
        Command::SattPeriodisering { rad_id, fran, tom } => {
            serde_json::to_value(Box::pin(periodisering::satt(db, ctx, rad_id, fran, tom)).await?)?
        }
        Command::TaBortPeriodisering { periodisering_id } => {
            Box::pin(periodisering::ta_bort(db, ctx, periodisering_id)).await?;
            serde_json::json!({ "periodisering_id": periodisering_id })
        }
        Command::BokforPeriodisering { ar_id, poster } => {
            if dry_run {
                serde_json::to_value(Box::pin(periodisering::provkor_bokfor(db, ctx, ar_id, &poster)).await?)?
            } else {
                serde_json::to_value(Box::pin(periodisering::bokfor(db, ctx, ar_id, &poster)).await?)?
            }
        }
        Command::AterforPeriodisering { ar_id } => {
            if dry_run {
                serde_json::to_value(Box::pin(periodisering::provkor_aterfor(db, ctx, ar_id)).await?)?
            } else {
                serde_json::to_value(Box::pin(periodisering::aterfor(db, ctx, ar_id)).await?)?
            }
        }
        Command::AngraPeriodisering { bokning_id } => {
            if dry_run {
                serde_json::to_value(Box::pin(periodisering::provkor_angra(db, ctx, bokning_id)).await?)?
            } else {
                serde_json::to_value(Box::pin(periodisering::angra(db, ctx, bokning_id)).await?)?
            }
        }
        Command::BokforBokslutsfordringar { ar_id } => {
            if dry_run {
                serde_json::to_value(Box::pin(bokslut::provkor_bokslutsfordringar(db, ctx, ar_id)).await?)?
            } else {
                serde_json::to_value(Box::pin(bokslut::bokfor_bokslutsfordringar(db, ctx, ar_id)).await?)?
            }
        }
        Command::BokforMomsperiod { start, slut } => {
            if dry_run {
                serde_json::to_value(Box::pin(moms::provkor_bokfor(db, ctx, start, slut)).await?)?
            } else {
                serde_json::to_value(Box::pin(moms::bokfor_period(db, ctx, start, slut)).await?)?
            }
        }
        Command::AterkallaMomsperiod { momsperiod_id, datum } => {
            if dry_run {
                serde_json::to_value(Box::pin(moms::provkor_aterkalla(db, ctx, momsperiod_id, datum)).await?)?
            } else {
                serde_json::to_value(Box::pin(moms::aterkalla_period(db, ctx, momsperiod_id, datum)).await?)?
            }
        }
        Command::SattIngaendeBalans { ar_id, rader } => {
            let poster: Vec<(u16, Ore)> = rader.into_iter().map(|r| (r.konto, r.ore)).collect();
            if dry_run {
                serde_json::to_value(Box::pin(foretag::provkor_ingaende_balans(db, ctx, ar_id, &poster)).await?)?
            } else {
                serde_json::to_value(Box::pin(foretag::satt_ingaende_balans(db, ctx, ar_id, &poster)).await?)?
            }
        }
        Command::ImporteraSie4 { innehall } => {
            if dry_run {
                serde_json::to_value(Box::pin(sie::granska_import(db, ctx, &innehall)).await?)?
            } else {
                let antal = Box::pin(sie::importera(db, ctx, &innehall)).await?;
                json!({ "importerade": antal })
            }
        }
        Command::ForeslaVerifikation { motivering, datum, text, motpart, hanvisning, kalla, rader } => {
            let indata = NyVerifikation {
                datum,
                text,
                motpart,
                hanvisning,
                kalla,
                rader,
                rattar_id: None,
                i_last_period: false,
            };
            if dry_run {
                serde_json::to_value(Box::pin(tjanst::provkor(db, ctx, &indata)).await?)?
            } else {
                serde_json::to_value(Box::pin(forslag::foresla_ny_verifikation(db, ctx, &indata, &motivering)).await?)?
            }
        }
        Command::ForeslaBokforing { motivering, kommando } => {
            if dry_run {
                serde_json::to_value(Box::pin(forslag::provkor(db, ctx, *kommando)).await?)?
            } else {
                serde_json::to_value(Box::pin(forslag::foresla(db, ctx, *kommando, &motivering)).await?)?
            }
        }
        Command::TaTillbakaForslag { forslag_id } => {
            serde_json::to_value(Box::pin(forslag::ta_tillbaka(db, ctx, forslag_id)).await?)?
        }
        Command::GodkannForslag { forslag_id, svar } => {
            let g = Box::pin(forslag::godkann(db, ctx, forslag_id, &svar)).await?;
            for ver in &g.verifikationer {
                let handelse =
                    DomanHandelse::VerifikationSkapad { verifikation_id: ver.verifikation.id, nr: ver.nr.clone() };
                moduler.publicera(db, ctx, &handelse).await;
            }
            serde_json::to_value(g)?
        }
        Command::AvslaForslag { forslag_id, svar } => {
            Box::pin(forslag::avsla(db, ctx, forslag_id, &svar)).await?;
            json!({ "status": "avslaget" })
        }
        Command::AbBokforBolagsskatt { ar_id, skatt } => {
            let ar = Box::pin(hamta_ar(db, ctx.id(), ar_id)).await?;
            let ver = Box::pin(ab::bokfor_bolagsskatt(db, ctx, &ar, skatt)).await?;
            Box::pin(versvar(db, ctx, ver, dry_run)).await?
        }
        Command::AbTaBortBolagsskatt { ar_id } => {
            let mut vandningar = Vec::new();
            for ver in Box::pin(ab_bokslut::ta_bort_bolagsskatt(db, ctx, ar_id)).await? {
                vandningar.push(Box::pin(versvar(db, ctx, ver, dry_run)).await?);
            }
            json!({ "vandningar": vandningar })
        }
        Command::AbSparaSkattejusteringar { ar_id, justeringar } => {
            serde_json::to_value(Box::pin(ab_bokslut::spara_justeringar(db, ctx, ar_id, &justeringar)).await?)?
        }
        Command::AbSparaInk2Uppgifter { ar_id, uppgifter } => {
            serde_json::to_value(Box::pin(crate::ink2_blankett::spara(db, ctx, ar_id, &uppgifter)).await?)?
        }
        Command::AbSparaK2Uppgifter { ar_id, uppgifter } => {
            serde_json::to_value(Box::pin(crate::k2_ab::spara(db, ctx, ar_id, &uppgifter)).await?)?
        }
        Command::AbSparaGenomgang { ar_id, klara } => {
            serde_json::to_value(Box::pin(ab_bokslut::spara_genomgang(db, ctx, ar_id, &klara)).await?)?
        }
        Command::SparaEgenAnstalld { uppgifter } => {
            serde_json::to_value(Box::pin(egen_lon::spara_anstalld(db, ctx, &uppgifter)).await?)?
        }
        Command::BokforEgenLon { lon } => {
            if dry_run {
                serde_json::to_value(Box::pin(egen_lon::provkor_egen_lon(db, ctx, &lon)).await?)?
            } else {
                let (post, ver) = Box::pin(egen_lon::bokfor_egen_lon(db, ctx, &lon)).await?;
                json!({ "utbetalning": post, "verifikation": Box::pin(versvar(db, ctx, ver, false)).await? })
            }
        }
        Command::BokforLoneskatt { loneutbetalning_id, datum } => {
            if dry_run {
                serde_json::to_value(Box::pin(egen_lon::provkor_loneskatt(db, ctx, loneutbetalning_id, datum)).await?)?
            } else {
                let ver = Box::pin(egen_lon::bokfor_loneskatt(db, ctx, loneutbetalning_id, datum)).await?;
                Box::pin(versvar(db, ctx, ver, false)).await?
            }
        }
        Command::AbBokforPeriodiseringsfond { ar_id, belopp } => {
            let ar = Box::pin(hamta_ar(db, ctx.id(), ar_id)).await?;
            let ver = Box::pin(ab::bokfor_periodiseringsfond(db, ctx, &ar, belopp)).await?;
            Box::pin(versvar(db, ctx, ver, dry_run)).await?
        }
        Command::AbAterforPeriodiseringsfond { ar_id, belopp, konto } => {
            let ar = Box::pin(hamta_ar(db, ctx.id(), ar_id)).await?;
            let ver = Box::pin(ab::aterfor_periodiseringsfond(db, ctx, &ar, belopp, konto)).await?;
            Box::pin(versvar(db, ctx, ver, dry_run)).await?
        }
        Command::AbBokforVinstdisposition { stamma_datum, foregaende_resultat, utdelning, ordforande, justerare } => {
            let ver =
                Box::pin(ab::bokfor_vinstdisposition(db, ctx, stamma_datum, foregaende_resultat, utdelning, &ordforande, &justerare))
                    .await?;
            Box::pin(versvar(db, ctx, ver, dry_run)).await?
        }
        Command::AbBokforAgarskuld { datum, person_id, namn, slag, motkonto, belopp, text } => {
            let (ver, post) = Box::pin(ab::bokfor_agarskuld(db, ctx, datum, person_id, &namn, &slag, motkonto, belopp, &text)).await?;
            json!({ "verifikation": ver, "agarskuld": post })
        }
        Command::AbAvraknaFskatt { ar_id } => {
            let ar = Box::pin(hamta_ar(db, ctx.id(), ar_id)).await?;
            let ver = Box::pin(ab::avrakna_fskatt(db, ctx, &ar)).await?;
            Box::pin(versvar(db, ctx, ver, dry_run)).await?
        }
        Command::LaggTillDelagare { plats, namn, slag, roll, insats_ore, nr, andel_t, andel_n } => {
            let d = if let Some(r) = roll {
                Box::pin(foretag::lagg_till_kb_delagare(db, ctx, plats, &namn, &slag, &r, insats_ore, &nr, andel_t, andel_n)).await?
            } else {
                Box::pin(foretag::lagg_till_delagare(db, ctx, plats, &namn, &slag, &nr, andel_t, andel_n)).await?
            };
            serde_json::to_value(d)?
        }
        Command::UppdateraDelagare { delagare_id, andring } => {
            serde_json::to_value(Box::pin(delagare::uppdatera(db, ctx, delagare_id, &andring)).await?)?
        }
        Command::TaBortDelagare { delagare_id } => {
            Box::pin(delagare::ta_bort(db, ctx, delagare_id)).await?;
            json!({ "borttagen_delagare_id": delagare_id })
        }
        Command::BekraftaResultatfordelning { ar_id, delar } => {
            serde_json::to_value(Box::pin(delagare::bekrafta_fordelning(db, ctx, ar_id, delar.as_deref())).await?)?
        }
        Command::RegistreraWebhook { url, handelser, hemlighet } => {
            serde_json::to_value(Box::pin(webhooks::skapa(db, ctx, &url, &handelser, &hemlighet)).await?)?
        }
        Command::RegistreraExternModul { namn, version, beskrivning, bas_url } => {
            serde_json::to_value(
                Box::pin(modul::registrera_extern(db, ctx, &namn, &version, &beskrivning, &bas_url)).await?,
            )?
        }
        Command::ValjAiLeverantor { leverantor, modell, bas_url, api_nyckel, rensa_nyckel } => {
            Box::pin(ai_providers::spara_installning(
                db,
                ctx,
                &leverantor,
                &modell,
                bas_url.as_deref(),
                api_nyckel.as_deref(),
                rensa_nyckel,
            ))
            .await?;
            json!({ "leverantor": ai_providers::normalisera_leverantor(&leverantor), "modell": modell.trim() })
        }
        Command::AngraHandelse { handelse_id } => Box::pin(angra::angra(db, ctx, handelse_id, dry_run)).await?,
        Command::UppdateraForetag { andring } => {
            serde_json::to_value(Box::pin(foretag::uppdatera_foretag(db, ctx, &andring)).await?)?
        }
        Command::BytBokforingsmetod { metod } => {
            let m = crate::types::Metod::parse(&metod)?;
            serde_json::to_value(Box::pin(foretag::byt_bokforingsmetod(db, ctx, m)).await?)?
        }
        Command::BytMomsperiod { momsperiod } => {
            serde_json::to_value(Box::pin(foretag::byt_momsperiod(db, ctx, &momsperiod)).await?)?
        }
        Command::BytBolagsform { form } => {
            let form = crate::types::Bolagsform::parse(&form)?;
            serde_json::to_value(Box::pin(foretag::byt_bolagsform(db, ctx, form)).await?)?
        }
        Command::SattForstaRakenskapsar { start, slut } => {
            serde_json::to_value(Box::pin(foretag::satt_forsta_rakenskapsar(db, ctx, start, slut)).await?)?
        }
        Command::AndraRakenskapsarSlut { ar_id, slut, avveckling } => {
            serde_json::to_value(Box::pin(foretag::andra_rakenskapsar_slut(db, ctx, ar_id, slut, avveckling)).await?)?
        }
        Command::SattNastaNummer { slag, nummer } => {
            serde_json::to_value(Box::pin(foretag::satt_nasta_nummer(db, ctx, &slag, nummer)).await?)?
        }
        Command::SparaKontoval { konto, namn, kategori, momskod, aktiv } => {
            serde_json::to_value(
                foretag::spara_kontoval(
                    db,
                    ctx,
                    konto,
                    &namn,
                    kategori.as_deref(),
                    momskod.as_deref(),
                    aktiv,
                )
                .await?,
            )?
        }
        Command::LaggTillBankkonto { konto, kontonr } => {
            serde_json::to_value(Box::pin(foretag::lagg_till_bankkonto(db, ctx, konto, &kontonr)).await?)?
        }
        Command::TaBortBankkonto { konto } => {
            Box::pin(foretag::ta_bort_bankkonto(db, ctx, konto)).await?;
            json!({ "borttagen": konto })
        }
        Command::UppdateraMall { andring } => {
            if let Some(store) = store {
                andring.tillampa(&Box::pin(foretag::hamta_mall(db, ctx.id())).await?)?;
                crate::mall::kontrollera_filer(store, &andring)?;
            }
            serde_json::to_value(Box::pin(foretag::uppdatera_mall(db, ctx, &andring)).await?)?
        }
        Command::AktiveraPlugin { namn, version, titel, ratter } => {
            serde_json::to_value(
                Box::pin(modul::aktivera_plugin(db, ctx, &namn, &version, &titel, &ratter)).await?,
            )?
        }
        Command::StangAvPlugin { namn } => {
            serde_json::to_value(Box::pin(modul::stang_av_plugin(db, ctx, &namn)).await?)?
        }
        Command::SkapaKonteringsmall { namn, text, motpart, rader } => {
            serde_json::to_value(
                Box::pin(crate::konteringsmall::skapa(db, ctx, &namn, &text, &motpart, &rader)).await?,
            )?
        }
        Command::UppdateraKonteringsmall { mall_id, namn, text, motpart, rader } => {
            serde_json::to_value(
                Box::pin(crate::konteringsmall::uppdatera(db, ctx, mall_id, &namn, &text, &motpart, &rader)).await?,
            )?
        }
        Command::TaBortKonteringsmall { mall_id } => {
            Box::pin(crate::konteringsmall::ta_bort(db, ctx, mall_id)).await?;
            json!({ "borttagen": mall_id })
        }
        Command::SparaVerifikationSomMall { verifikation_id, namn, som_andelar } => {
            serde_json::to_value(
                Box::pin(crate::konteringsmall::spara_verifikation_som_mall(db, ctx, verifikation_id, &namn, som_andelar)).await?,
            )?
        }
    };

    Ok(result)
}

/// Den bokförda verifikationen, eller vid en provkörning hur den skulle bli.
async fn verifikationssvar(
    db: &Db,
    ctx: &ForetagCtx,
    ver: VerifikationMedRader,
    datum: NaiveDate,
    dry_run: bool,
) -> Result<Value> {
    if !dry_run {
        return Ok(serde_json::to_value(ver)?);
    }
    let konton = foretag::alla_konton(db, ctx.id()).await?;
    Ok(serde_json::to_value(ProvkorResultat::fran(datum, ver, &konton))?)
}

/// Som [`verifikationssvar`], när motorn själv har valt datumet.
async fn versvar(db: &Db, ctx: &ForetagCtx, ver: VerifikationMedRader, dry_run: bool) -> Result<Value> {
    let datum = NaiveDate::parse_from_str(&ver.verifikation.datum, "%Y-%m-%d")
        .map_err(|_| Fel::regel("Ogiltigt verifikationsdatum"))?;
    verifikationssvar(db, ctx, ver, datum, dry_run).await
}

/// Meddelar modulerna och ger fakturan. Vid en provkörning ges i stället fakturan, summorna och hur den bokförs.
async fn fakturasvar(
    db: &Db,
    ctx: &ForetagCtx,
    moduler: &ModulRegistry,
    u: faktura::Utfardad,
    datum: NaiveDate,
    dry_run: bool,
) -> Result<Value> {
    if dry_run {
        let summor = faktura::fakturasummor(&u.rader);
        let verifikation = match u.verifikation {
            Some(ver) => Some(verifikationssvar(db, ctx, ver, datum, true).await?),
            None => None,
        };
        return Ok(json!({ "faktura": u.faktura, "rader": u.rader, "summor": summor, "verifikation": verifikation }));
    }
    let handelse = DomanHandelse::FakturaUtfardad {
        faktura_id: u.faktura.id,
        nummer: u.faktura.nummer.unwrap_or(0),
        kredit: u.faktura.krediterar_id.is_some(),
        rader: u
            .rader
            .into_iter()
            .map(|r| HandelseArtikelRad {
                extern_artikel_ref: r.extern_artikel_ref,
                stock_location: r.stock_location,
                antal_tusendelar: r.antal_tusendelar,
            })
            .collect(),
    };
    moduler.publicera(db, ctx, &handelse).await;
    Ok(serde_json::to_value(u.faktura)?)
}

async fn publicera_dokument(
    db: &Db,
    moduler: &ModulRegistry,
    ctx: &ForetagCtx,
    dok: &dokument::Dokument,
    rader: Vec<HandelseArtikelRad>,
) {
    let handelse = DomanHandelse::DokumentUtfardat {
        dokument_id: dok.id,
        slag: dok.slag.clone(),
        nummer: dok.nummer.unwrap_or(0),
        rader,
    };
    moduler.publicera(db, ctx, &handelse).await;
}
