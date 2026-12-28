//! Manifestformat (`grundbok-plugin.json`) och validering för Grundbok-plugin (protokoll 1).

use std::collections::BTreeMap;

use grundbok_core::Fel;
use serde::{Deserialize, Serialize};

/// Nuvarande pluginprotokoll som stöds.
pub const PROTOKOLL_VERSION: u32 = 1;

/// Varningstext som alltid visas innan ett plugin laddas ner och installeras.
pub const INSTALLATIONS_VARNING: &str =
    "Ett plugin är ett eget program som körs på din dator och kan läsa dina filer. Installera bara plugin du litar på.";

/// En plattformsspecifik zip-fil i en GitHub-release.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SystemPaket {
    pub fil: String,
    pub startprogram: String,
    pub sha256: String,
}

/// Innehållet i `grundbok-plugin.json` som följer med varje GitHub-release.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginManifest {
    pub namn: String,
    pub titel: String,
    pub version: String,
    pub protokoll: u32,
    pub minst_grundbok: String,
    #[serde(default)]
    pub ratter: Vec<String>,
    #[serde(default)]
    pub former: Vec<String>,
    #[serde(default)]
    pub system: BTreeMap<String, SystemPaket>,
}

/// Metadata för ett installerat plugin, sparat i `<data_dir>/plugins/<namn>/installerat.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstalleratPlugin {
    pub namn: String,
    pub titel: String,
    pub version: String,
    #[serde(default)]
    pub tidigare_version: Option<String>,
    pub repo: String,
    pub github_repo_id: u64,
    pub officiell: bool,
    pub ratter: Vec<String>,
    pub former: Vec<String>,
    pub startprogram: String,
    pub installerad: String,
    #[serde(default)]
    pub uppdaterad: Option<String>,
}

/// Systemnyckel för den dator som kör Grundbok just nu.
pub fn aktuellt_system() -> &'static str {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "linux-x86_64"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "linux-aarch64"
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "windows-x86_64"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "macos-aarch64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "macos-x86_64"
    }
    #[cfg(not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
    )))]
    {
        "okand"
    }
}

/// Returnerar `true` för officiella Grundbok-plugin (`bnegt/*`).
pub fn ar_officiell(agare: &str) -> bool {
    agare.eq_ignore_ascii_case("bnegt")
}

/// Tolkar `https://github.com/ägare/projekt` eller `ägare/projekt` till `(ägare, projekt)`.
pub fn tolka_repo(inmatning: &str) -> Result<(String, String), Fel> {
    let ren = inmatning.trim().trim_end_matches('/');
    let rest = if let Some(efter) = ren
        .strip_prefix("https://github.com/")
        .or_else(|| ren.strip_prefix("https://www.github.com/"))
    {
        efter
    } else if ren.contains("://") {
        return Err(Fel::regel("Bara GitHub-adresser (https://github.com/ägare/projekt) tillåts"));
    } else {
        ren
    };
    let mut delar = rest.split('/');
    let agare = delar.next().unwrap_or("").trim();
    let projekt = delar.next().unwrap_or("").trim().trim_end_matches(".git");
    if delar.next().is_some() || agare.is_empty() || projekt.is_empty() {
        return Err(Fel::regel("Ange ett GitHub-projekt som ägare/projekt eller https://github.com/ägare/projekt"));
    }
    let giltig_del = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && !s.contains("..")
            && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if !giltig_del(agare) || !giltig_del(projekt) {
        return Err(Fel::regel("Ogiltigt GitHub-projektnamn"));
    }
    Ok((agare.to_string(), projekt.to_string()))
}

/// Validerar ett pluginnamn (används i kataloger och URL:er).
pub fn validera_pluginnamn(namn: &str) -> Result<(), Fel> {
    let ok = !namn.is_empty()
        && namn.len() <= 40
        && namn.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_'))
        && namn.chars().next().is_some_and(|c| c.is_ascii_lowercase());
    if !ok {
        return Err(Fel::regel(
            "Ogiltigt pluginnamn (måste börja med a–z och bara innehålla små bokstäver, siffror, - och _)",
        ));
    }
    Ok(())
}

/// Tolkar en enkel semver-sträng (`major.minor.patch`, valfritt prefix `v`).
fn parsa_version(v: &str) -> Result<(u64, u64, u64), Fel> {
    let ren = v.trim().strip_prefix('v').unwrap_or(v.trim());
    let kärna = ren.split(['-', '+']).next().unwrap_or("");
    let mut delar = kärna.split('.');
    let maj = delar.next().and_then(|s| s.parse::<u64>().ok());
    let min = delar.next().and_then(|s| s.parse::<u64>().ok());
    let pat = delar.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
    match (maj, min) {
        (Some(a), Some(b)) if delar.next().is_none() => Ok((a, b, pat)),
        _ => Err(Fel::regel(format!("Ogiltigt versionsnummer: {v}"))),
    }
}

/// Validerar ett pluginmanifest mot Grundboks säkerhets- och versionskrav.
pub fn validera_manifest(m: &PluginManifest, grundbok_version: &str) -> Result<(), Fel> {
    validera_pluginnamn(&m.namn)?;
    if m.titel.trim().is_empty() {
        return Err(Fel::regel("Pluginmanifestet saknar titel"));
    }
    if m.version.trim().is_empty()
        || m.version.contains('/')
        || m.version.contains('\\')
        || m.version.contains("..")
    {
        return Err(Fel::regel("Ogiltig version i pluginmanifestet"));
    }
    let _ = parsa_version(&m.version)?;
    if m.protokoll != PROTOKOLL_VERSION {
        return Err(Fel::regel(format!(
            "Pluginet kräver protokoll {}, men den här versionen av Grundbok stöder bara protokoll {PROTOKOLL_VERSION}",
            m.protokoll
        )));
    }
    let krav = parsa_version(&m.minst_grundbok)?;
    let nu = parsa_version(grundbok_version)?;
    if nu < krav {
        return Err(Fel::regel(format!(
            "Pluginet kräver minst Grundbok {}, men du kör {grundbok_version}. Uppgradera Grundbok först.",
            m.minst_grundbok
        )));
    }
    for r in &m.ratter {
        if r == "admin" {
            return Err(Fel::regel("Ett plugin får aldrig begära rättigheten admin"));
        }
        if !matches!(r.as_str(), "las" | "forslag" | "skriv") {
            return Err(Fel::regel(format!("Okänd rättighet i pluginmanifestet: {r}")));
        }
    }
    for f in &m.former {
        if !matches!(f.as_str(), "enskild" | "ab" | "hb" | "kb") {
            return Err(Fel::regel(format!("Okänd bolagsform i pluginmanifestet: {f}")));
        }
    }
    if m.system.is_empty() {
        return Err(Fel::regel("Pluginmanifestet saknar paket för något operativsystem"));
    }
    for (sys, p) in &m.system {
        if p.fil.trim().is_empty() || p.fil.contains('/') || p.fil.contains('\\') || p.fil.contains("..") {
            return Err(Fel::regel(format!("Ogiltigt filnamn för {sys} i pluginmanifestet")));
        }
        if p.startprogram.trim().is_empty()
            || p.startprogram.starts_with('/')
            || p.startprogram.starts_with('\\')
            || p.startprogram.contains("..")
        {
            return Err(Fel::regel(format!("Ogiltigt startprogram för {sys} i pluginmanifestet")));
        }
        let hex_ok = p.sha256.len() == 64 && p.sha256.chars().all(|c| c.is_ascii_hexdigit());
        if !hex_ok {
            return Err(Fel::regel(format!("Ogiltig SHA-256 för {sys} i pluginmanifestet")));
        }
    }
    Ok(())
}
