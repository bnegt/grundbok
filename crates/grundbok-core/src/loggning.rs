//! Ändringsloggen skrivs av databasen själv, så att ingen ändring kan glömmas.
//!
//! För varje tabell skapas triggers som sparar en rad i `andring` när en rad läggs till, ändras
//! eller tas bort. Raden hör till händelsen i `pagaende_handelse`, som [`crate::SkrivTx`] sätter.
//! Saknas den stoppas ändringen. Triggrarna byggs ur schemat och skapas om när det ändras.

use sqlx::{Connection, SqliteConnection};

use crate::types::{Fel, Result};

/// Vad en ändring rör. Styr om den kan ångras och hur länge de gamla värdena sparas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Klass {
    /// Bokförda och låsta poster. Rättas, men ångras inte.
    Bokfort,
    /// Styr hur poster bokförs och hör till behandlingshistoriken. Kan ångras, men loggen rensas aldrig.
    Regler,
    /// Övrigt. Kan ångras, och gamla värden rensas efter en tid.
    Fritt,
}

impl Klass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bokfort => "bokfort",
            Self::Regler => "regler",
            Self::Fritt => "fritt",
        }
    }
}

/// En tabell vars ändringar loggas.
#[derive(Debug, Clone, Copy)]
pub struct LoggTabell {
    pub tabell: &'static str,
    /// Namnet i `andring.slag`.
    pub slag: &'static str,
    pub klass: Klass,
    /// SQL-uttryck för `andring.namn`, där `{r}` är raden.
    pub namn: &'static str,
    /// Hemligheter. Loggen visar bara att de har ändrats.
    pub dolda: &'static [&'static str],
    /// Webbadresser som kan innehålla en nyckel. Bara servern loggas.
    pub adresser: &'static [&'static str],
    /// Långa värden som inte går att ångra. Bara längden loggas.
    pub stora: &'static [&'static str],
    /// Löpnummer, som bara räknas upp och aldrig ångras. Loggas inte.
    pub raknare: &'static [&'static str],
    /// Uppgifter om driften, som får ändras utan en händelse. Loggas inte.
    pub fria: &'static [&'static str],
    /// Nya rader loggas utan innehåll. För dem som det kan komma tusentals av i en import.
    /// Ändringar och borttagningar loggas som vanligt.
    pub kort: bool,
}

impl LoggTabell {
    pub const fn ny(tabell: &'static str, slag: &'static str, klass: Klass, namn: &'static str) -> Self {
        Self { tabell, slag, klass, namn, dolda: &[], adresser: &[], stora: &[], raknare: &[], fria: &[], kort: false }
    }
}

use Klass::{Bokfort, Fritt, Regler};

/// Tabeller som loggas. En ny tabell måste stå här eller i [`OLOGGADE`].
pub const TABELLER: &[LoggTabell] = &[
    LoggTabell::ny("agarskuld", "Agarskuld", Bokfort, "{r}.namn"),
    LoggTabell {
        dolda: &["api_nyckel"],
        adresser: &["bas_url"],
        ..LoggTabell::ny("ai_installning", "AiInstallning", Regler, "{r}.leverantor")
    },
    LoggTabell { dolda: &["losenord_hash"], ..LoggTabell::ny("anvandare", "Anvandare", Fritt, "{r}.anvandarnamn") },
    LoggTabell { dolda: &["nyckel_hash"], fria: &["senast_anvand"], ..LoggTabell::ny("api_nyckel", "ApiNyckel", Regler, "{r}.namn") },
    LoggTabell {
        stora: &["rutor"],
        ..LoggTabell::ny(
            "arsbokslut",
            "Arsbokslut",
            Bokfort,
            "(SELECT 'Årsbokslut ' || start || ' – ' || slut FROM rakenskapsar WHERE id = {r}.ar_id)",
        )
    },
    LoggTabell { stora: &["svar", "data"], ..LoggTabell::ny("avlasning", "Avlasning", Fritt, "{r}.filnamn") },
    LoggTabell::ny("avstamning", "Avstamning", Bokfort, "'Avstämning ' || {r}.konto_id || ' per ' || {r}.datum"),
    LoggTabell::ny("bankimport", "Bankimport", Regler, "{r}.filnamn"),
    LoggTabell::ny("bankkonto", "Bankkonto", Regler, "{r}.konto_id"),
    LoggTabell::ny("bankmall", "Bankmall", Regler, "''"),
    LoggTabell { kort: true, ..LoggTabell::ny("banktransaktion", "Banktransaktion", Regler, "{r}.text") },
    LoggTabell::ny("claudebatch", "Claudebatch", Fritt, "{r}.api_id"),
    LoggTabell::ny("delagare", "Delagare", Regler, "{r}.namn"),
    LoggTabell::ny(
        "dokument",
        "Dokument",
        Fritt,
        "CASE {r}.slag WHEN 'offert' THEN 'Offert ' ELSE 'Följesedel ' END || COALESCE({r}.nummer, '')",
    ),
    LoggTabell {
        stora: &["text"],
        ..LoggTabell::ny(
            "dokumentation",
            "Systemdokumentation",
            Bokfort,
            "'Systemdokumentation version ' || {r}.version",
        )
    },
    LoggTabell::ny("dokumentrad", "Dokumentrad", Fritt, "{r}.beskrivning"),
    LoggTabell {
        dolda: &["fodelsedatum", "manadslon_ore", "skatteavdrag_ore"],
        ..LoggTabell::ny("egen_anstalld", "Anställd", Regler, "{r}.namn")
    },
    LoggTabell {
        dolda: &["brutto_ore", "skatt_ore", "netto_ore", "arbetsgivaravgift_ore"],
        ..LoggTabell::ny("egen_loneutbetalning", "Löneutbetalning", Bokfort, "{r}.ar || '-' || printf('%02d', {r}.manad)")
    },
    LoggTabell { adresser: &["bas_url"], ..LoggTabell::ny("extern_modul", "ExternModul", Fritt, "{r}.namn") },
    LoggTabell::ny("faktura", "Faktura", Bokfort, "COALESCE('Faktura ' || {r}.nummer, 'Utkast ' || {r}.id)"),
    LoggTabell::ny("fakturagodkannande", "Fakturagodkannande", Fritt, "''"),
    LoggTabell::ny("fakturarad", "Fakturarad", Bokfort, "{r}.beskrivning"),
    LoggTabell::ny("fil", "Fil", Fritt, "{r}.namn"),
    LoggTabell { raknare: &["nasta_fakturanr"], ..LoggTabell::ny("foretag", "Foretag", Regler, "{r}.namn") },
    LoggTabell::ny("forslag", "Forslag", Fritt, "COALESCE(NULLIF({r}.motivering, ''), {r}.slag)"),
    LoggTabell::ny("ingaendebalans", "IngaendeBalans", Regler, "'Ingående balans ' || {r}.konto_id"),
    LoggTabell::ny("inventarie", "Inventarie", Regler, "{r}.namn"),
    LoggTabell::ny("konteringsmall", "Konteringsmall", Fritt, "{r}.namn"),
    LoggTabell::ny("kontoval", "Konto", Regler, "{r}.konto_id || ' ' || {r}.namn"),
    LoggTabell::ny("koppling", "Koppling", Bokfort, "'Verifikation #' || {r}.verifikation_id"),
    LoggTabell::ny("kund", "Kund", Fritt, "{r}.namn"),
    LoggTabell {
        raknare: &["nasta_offert", "nasta_foljesedel"],
        ..LoggTabell::ny("mall", "Mall", Fritt, "'Faktura- och dokumentmall'")
    },
    LoggTabell::ny("medlemskap", "Medlemskap", Regler, "'Användare ' || {r}.anvandare_id"),
    LoggTabell::ny("mejl", "Mejl", Fritt, "{r}.amne"),
    LoggTabell::ny("mejl_underlag", "MejlUnderlag", Fritt, "''"),
    LoggTabell::ny("mejlkonto", "Mejlkonto", Fritt, "{r}.adress"),
    LoggTabell { stora: &["rutor"], ..LoggTabell::ny("momsperiod", "Momsperiod", Bokfort, "{r}.start || ' – ' || {r}.slut") },
    LoggTabell::ny("notis", "Notis", Fritt, "''"),
    LoggTabell::ny("notisval", "Notisval", Fritt, "''"),
    LoggTabell::ny("periodisering", "Periodisering", Regler, "{r}.fran || ' – ' || {r}.tom"),
    LoggTabell::ny("periodiseringsbokning", "Periodiseringsbokning", Bokfort, "'Verifikation #' || {r}.verifikation_id"),
    LoggTabell {
        raknare: &["nasta_vernr"],
        ..LoggTabell::ny("rakenskapsar", "Rakenskapsar", Regler, "{r}.start || ' – ' || {r}.slut")
    },
    LoggTabell::ny("regel", "Bankregel", Regler, "{r}.innehaller"),
    LoggTabell::ny("underlag", "Underlag", Fritt, "{r}.filnamn"),
    LoggTabell {
        kort: true,
        ..LoggTabell::ny("verifikation", "Verifikation", Bokfort, "{r}.serie || {r}.nummer || ' ' || {r}.text")
    },
    LoggTabell { dolda: &["hemlighet"], adresser: &["url"], ..LoggTabell::ny("webhook", "Webhook", Fritt, "{r}.handelser") },
];

/// Tabeller utan egna rader i loggen, och varför.
pub const OLOGGADE: &[(&str, &str)] = &[
    ("andring", "loggen själv"),
    ("handelse", "loggen själv"),
    ("pagaende_handelse", "loggen själv"),
    ("idempotency_post", "bara till för omsända anrop"),
    ("konto", "standardkontoplanen, lika för alla företag. Företagets egna val loggas i `kontoval`"),
    ("verifikationrad", "låst, och hör till verifikationen som loggas. Kräver ändå en händelse"),
];

const KRAV_HANDELSE: &str = "SELECT RAISE(ABORT, 'Ändring utanför en händelse. Använd Db::begin_handelse.') \
     WHERE NOT EXISTS (SELECT 1 FROM pagaende_handelse);";

/// Kolumner som redan framgår av händelsen eller av `objekt`.
const UNDERFORSTADDA: &[&str] = &["id", "foretag_id", "skapad", "skapad_av_id"];

fn text(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Kolumnens värde på raden `r`, så som det får synas i loggen.
fn varde(t: &LoggTabell, r: &str, kol: &str) -> String {
    let v = format!("{r}.\"{kol}\"");
    if t.dolda.contains(&kol) {
        format!("CASE WHEN {v} <> '' THEN json('{{\"dolt\":true}}') END")
    } else if t.stora.contains(&kol) {
        format!("CASE WHEN {v} <> '' THEN json_object('tecken', length({v})) END")
    } else if t.adresser.contains(&kol) {
        // Allt före värdnamnet, som kan vara ett lösenord, och efter det tas bort
        let efter = format!("substr({v}, instr({v}, '://') + 3)");
        let slut = format!("replace(replace({efter}, '?', '/'), '#', '/') || '/'");
        let vard = format!("substr({slut}, 1, instr({slut}, '/') - 1)");
        let vard = format!("substr({vard}, length(rtrim({vard}, replace({vard}, '@', ''))) + 1)");
        format!(
            "CASE WHEN instr({v}, '://') > 0 THEN json_object('server', substr({v}, 1, instr({v}, '://') + 2) || {vard}) \
             WHEN {v} <> '' THEN json('{{\"dolt\":true}}') END"
        )
    } else {
        v
    }
}

/// SQL-uttryck för klassen. Ett fakturautkast är fritt, men en utfärdad faktura är bokförd.
/// Bokförda underlag, bilagor, obetalda leverantörsfakturor samt numrerade dokument klassas som `regler`
/// så att deras behandlingshistorik aldrig rensas (5 kap. 11 § & 7 kap. 2 § BFL).
fn klass(t: &LoggTabell, r: &str, handling: &str) -> String {
    match t.tabell {
        "faktura" => format!("CASE WHEN {r}.nummer IS NULL THEN 'fritt' ELSE 'bokfort' END"),
        "fakturarad" => format!(
            "CASE WHEN (SELECT nummer FROM faktura WHERE id = {r}.faktura_id) IS NULL THEN 'fritt' ELSE 'bokfort' END"
        ),
        "underlag" => format!(
            "CASE WHEN {r}.status IN ('bokford', 'bilaga', 'obetald') THEN 'regler' ELSE 'fritt' END"
        ),
        "dokument" => format!("CASE WHEN {r}.nummer IS NULL THEN 'fritt' ELSE 'regler' END"),
        "dokumentrad" => format!(
            "CASE WHEN (SELECT nummer FROM dokument WHERE id = {r}.dokument_id) IS NULL THEN 'fritt' ELSE 'regler' END"
        ),
        // Adress och telefon är vanliga uppgifter, men det här styr hur poster bokförs
        "foretag" if handling == "andrad" => {
            let styr = ["form", "metod", "ar_borjar", "momsregistrerad", "momsperiod"]
                .map(|k| format!("OLD.{k} IS NOT NEW.{k}"))
                .join(" OR ");
            format!("CASE WHEN {styr} THEN 'regler' ELSE 'fritt' END")
        }
        _ => text(t.klass.as_str()),
    }
}

/// Triggrarna för en tabell, som (namn, SQL).
fn triggers(t: &LoggTabell, kolumner: &[(String, i64)]) -> Vec<(String, String)> {
    let nyckel = kolumner.iter().find(|(_, pk)| *pk == 1).map_or("rowid", |(k, _)| k.as_str());
    let kolumner: Vec<&str> = kolumner.iter().map(|(k, _)| k.as_str()).collect();
    let loggade: Vec<&str> = kolumner
        .iter()
        .copied()
        .filter(|k| !UNDERFORSTADDA.contains(k) && !t.raknare.contains(k) && !t.fria.contains(k))
        .collect();
    let objekt = |falt: Vec<String>| format!("json_object({})", falt.join(", "));

    let ny = if t.kort {
        "'{}'".to_string()
    } else {
        // `json_patch` tar bort fälten som är null, så att bara ifyllda syns
        let falt = loggade.iter().map(|k| {
            let v = varde(t, "NEW", k);
            let v = if v.starts_with("CASE") { format!("json({v})") } else { format!("NULLIF({v}, '')") };
            format!("{}, {v}", text(k))
        });
        format!("json_patch('{{}}', {})", objekt(falt.collect()))
    };
    let andrad = format!(
        "json_patch('{{}}', {})",
        objekt(
            loggade
                .iter()
                .map(|k| {
                    let par = ["OLD", "NEW"].map(|r| {
                        let v = varde(t, r, k);
                        if v.starts_with("CASE") { format!("json({v})") } else { v }
                    });
                    format!(
                        "{}, json(CASE WHEN OLD.\"{k}\" IS NOT NEW.\"{k}\" THEN json_array({}) END)",
                        text(k),
                        par.join(", ")
                    )
                })
                .collect()
        )
    );
    // Hela raden, så att den kan läggas tillbaka
    let bort = objekt(
        kolumner
            .iter()
            .map(|k| {
                let v = varde(t, "OLD", k);
                let v = if v.starts_with("CASE") { format!("json({v})") } else { v };
                format!("{}, {v}", text(k))
            })
            .collect(),
    );
    let nagot_andrat =
        loggade.iter().map(|k| format!("OLD.\"{k}\" IS NOT NEW.\"{k}\"")).collect::<Vec<_>>().join(" OR ");

    // Triggern körs bara när någon av de andra kolumnerna skrivs
    let uppdatering = if t.fria.is_empty() {
        "UPDATE".to_string()
    } else {
        let andra: Vec<String> = kolumner.iter().filter(|k| !t.fria.contains(k)).map(|k| format!("\"{k}\"")).collect();
        format!("UPDATE OF {}", andra.join(", "))
    };

    [("ny", "INSERT", "NEW", ny, ""), ("andrad", &*uppdatering, "NEW", andrad, &*nagot_andrat), ("bort", "DELETE", "OLD", bort, "")]
        .into_iter()
        .map(|(handling, nar, r, falt, villkor)| {
            let (slag, klass) = (text(t.slag), klass(t, r, handling));
            let namn = t.namn.replace("{r}", r);
            let villkor = if villkor.is_empty() { String::new() } else { format!(" WHERE {villkor}") };
            let trigger = format!("logg_{}_{handling}", t.tabell);
            let sql = format!(
                "CREATE TRIGGER {trigger} AFTER {nar} ON {} BEGIN\n{KRAV_HANDELSE}\n\
                 INSERT INTO andring (handelse_id, foretag_id, tid, anvandare_id, via, slag, objekt, handling, namn, falt, klass)\n\
                 SELECT h.id, h.foretag_id, h.tid, h.anvandare_id, h.via, {slag}, {r}.\"{nyckel}\", '{handling}', COALESCE({namn}, ''),\n\
                 {falt},\n{klass}\n\
                 FROM pagaende_handelse p JOIN handelse h ON h.id = p.handelse_id{villkor};\nEND",
                t.tabell
            );
            (trigger, sql)
        })
        .collect()
}

/// Skapar triggrarna för tabellerna. Gör inget om de redan stämmer med schemat.
pub(crate) async fn installera(conn: &mut SqliteConnection, tabeller: &[LoggTabell]) -> Result<()> {
    let finns: std::collections::HashMap<String, String> =
        sqlx::query_as("SELECT name, sql FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'logg\\_%' ESCAPE '\\'")
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .collect();
    let mut nya = Vec::new();
    for t in tabeller {
        let kolumner: Vec<(String, i64)> = sqlx::query_as("SELECT name, pk FROM pragma_table_info(?) ORDER BY cid")
            .bind(t.tabell)
            .fetch_all(&mut *conn)
            .await?;
        if kolumner.is_empty() {
            return Err(Fel::regel(format!("Tabellen {} ska loggas men finns inte", t.tabell)));
        }
        nya.extend(triggers(t, &kolumner));
    }
    if tabeller.iter().any(|t| t.tabell == "verifikation") {
        let namn = "logg_verifikationrad_ny".to_string();
        let sql = format!("CREATE TRIGGER {namn} AFTER INSERT ON verifikationrad BEGIN\n{KRAV_HANDELSE}\nEND");
        nya.push((namn, sql));
    }
    nya.retain(|(namn, sql)| finns.get(namn) != Some(sql));
    if nya.is_empty() {
        return Ok(());
    }
    let mut tx = conn.begin().await?;
    for (namn, sql) in nya {
        sqlx::raw_sql(&format!("DROP TRIGGER IF EXISTS {namn}")).execute(&mut *tx).await?;
        sqlx::raw_sql(&sql).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Tar bort alla loggtriggers, inför en ändring av schemat. [`installera`] lägger tillbaka dem.
pub(crate) async fn avinstallera(conn: &mut SqliteConnection) -> Result<()> {
    let finns: Vec<(String,)> =
        sqlx::query_as("SELECT name FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'logg\\_%' ESCAPE '\\'")
            .fetch_all(&mut *conn)
            .await?;
    for (namn,) in finns {
        sqlx::raw_sql(&format!("DROP TRIGGER {namn}")).execute(&mut *conn).await?;
    }
    Ok(())
}
