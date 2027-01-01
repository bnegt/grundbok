//! Hämtning, kontroll, installation, uppdatering och borttagning av plugin från GitHub-releaser (#313).

use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use grundbok_core::Fel;
use reqwest::header;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::manifest::{
    aktuellt_system, ar_officiell, tolka_repo, validera_manifest, validera_pluginnamn,
    InstalleratPlugin, PluginManifest, SystemPaket, INSTALLATIONS_VARNING,
};

/// Största tillåtna nedladdade zip-fil (100 MB).
pub const MAX_ZIP_BYTES: u64 = 100 * 1024 * 1024;
/// Största tillåtna uppackade storlek (300 MB).
pub const MAX_UPPACKAD_BYTES: u64 = 300 * 1024 * 1024;
/// Största tillåtna antal filer i en plugin-zip.
pub const MAX_FILER: usize = 5_000;
/// Största tillåtna storlek på `grundbok-plugin.json` (256 KB).
const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
const MAX_OMDIRIGERINGAR: usize = 5;

/// Inställningar för var GitHub-API och release-filer hämtas (kan pekas mot lokal låtsasserver i tester).
#[derive(Debug, Clone)]
pub struct GitHubKalla {
    pub api_bas: String,
    pub tillatna_vardar: Vec<String>,
    pub kraver_https: bool,
    pub max_zip_bytes: u64,
    pub max_uppackad_bytes: u64,
    pub grundbok_version: String,
    pub system: String,
    /// Valfri GitHub-token som bara skickas till `api_bas` (aldrig vid omdirigering till
    /// t.ex. `release-assets.githubusercontent.com`) för att undvika oautentiserad rate-limit.
    pub github_token: Option<String>,
}

impl Default for GitHubKalla {
    fn default() -> Self {
        Self {
            api_bas: "https://api.github.com".to_string(),
            tillatna_vardar: vec![
                "api.github.com".to_string(),
                "github.com".to_string(),
                "objects.githubusercontent.com".to_string(),
                "release-assets.githubusercontent.com".to_string(),
                "codeload.github.com".to_string(),
            ],
            kraver_https: true,
            max_zip_bytes: MAX_ZIP_BYTES,
            max_uppackad_bytes: MAX_UPPACKAD_BYTES,
            grundbok_version: env!("CARGO_PKG_VERSION").to_string(),
            system: aktuellt_system().to_string(),
            github_token: std::env::var("GITHUB_TOKEN")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
        }
    }
}

/// Förhandsvisning som visas för användaren innan något program laddas ner.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallationsForhandsvisning {
    pub repo: String,
    pub agare: String,
    pub projekt: String,
    pub github_repo_id: u64,
    pub officiell: bool,
    pub system: String,
    pub varning: String,
    pub manifest: PluginManifest,
}

#[derive(Deserialize)]
struct GhRepo {
    id: u64,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

#[derive(Deserialize)]
struct GhRelease {
    #[serde(default)]
    assets: Vec<GhAsset>,
}

fn validera_url(kalla: &GitHubKalla, url_str: &str) -> Result<reqwest::Url, Fel> {
    let url = reqwest::Url::parse(url_str)
        .map_err(|_| Fel::regel("Ogiltig adress från GitHub"))?;
    if kalla.kraver_https && url.scheme() != "https" {
        return Err(Fel::regel("Plugin får bara hämtas över HTTPS"));
    }
    if !matches!(url.scheme(), "https" | "http") {
        return Err(Fel::regel("Ogiltigt protokoll i hämtadressen"));
    }
    let vard = url
        .host_str()
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| Fel::regel("Saknar värdnamn i hämtadressen"))?;
    if !kalla.tillatna_vardar.iter().any(|v| v.eq_ignore_ascii_case(&vard)) {
        return Err(Fel::regel(format!(
            "Hämtning från '{vard}' nekas – bara GitHubs adresser tillåts"
        )));
    }
    Ok(url)
}

fn bygg_klient() -> Result<reqwest::Client, Fel> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(120))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(format!("grundbok/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| Fel::regel(format!("Kunde inte skapa HTTP-klient: {e}")))
}

/// Hämtar en resurs från en tillåten GitHub-adress, följer högst 5 omdirigeringar (och kontrollerar varje mål)
/// samt stoppar vid `max_bytes`.
async fn hamta_begransad(
    klient: &reqwest::Client,
    kalla: &GitHubKalla,
    start_url: &str,
    max_bytes: u64,
    accept: &str,
) -> Result<Vec<u8>, Fel> {
    let api_vard = reqwest::Url::parse(&kalla.api_bas)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase));
    let mut aktuell = validera_url(kalla, start_url)?;
    for _ in 0..=MAX_OMDIRIGERINGAR {
        let mut req = klient
            .get(aktuell.clone())
            .header(header::ACCEPT, accept);
        if let (Some(token), Some(forvantad_vard), Some(aktuell_vard)) = (
            kalla.github_token.as_deref(),
            api_vard.as_deref(),
            aktuell.host_str().map(str::to_ascii_lowercase),
        ) {
            if aktuell_vard == forvantad_vard {
                req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
            }
        }
        let resp = req
            .send()
            .await
            .map_err(|e| Fel::regel(format!("Kunde inte hämta från GitHub: {e}")))?;
        let status = resp.status();
        if status.is_redirection() {
            let loc = resp
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| Fel::regel("Omdirigering från GitHub saknar adress"))?;
            let nasta = aktuell
                .join(loc)
                .map_err(|_| Fel::regel("Ogiltig omdirigeringsadress från GitHub"))?;
            aktuell = validera_url(kalla, nasta.as_str())?;
            continue;
        }
        if !status.is_success() {
            return Err(Fel::regel(format!(
                "GitHub svarade med HTTP {} vid hämtning av {}",
                status.as_u16(),
                aktuell.path()
            )));
        }
        if let Some(len) = resp.content_length() {
            if len > max_bytes {
                return Err(Fel::regel(format!(
                    "Filen är för stor ({len} byte, gränsen är {max_bytes} byte)"
                )));
            }
        }
        let mut buf = Vec::new();
        let mut resp = resp;
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| Fel::regel(format!("Hämtningen från GitHub avbröts: {e}")))?
        {
            if (buf.len() as u64) + (chunk.len() as u64) > max_bytes {
                return Err(Fel::regel(format!(
                    "Filen överskrider storleksgränsen ({max_bytes} byte)"
                )));
            }
            buf.extend_from_slice(&chunk);
        }
        return Ok(buf);
    }
    Err(Fel::regel("För många omdirigeringar från GitHub"))
}

async fn hamta_release_och_manifest(
    klient: &reqwest::Client,
    kalla: &GitHubKalla,
    agare: &str,
    projekt: &str,
) -> Result<(u64, GhRelease, PluginManifest, SystemPaket), Fel> {
    let bas = kalla.api_bas.trim_end_matches('/');
    let repo_bytes = hamta_begransad(
        klient,
        kalla,
        &format!("{bas}/repos/{agare}/{projekt}"),
        MAX_MANIFEST_BYTES,
        "application/vnd.github+json",
    )
    .await?;
    let gh_repo: GhRepo = serde_json::from_slice(&repo_bytes)
        .map_err(|_| Fel::regel("Kunde inte tolka svaret från GitHub för projektet"))?;

    let rel_bytes = hamta_begransad(
        klient,
        kalla,
        &format!("{bas}/repos/{agare}/{projekt}/releases/latest"),
        MAX_MANIFEST_BYTES,
        "application/vnd.github+json",
    )
    .await?;
    let release: GhRelease = serde_json::from_slice(&rel_bytes)
        .map_err(|_| Fel::regel("Projektet har ingen giltig GitHub-release"))?;

    let manifest_asset = release
        .assets
        .iter()
        .find(|a| a.name == "grundbok-plugin.json")
        .ok_or_else(|| Fel::regel("Releasen saknar filen grundbok-plugin.json"))?;
    let manifest_bytes = hamta_begransad(
        klient,
        kalla,
        &manifest_asset.browser_download_url,
        MAX_MANIFEST_BYTES,
        "application/octet-stream",
    )
    .await?;
    let manifest: PluginManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| Fel::regel(format!("grundbok-plugin.json gick inte att tolka: {e}")))?;
    validera_manifest(&manifest, &kalla.grundbok_version)?;

    let paket = manifest
        .system
        .get(&kalla.system)
        .cloned()
        .ok_or_else(|| {
            Fel::regel(format!(
                "Pluginet saknar paket för ditt system ({})",
                kalla.system
            ))
        })?;
    Ok((gh_repo.id, release, manifest, paket))
}

/// Hämtar och kontrollerar manifestet från senaste GitHub-releasen utan att ladda ner något program.
pub async fn granska_release(
    kalla: &GitHubKalla,
    repo_in: &str,
) -> Result<InstallationsForhandsvisning, Fel> {
    let (agare, projekt) = tolka_repo(repo_in)?;
    let klient = bygg_klient()?;
    let (repo_id, _, manifest, _) = hamta_release_och_manifest(&klient, kalla, &agare, &projekt).await?;
    Ok(InstallationsForhandsvisning {
        repo: format!("{agare}/{projekt}"),
        officiell: ar_officiell(&agare),
        agare,
        projekt,
        github_repo_id: repo_id,
        system: kalla.system.clone(),
        varning: INSTALLATIONS_VARNING.to_string(),
        manifest,
    })
}

/// Packar upp en zip-fil säkert till `mal_dir` (nekas vid `..`, symlänkar, för många filer eller zip-bomb).
fn packa_upp_sakert(
    zip_bytes: &[u8],
    mal_dir: &Path,
    startprogram: &str,
    max_uppackad: u64,
) -> Result<(), Fel> {
    let cursor = std::io::Cursor::new(zip_bytes);
    let mut arkiv = zip::ZipArchive::new(cursor)
        .map_err(|_| Fel::regel("Pluginpaketet är ingen giltig zip-fil"))?;
    if arkiv.len() > MAX_FILER {
        return Err(Fel::regel("Pluginpaketet innehåller för många filer"));
    }
    std::fs::create_dir_all(mal_dir)?;
    let mut total_bytes: u64 = 0;

    for i in 0..arkiv.len() {
        let mut entry = arkiv
            .by_index(i)
            .map_err(|_| Fel::regel("Kunde inte läsa en fil i pluginpaketet"))?;
        let raw_name = entry.name().to_string();
        let rel = Path::new(&raw_name);
        if rel.is_absolute()
            || rel
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
        {
            return Err(Fel::regel(format!(
                "Pluginpaketet innehåller en otillåten sökväg: {raw_name}"
            )));
        }
        // Neka symlänkar
        if entry.is_symlink() || entry.unix_mode().is_some_and(|mode| (mode & 0o170000) == 0o120000) {
            return Err(Fel::regel(format!(
                "Pluginpaketet innehåller en symbolisk länk som nekas: {raw_name}"
            )));
        }
        let mal = mal_dir.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&mal)?;
            continue;
        }
        if let Some(parent) = mal.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut ut = std::fs::File::create(&mal)?;
        let mut buf = [0u8; 8192];
        loop {
            let n = entry
                .read(&mut buf)
                .map_err(|_| Fel::regel("Kunde inte packa upp en fil i pluginpaketet"))?;
            if n == 0 {
                break;
            }
            total_bytes = total_bytes.saturating_add(n as u64);
            if total_bytes > max_uppackad {
                return Err(Fel::regel(format!(
                    "Pluginpaketet är för stort uppackat (gränsen är {max_uppackad} byte)"
                )));
            }
            ut.write_all(&buf[..n])?;
        }
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            let perm = mode & 0o777;
            if perm != 0 {
                let _ = std::fs::set_permissions(&mal, std::fs::Permissions::from_mode(perm));
            }
        }
    }

    let start_fil = mal_dir.join(startprogram);
    if !start_fil.is_file() {
        return Err(Fel::regel(format!(
            "Startprogrammet '{startprogram}' saknas i pluginpaketet"
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&start_fil, std::fs::Permissions::from_mode(0o755));
    }
    Ok(())
}

fn kopiera_katalog(fran: &Path, till: &Path) -> Result<(), Fel> {
    if !fran.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(till)?;
    for entry in std::fs::read_dir(fran)? {
        let entry = entry?;
        let typ = entry.file_type()?;
        let mal = till.join(entry.file_name());
        if typ.is_dir() {
            kopiera_katalog(&entry.path(), &mal)?;
        } else if typ.is_file() {
            std::fs::copy(entry.path(), mal)?;
        }
    }
    Ok(())
}

pub fn plugin_rot(data_dir: &Path) -> PathBuf {
    data_dir.join("plugins")
}

/// Läser `installerat.json` för ett installerat plugin.
pub fn hamta_installerat(data_dir: &Path, namn: &str) -> Result<InstalleratPlugin, Fel> {
    validera_pluginnamn(namn)?;
    let fil = plugin_rot(data_dir).join(namn).join("installerat.json");
    if !fil.exists() {
        return Err(Fel::saknas(format!("Pluginet '{namn}' är inte installerat")));
    }
    let text = std::fs::read_to_string(&fil)?;
    serde_json::from_str(&text).map_err(|_| Fel::regel("Kunde inte läsa installerat.json för pluginet"))
}

/// Listar alla installerade plugin i `<data_dir>/plugins/`.
pub fn lista(data_dir: &Path) -> Result<Vec<InstalleratPlugin>, Fel> {
    let rot = plugin_rot(data_dir);
    if !rot.exists() {
        return Ok(Vec::new());
    }
    let mut ut = Vec::new();
    for entry in std::fs::read_dir(&rot)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let meta = entry.path().join("installerat.json");
        if meta.is_file() {
            if let Ok(text) = std::fs::read_to_string(&meta) {
                if let Ok(info) = serde_json::from_str::<InstalleratPlugin>(&text) {
                    ut.push(info);
                }
            }
        }
    }
    ut.sort_by(|a, b| a.namn.cmp(&b.namn));
    Ok(ut)
}

async fn ladda_ner_och_packa_upp(
    klient: &reqwest::Client,
    kalla: &GitHubKalla,
    release: &GhRelease,
    paket: &SystemPaket,
    plugin_dir: &Path,
    version: &str,
) -> Result<(), Fel> {
    let asset = release
        .assets
        .iter()
        .find(|a| a.name == paket.fil)
        .ok_or_else(|| Fel::regel(format!("Releasen saknar paketfilen '{}'", paket.fil)))?;
    if asset.size > kalla.max_zip_bytes {
        return Err(Fel::regel(format!(
            "Paketfilen är för stor ({} byte, gränsen är {} byte)",
            asset.size, kalla.max_zip_bytes
        )));
    }
    let zip_bytes = hamta_begransad(
        klient,
        kalla,
        &asset.browser_download_url,
        kalla.max_zip_bytes,
        "application/octet-stream",
    )
    .await?;

    let faktisk_sha = hex::encode(Sha256::digest(&zip_bytes));
    if !faktisk_sha.eq_ignore_ascii_case(&paket.sha256) {
        return Err(Fel::regel(format!(
            "Kontrollsumman (SHA-256) för '{}' stämmer inte",
            paket.fil
        )));
    }

    std::fs::create_dir_all(plugin_dir)?;
    let tmp_dir = plugin_dir.join(format!(".tmp-{}", uuid::Uuid::new_v4().simple()));
    let resultat = packa_upp_sakert(&zip_bytes, &tmp_dir, &paket.startprogram, kalla.max_uppackad_bytes);
    if let Err(e) = resultat {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(e);
    }

    let slut_dir = plugin_dir.join(version);
    if slut_dir.exists() {
        std::fs::remove_dir_all(&slut_dir)?;
    }
    std::fs::rename(&tmp_dir, &slut_dir)?;
    std::fs::create_dir_all(plugin_dir.join("data"))?;
    Ok(())
}

/// Installerar ett plugin från GitHub i `<data_dir>/plugins/<namn>/<version>/`.
pub async fn installera(
    data_dir: &Path,
    kalla: &GitHubKalla,
    repo_in: &str,
    bekrafta_tredjepart: bool,
) -> Result<InstalleratPlugin, Fel> {
    let (agare, projekt) = tolka_repo(repo_in)?;
    let officiell = ar_officiell(&agare);
    if !officiell && !bekrafta_tredjepart {
        return Err(Fel::regel(
            "Tredjepartsplugin kräver en uttrycklig bekräftelse innan det laddas ner och installeras",
        ));
    }
    let klient = bygg_klient()?;
    let (repo_id, release, manifest, paket) =
        hamta_release_och_manifest(&klient, kalla, &agare, &projekt).await?;
    let plugin_dir = plugin_rot(data_dir).join(&manifest.namn);
    if plugin_dir.join("installerat.json").exists() {
        return Err(Fel::konflikt(format!(
            "Pluginet '{}' är redan installerat. Använd uppdatera i stället.",
            manifest.namn
        )));
    }

    ladda_ner_och_packa_upp(&klient, kalla, &release, &paket, &plugin_dir, &manifest.version).await?;

    let info = InstalleratPlugin {
        namn: manifest.namn,
        titel: manifest.titel,
        version: manifest.version,
        tidigare_version: None,
        repo: format!("{agare}/{projekt}"),
        github_repo_id: repo_id,
        officiell,
        ratter: manifest.ratter,
        former: manifest.former,
        startprogram: paket.startprogram,
        installerad: Utc::now().to_rfc3339(),
        uppdaterad: None,
    };
    std::fs::write(plugin_dir.join("installerat.json"), serde_json::to_string_pretty(&info)?)?;
    Ok(info)
}

/// Uppdaterar ett installerat plugin på begäran. Kontrollerar GitHub-projektets numeriska id
/// (skydd mot övertaget namn) och kopierar `data/` före uppdateringen så den gamla versionen kan användas igen.
pub async fn uppdatera(
    data_dir: &Path,
    kalla: &GitHubKalla,
    namn: &str,
) -> Result<InstalleratPlugin, Fel> {
    let gammalt = hamta_installerat(data_dir, namn)?;
    let (agare, projekt) = tolka_repo(&gammalt.repo)?;
    let klient = bygg_klient()?;
    let (repo_id, release, manifest, paket) =
        hamta_release_och_manifest(&klient, kalla, &agare, &projekt).await?;
    if repo_id != gammalt.github_repo_id {
        return Err(Fel::regel(format!(
            "GitHub-projektet '{}' har bytt id (tidigare {}, nu {}). Uppdateringen nekas som skydd mot övertaget projektnamn.",
            gammalt.repo, gammalt.github_repo_id, repo_id
        )));
    }
    if manifest.namn != gammalt.namn {
        return Err(Fel::regel("Pluginnamnet i releasen stämmer inte med det installerade pluginet"));
    }

    let plugin_dir = plugin_rot(data_dir).join(&gammalt.namn);
    // Säkerhetskopiera data och installerat.json innan ny version installeras
    let backup_dir = plugin_dir.join(format!("data-backup-{}", gammalt.version));
    if backup_dir.exists() {
        std::fs::remove_dir_all(&backup_dir)?;
    }
    kopiera_katalog(&plugin_dir.join("data"), &backup_dir)?;
    let meta_backup = plugin_dir.join(format!("installerat-backup-{}.json", gammalt.version));
    std::fs::write(&meta_backup, serde_json::to_string_pretty(&gammalt)?)?;

    ladda_ner_och_packa_upp(&klient, kalla, &release, &paket, &plugin_dir, &manifest.version).await?;

    let uppdaterat = InstalleratPlugin {
        namn: manifest.namn,
        titel: manifest.titel,
        version: manifest.version,
        tidigare_version: Some(gammalt.version),
        repo: gammalt.repo,
        github_repo_id: gammalt.github_repo_id,
        officiell: gammalt.officiell,
        ratter: manifest.ratter,
        former: manifest.former,
        startprogram: paket.startprogram,
        installerad: gammalt.installerad,
        uppdaterad: Some(Utc::now().to_rfc3339()),
    };
    std::fs::write(plugin_dir.join("installerat.json"), serde_json::to_string_pretty(&uppdaterat)?)?;
    Ok(uppdaterat)
}

/// Återställer ett plugin till sin föregående version och dess kopierade `data/`-katalog
/// när en ny version inte går att starta.
pub fn rulla_tillbaka(data_dir: &Path, namn: &str) -> Result<InstalleratPlugin, Fel> {
    let nuvarande = hamta_installerat(data_dir, namn)?;
    let gammal_ver = nuvarande
        .tidigare_version
        .clone()
        .ok_or_else(|| Fel::regel("Det finns ingen tidigare version att återgå till"))?;
    let plugin_dir = plugin_rot(data_dir).join(namn);
    let gammal_dir = plugin_dir.join(&gammal_ver);
    if !gammal_dir.is_dir() {
        return Err(Fel::saknas(format!(
            "Den tidigare versionen '{gammal_ver}' finns inte längre på disk"
        )));
    }

    let backup_dir = plugin_dir.join(format!("data-backup-{gammal_ver}"));
    if backup_dir.is_dir() {
        let data = plugin_dir.join("data");
        if data.exists() {
            std::fs::remove_dir_all(&data)?;
        }
        kopiera_katalog(&backup_dir, &data)?;
    }

    let meta_backup = plugin_dir.join(format!("installerat-backup-{gammal_ver}.json"));
    let mut aterstalld = if meta_backup.is_file() {
        let text = std::fs::read_to_string(&meta_backup)?;
        serde_json::from_str::<InstalleratPlugin>(&text).unwrap_or_else(|_| InstalleratPlugin {
            version: gammal_ver.clone(),
            tidigare_version: None,
            ..nuvarande.clone()
        })
    } else {
        InstalleratPlugin {
            version: gammal_ver.clone(),
            tidigare_version: None,
            ..nuvarande.clone()
        }
    };
    aterstalld.version = gammal_ver;
    aterstalld.tidigare_version = None;
    std::fs::write(
        plugin_dir.join("installerat.json"),
        serde_json::to_string_pretty(&aterstalld)?,
    )?;
    Ok(aterstalld)
}

/// Tar bort ett installerat plugin. Data i `<data_dir>/plugins/<namn>/data/` behålls om inte `ta_bort_data` är `true`.
pub fn ta_bort(data_dir: &Path, namn: &str, ta_bort_data: bool) -> Result<(), Fel> {
    let _ = hamta_installerat(data_dir, namn)?;
    let plugin_dir = plugin_rot(data_dir).join(namn);
    if ta_bort_data {
        std::fs::remove_dir_all(&plugin_dir)?;
        return Ok(());
    }
    for entry in std::fs::read_dir(&plugin_dir)? {
        let entry = entry?;
        let filnamn = entry.file_name();
        if filnamn == "data" {
            continue;
        }
        let p = entry.path();
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(p)?;
        } else {
            std::fs::remove_file(p)?;
        }
    }
    Ok(())
}
