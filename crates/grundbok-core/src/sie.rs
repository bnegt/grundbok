//! SIE typ 4E export och import enligt SIE filformat 4C.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};

use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::foretag::{alla_konton, hamta_foretag, Rakenskapsar};
use crate::tjanst::{self, NyRad, NyVerifikation, Verifikation, VerifikationRad, INTERN};
use crate::types::{Bolagsform, Fel, Ore, Result};

fn sie_text(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| match c {
            '–' | '—' | '−' => '-',
            '’' | '‘' => '\'',
            '”' | '“' => '"',
            '\u{00a0}' | '\u{202f}' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    format!("\"{}\"", cleaned.replace('"', "\\\""))
}

fn sie_datum(d: NaiveDate) -> String {
    d.format("%Y%m%d").to_string()
}

fn registreringsdatum(skapad: &str, fallback: NaiveDate) -> NaiveDate {
    if let Ok(dt) = DateTime::parse_from_rfc3339(skapad) {
        return crate::types::svenskt_datum(dt.with_timezone(&Utc));
    }
    if let Ok(ndt) = NaiveDateTime::parse_from_str(skapad, "%Y-%m-%d %H:%M:%S") {
        return crate::types::svenskt_datum(ndt.and_utc());
    }
    if let Some(prefix) = skapad.get(..10) {
        if let Ok(d) = NaiveDate::parse_from_str(prefix, "%Y-%m-%d") {
            return d;
        }
    }
    fallback
}

fn sie_orgnr(s: &str) -> String {
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    let d = if digits.len() == 12 {
        &digits[2..]
    } else {
        &digits
    };
    if d.len() == 10 {
        format!("{}-{}", &d[..6], &d[6..])
    } else {
        String::new()
    }
}

/// Kodar UTF-8-text till IBM Codepage 437 (PC8 enligt SIE-specifikationen).
/// Tecken som saknas i CP437 ersätts med `'?'`.
pub fn koda_cp437(text: &str) -> Vec<u8> {
    const CP437_HIGH: [char; 128] = [
        'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å',
        'É', 'æ', 'Æ', 'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ',
        'á', 'í', 'ó', 'ú', 'ñ', 'Ñ', 'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»',
        '░', '▒', '▓', '│', '┤', '╡', '╢', '╖', '╕', '╣', '║', '╗', '╝', '╜', '╛', '┐',
        '└', '┴', '┬', '├', '─', '┼', '╞', '╟', '╚', '╔', '╩', '╦', '╠', '═', '╬', '╧',
        '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐', '▀',
        'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ', '∞', 'φ', 'ε', '∩',
        '≡', '±', '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', '\u{00a0}',
    ];
    let mut out = Vec::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() {
            out.push(c as u8);
        } else if let Some(pos) = CP437_HIGH.iter().position(|&ch| ch == c) {
            out.push((0x80 + pos) as u8);
        } else {
            out.push(b'?');
        }
    }
    out
}

/// Exporterar ett räkenskapsår som SIE 4E-bytes i PC8 (IBM Codepage 437).
pub async fn exportera_pc8(db: &Db, ctx: &ForetagCtx, ar: &Rakenskapsar) -> Result<Vec<u8>> {
    let text = exportera(db, ctx, ar).await?;
    Ok(koda_cp437(&text))
}

/// Exporterar bara årets och förra årets saldon (SIE typ 1) i PC8. Verifikationer och användarnamn följer inte med.
pub async fn exportera_saldon_pc8(db: &Db, ctx: &ForetagCtx, ar: &Rakenskapsar) -> Result<Vec<u8>> {
    let rader = huvud_och_saldon(db, ctx, ar, 1).await?;
    Ok(koda_cp437(&(rader.join("\r\n") + "\r\n")))
}

/// Allt i filen före verifikationerna.
async fn huvud_och_saldon(db: &Db, ctx: &ForetagCtx, ar: &Rakenskapsar, sietyp: u8) -> Result<Vec<String>> {
    let foretag = hamta_foretag(db, ctx.id()).await?;
    let fore = tjanst::foregaende_ar(db, ar).await?;
    let ftyp = match foretag.bolagsform() {
        Bolagsform::Ab => "AB",
        Bolagsform::Hb => "HB",
        Bolagsform::Kb => "KB",
        Bolagsform::Enskild => "E",
    };

    // Användarnamnet hör till verifikationerna
    let signatur = if sietyp == 4 { format!(" {}", sie_text(&ctx.actor.username)) } else { String::new() };
    let mut ut = vec![
        "#FLAGGA 0".to_string(),
        "#PROGRAM \"Grundbok\" 0.1".to_string(),
        "#FORMAT PC8".to_string(),
        format!("#GEN {}{signatur}", sie_datum(crate::types::idag())),
        format!("#SIETYP {sietyp}"),
        format!("#FTYP {ftyp}"),
    ];
    let org = sie_orgnr(&foretag.orgnr);
    if !org.is_empty() {
        ut.push(format!("#ORGNR {org}"));
    }
    let fnamn = if foretag.namn.is_empty() {
        "Namn saknas"
    } else {
        &foretag.namn
    };
    ut.push(format!("#FNAMN {}", sie_text(fnamn)));
    ut.push(format!(
        "#RAR 0 {} {}",
        sie_datum(ar.start_date()?),
        sie_datum(ar.slut_date()?)
    ));
    if let Some(ref f) = fore {
        ut.push(format!(
            "#RAR -1 {} {}",
            sie_datum(f.start_date()?),
            sie_datum(f.slut_date()?)
        ));
    }
    ut.push("#VALUTA SEK".to_string());

    let konton = alla_konton(db, ctx.id()).await?;
    for k in konton.values() {
        ut.push(format!("#KONTO {} {}", k.nummer, sie_text(&k.namn)));
    }

    let mut aren = [(0, Some(ar)), (-1, fore.as_ref())];
    if sietyp == 1 {
        // Gredor tar förra årets balans från det som står först: #UB -1, eller #IB 0 där förra årets resultat
        // redan är omfört. Med förra året först hamnar det under Årets resultat.
        aren.reverse();
    }
    for (nr, a) in aren {
        if let Some(a) = a {
            for (k, v) in tjanst::ingaende(db, a).await? {
                ut.push(format!("#IB {nr} {k} {}", v.decimal_str()));
            }
            for (k, v) in tjanst::utgaende(db, a).await? {
                ut.push(format!("#UB {nr} {k} {}", v.decimal_str()));
            }
            for (k, v) in tjanst::rorelser(db, a.id, None, None, false).await? {
                if k >= 3000 {
                    ut.push(format!("#RES {nr} {k} {}", v.decimal_str()));
                }
            }
        }
    }

    Ok(ut)
}

/// Exporterar ett räkenskapsår som SIE 4E-text (CRLF-radslut).
pub async fn exportera(db: &Db, ctx: &ForetagCtx, ar: &Rakenskapsar) -> Result<String> {
    let mut ut = huvud_och_saldon(db, ctx, ar, 4).await?;
    let vers: Vec<Verifikation> = sqlx::query_as(
        "SELECT * FROM verifikation WHERE ar_id = ? ORDER BY serie, nummer",
    )
    .bind(ar.id)
    .fetch_all(db.pool())
    .await?;

    let anvandare: HashMap<i64, String> = sqlx::query_as::<_, (i64, String)>(
        "SELECT DISTINCT a.id, a.anvandarnamn \
         FROM anvandare a \
         JOIN verifikation v ON v.skapad_av_id = a.id \
         WHERE v.ar_id = ?",
    )
    .bind(ar.id)
    .fetch_all(db.pool())
    .await?
    .into_iter()
    .collect();

    for v in vers {
        let rader: Vec<VerifikationRad> = sqlx::query_as(
            "SELECT * FROM verifikationrad WHERE verifikation_id = ? ORDER BY id",
        )
        .bind(v.id)
        .fetch_all(db.pool())
        .await?;
        let vd = NaiveDate::parse_from_str(&v.datum, "%Y-%m-%d")
            .unwrap_or_else(|_| crate::types::idag());
        let reg_datum = registreringsdatum(&v.skapad, vd);
        let signatur = anvandare
            .get(&v.skapad_av_id)
            .map(String::as_str)
            .unwrap_or("");
        ut.push(format!(
            "#VER {} {} {} {} {} {}",
            sie_text(&v.serie),
            v.nummer,
            sie_datum(vd),
            sie_text(&v.text),
            sie_datum(reg_datum),
            sie_text(signatur),
        ));
        ut.push("{".to_string());
        for r in rader {
            ut.push(format!("   #TRANS {} {{}} {}", r.konto_id, Ore(r.ore).decimal_str()));
        }
        ut.push("}".to_string());
    }

    Ok(ut.join("\r\n") + "\r\n")
}

/// Tokeniserar en SIE-rad med stöd för citattecken och `{}`-block.
fn tokenize_sie_line(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '"' {
            chars.next();
            let mut s = String::new();
            while let Some(ch) = chars.next() {
                if ch == '\\' {
                    if let Some(esc) = chars.next() {
                        s.push(esc);
                    }
                } else if ch == '"' {
                    break;
                } else {
                    s.push(ch);
                }
            }
            tokens.push(s);
        } else if c == '{' {
            let mut s = String::new();
            for ch in chars.by_ref() {
                s.push(ch);
                if ch == '}' {
                    break;
                }
            }
            tokens.push(s);
        } else {
            let mut s = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_whitespace() {
                    break;
                }
                s.push(ch);
                chars.next();
            }
            tokens.push(s);
        }
    }
    tokens
}

/// Importerar verifikationer från en SIE 4-fil i en enda transaktion (allt eller inget).
/// Returnerar antal importerade verifikationer.
pub async fn importera(db: &Db, ctx: &ForetagCtx, sie_innehall: &str) -> Result<usize> {
    importera_eller_prova(db, ctx, sie_innehall, false).await
}

async fn importera_eller_prova(db: &Db, ctx: &ForetagCtx, sie_innehall: &str, prov: bool) -> Result<usize> {
    let mut verifikationer: Vec<NyVerifikation> = Vec::new();
    let mut aktuell_ver: Option<(NaiveDate, String, Vec<NyRad>)> = None;

    for raw_line in sie_innehall.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line == "}" {
            if let Some((datum, text, rader)) = aktuell_ver.take() {
                verifikationer.push(NyVerifikation {
                    datum,
                    text,
                    motpart: INTERN.to_string(),
                    hanvisning: "SIE 4-import".to_string(),
                    kalla: "manuell".to_string(),
                    rader,
                    rattar_id: None,
                    i_last_period: false,
                });
            }
            continue;
        }

        let tokens = tokenize_sie_line(line);
        let Some(tag) = tokens.first().map(|s| s.as_str()) else {
            continue;
        };
        match tag {
            "#VER" => {
                // #VER serie vernr verdatum [vertext] ...
                if tokens.len() < 4 {
                    return Err(Fel::regel(format!("Ogiltig #VER-rad i SIE-fil: {line}")));
                }
                let datum = NaiveDate::parse_from_str(&tokens[3], "%Y%m%d")
                    .map_err(|_| Fel::regel(format!("Ogiltigt datum i SIE-fil: {}", tokens[3])))?;
                let text = tokens
                    .get(4)
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .unwrap_or_else(|| format!("SIE {}{}", tokens[1], tokens[2]));
                aktuell_ver = Some((datum, text, Vec::new()));
            }
            "#TRANS" => {
                // #TRANS kontonr {objektlista} belopp ...
                if let Some((_, _, ref mut rader)) = aktuell_ver {
                    if tokens.len() < 4 {
                        return Err(Fel::regel(format!("Ogiltig #TRANS-rad i SIE-fil: {line}")));
                    }
                    let konto: u16 = tokens[1]
                        .parse()
                        .map_err(|_| Fel::regel(format!("Ogiltigt konto i SIE-fil: {}", tokens[1])))?;
                    let ore = Ore::parse_kr(&tokens[3])?;
                    rader.push(NyRad { konto, ore });
                }
            }
            _ => {}
        }
    }

    if aktuell_ver.is_some() {
        return Err(Fel::regel("Oavslutad #VER-sektion i SIE-fil"));
    }

    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let mut tx = db.begin_handelse(ctx, "importera_sie4").await?;
    for ver in &verifikationer {
        tjanst::bokfor_tx(&mut tx, &konton, ctx, ver).await?;
    }
    if prov {
        tx.rollback().await?;
    } else {
        tx.commit().await?;
    }

    Ok(verifikationer.len())
}

/// IBM CP437 (PC8) teckentabell för bytevärden `0x80..=0xFF` (standard i svenska SIE 4-filer).
const CP437_HOG: [char; 128] = [
    'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å',
    'É', 'æ', 'Æ', 'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ',
    'á', 'í', 'ó', 'ú', 'ñ', 'Ñ', 'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»',
    '░', '▒', '▓', '│', '┤', '╡', '╢', '╖', '╕', '╣', '║', '╗', '╝', '╜', '╛', '┐',
    '└', '┴', '┬', '├', '─', '┼', '╞', '╟', '╚', '╔', '╩', '╦', '╠', '═', '╬', '╧',
    '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐', '▀',
    'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ', '∞', 'φ', 'ε', '∩',
    '≡', '±', '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', '\u{00A0}',
];

/// Avkodar råa bytes från en SIE-fil (antingen IBM PC8 / CP437 eller UTF-8) till UTF-8-text.
pub fn avkoda_sie_bytes(bytes: &[u8]) -> String {
    let ren = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    if let Ok(utf8) = std::str::from_utf8(ren) {
        let har_pc8_flagga = utf8
            .lines()
            .take(20)
            .any(|l| l.trim().eq_ignore_ascii_case("#FORMAT PC8"));
        if !har_pc8_flagga || utf8.chars().any(|c| matches!(c, 'å' | 'ä' | 'ö' | 'Å' | 'Ä' | 'Ö')) {
            return utf8.to_string();
        }
    }
    let mut ut = String::with_capacity(ren.len());
    for &b in ren {
        if b < 0x80 {
            ut.push(b as char);
        } else {
            ut.push(CP437_HOG[(b - 0x80) as usize]);
        }
    }
    ut
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SieIbRad {
    pub konto: u16,
    pub ore: Ore,
}

/// Förhandsvisning/granskning av en SIE 4-fil innan import (#324).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SieImportGranskning {
    pub foretag_namn: Option<String>,
    pub orgnr: Option<String>,
    pub rakenskapsar: Vec<(String, String)>,
    pub antal_verifikationer: usize,
    pub saknade_konton: Vec<u16>,
    pub ingaende_balans: Vec<SieIbRad>,
    pub varningar: Vec<String>,
    /// Varför filen inte går att importera. `None` om provkörningen lyckades.
    pub hinder: Option<String>,
}

fn siffror(s: &str) -> String {
    s.chars().filter(char::is_ascii_digit).collect()
}

/// Provkör och granskar en SIE 4-fil utan att bokföra något (#324).
pub async fn granska_import(
    db: &Db,
    ctx: &ForetagCtx,
    sie_innehall: &str,
) -> Result<SieImportGranskning> {
    let mut foretag_namn: Option<String> = None;
    let mut orgnr: Option<String> = None;
    let mut rakenskapsar: Vec<(String, String)> = Vec::new();
    let mut ingaende_balans: Vec<SieIbRad> = Vec::new();
    let mut verifikationer: Vec<(NaiveDate, String, Vec<u16>)> = Vec::new();
    let mut aktuell: Option<(NaiveDate, String, Vec<u16>)> = None;
    let mut anvanda_konton = std::collections::BTreeSet::new();

    for raw_line in sie_innehall.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line == "}" {
            if let Some(v) = aktuell.take() {
                verifikationer.push(v);
            }
            continue;
        }
        let tokens = tokenize_sie_line(line);
        let Some(tag) = tokens.first().map(String::as_str) else {
            continue;
        };
        match tag {
            "#FNAMN" if tokens.len() >= 2 => {
                foretag_namn = Some(tokens[1].clone());
            }
            "#ORGNR" if tokens.len() >= 2 => {
                orgnr = Some(tokens[1].clone());
            }
            "#RAR" if tokens.len() >= 4 && tokens[1] == "0" => {
                if let (Ok(s), Ok(e)) = (
                    NaiveDate::parse_from_str(&tokens[2], "%Y%m%d"),
                    NaiveDate::parse_from_str(&tokens[3], "%Y%m%d"),
                ) {
                    rakenskapsar.push((s.to_string(), e.to_string()));
                }
            }
            "#IB" if tokens.len() >= 4 && tokens[1] == "0" => {
                if let (Ok(konto), Ok(ore)) = (tokens[2].parse::<u16>(), Ore::parse_kr(&tokens[3])) {
                    if !ore.is_zero() {
                        anvanda_konton.insert(konto);
                        ingaende_balans.push(SieIbRad { konto, ore });
                    }
                }
            }
            "#VER" => {
                if tokens.len() < 4 {
                    return Err(Fel::regel(format!("Ogiltig #VER-rad i SIE-fil: {line}")));
                }
                let datum = NaiveDate::parse_from_str(&tokens[3], "%Y%m%d")
                    .map_err(|_| Fel::regel(format!("Ogiltigt datum i SIE-fil: {}", tokens[3])))?;
                let text = tokens
                    .get(4)
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .unwrap_or_else(|| format!("SIE {}{}", tokens[1], tokens[2]));
                aktuell = Some((datum, text, Vec::new()));
            }
            "#TRANS" => {
                if let Some((_, _, ref mut kontolista)) = aktuell {
                    if tokens.len() < 4 {
                        return Err(Fel::regel(format!("Ogiltig #TRANS-rad i SIE-fil: {line}")));
                    }
                    let konto: u16 = tokens[1]
                        .parse()
                        .map_err(|_| Fel::regel(format!("Ogiltigt konto i SIE-fil: {}", tokens[1])))?;
                    let _ = Ore::parse_kr(&tokens[3])?;
                    anvanda_konton.insert(konto);
                    kontolista.push(konto);
                }
            }
            _ => {}
        }
    }
    if aktuell.is_some() {
        return Err(Fel::regel("Oavslutad #VER-sektion i SIE-fil"));
    }

    let foretag = hamta_foretag(db, ctx.id()).await?;
    let konton = crate::foretag::alla_konton(db, ctx.id()).await?;
    let saknade_konton: Vec<u16> = anvanda_konton
        .into_iter()
        .filter(|k| !konton.get(k).is_some_and(|c| c.aktiv))
        .collect();

    let mut varningar = Vec::new();
    if let Some(ref fil_org) = orgnr {
        let a = siffror(fil_org);
        let b = siffror(&foretag.orgnr);
        if !a.is_empty() && !b.is_empty() && a != b {
            varningar.push(format!(
                "Organisationsnumret i filen ({fil_org}) stämmer inte med företagets ({}).",
                foretag.orgnr
            ));
        }
    }

    let ar_lista: Vec<Rakenskapsar> =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE foretag_id = ? ORDER BY start")
            .bind(ctx.id())
            .fetch_all(db.pool())
            .await?;
    let oppna_ar: Vec<(NaiveDate, NaiveDate)> = ar_lista
        .iter()
        .filter(|a| !a.stangt)
        .filter_map(|a| {
            Some((
                NaiveDate::parse_from_str(&a.start, "%Y-%m-%d").ok()?,
                NaiveDate::parse_from_str(&a.slut, "%Y-%m-%d").ok()?,
            ))
        })
        .collect();

    let utanfor_ar = verifikationer
        .iter()
        .filter(|(d, _, _)| !oppna_ar.iter().any(|(s, e)| d >= s && d <= e))
        .count();
    if utanfor_ar > 0 {
        varningar.push(format!(
            "{utanfor_ar} verifikation(er) har datum som inte ligger i något öppet räkenskapsår. Kontrollera att filen gäller rätt år."
        ));
    }

    let befintliga: std::collections::HashSet<(String, String)> = sqlx::query_as::<_, (String, String)>(
        "SELECT v.datum, v.text FROM verifikation v \
         JOIN rakenskapsar r ON r.id = v.ar_id \
         WHERE r.foretag_id = ?",
    )
    .bind(ctx.id())
    .fetch_all(db.pool())
    .await?
    .into_iter()
    .collect();
    let dubbletter = verifikationer
        .iter()
        .filter(|(d, t, _)| befintliga.contains(&(d.to_string(), t.clone())))
        .count();
    if dubbletter > 0 {
        varningar.push(format!(
            "{dubbletter} av {} verifikation(er) har samma datum och text som redan bokförda verifikationer – kontrollera att filen inte redan har importerats.",
            verifikationer.len()
        ));
    }

    // Samma väg som importen, men allt rullas tillbaka
    let hinder = match importera_eller_prova(db, ctx, sie_innehall, true).await {
        Ok(_) => None,
        Err(e @ (Fel::Regel(_) | Fel::Saknas(_) | Fel::Konflikt(_))) => Some(e.to_string()),
        Err(e) => return Err(e),
    };

    Ok(SieImportGranskning {
        hinder,
        foretag_namn,
        orgnr,
        rakenskapsar,
        antal_verifikationer: verifikationer.len(),
        saknade_konton,
        ingaende_balans,
        varningar,
    })
}

#[cfg(test)]
mod pc8_tests {
    use super::*;

    #[test]
    fn avkodar_pc8_svenska_tecken_ratt() {
        let mut bytes = b"#FORMAT PC8\r\n#FNAMN \"".to_vec();
        bytes.extend_from_slice(&[0x8F, 0x84, 0x94, b' ', 0x86, 0x8E, 0x99]);
        bytes.extend_from_slice(b"\"\r\n");
        let text = avkoda_sie_bytes(&bytes);
        assert!(text.contains("#FNAMN \"Åäö åÄÖ\""), "fick: {text}");
    }
}
