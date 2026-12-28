//! Autentiserad kryptering (XChaCha20-Poly1305) av sparade API-nycklar till AI-tjänster.
//!
//! Varje nyckel binds via AAD till företagets id och leverantören, så att en krypterad text
//! inte kan flyttas till en annan rad eller ett annat företag.
//!
//! Huvudnyckeln lagras utanför datakatalogen så att en kopia av databasen inte räcker för
//! att läsa nycklarna:
//! - Om `GRUNDBOK_NYCKELFIL` är satt används den filen.
//! - På Windows skyddas nyckelfilen med operativsystemets DPAPI (`CryptProtectData`).
//! - På Linux/macOS sparas nyckelfilen under `$XDG_CONFIG_HOME/grundbok/ai.key`
//!   (annars `~/.config/grundbok/ai.key`) med rättigheterna `0600` (katalog `0700`).
//!
//! Filen läses först när en sparad nyckel ska användas och skapas först när en nyckel ska sparas.
//! Den som inte har sparat någon AI-nyckel påverkas alltså inte av att filen inte går att skapa.

use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use rand::RngCore;
use secrecy::SecretString;

use crate::types::{Fel, Result};

/// Prefix som markerar att ett fält i `ai_installning.api_nyckel` är krypterat med version 1.
pub const PREFIX: &str = "enc:v1:";
const NYCKEL_LANGD: usize = 32;
const NONCE_LANGD: usize = 24;

/// Resultat när en sparad API-nyckel läses ur databasen.
#[derive(Clone)]
pub enum Dekryptering {
    /// Ingen nyckel är sparad.
    Tom,
    /// Nyckeln kunde dekrypteras (eller låg ännu i klartext före uppgradering).
    Klartext(SecretString),
    /// Nyckeln kunde inte dekrypteras (t.ex. efter flytt/återställning på en annan dator).
    Olaslig,
}

type Nyckel = [u8; NYCKEL_LANGD];

/// Hanterar kryptering och dekryptering av sparade AI-nycklar med en 256-bitars huvudnyckel.
#[derive(Clone)]
pub struct Nyckelskydd {
    /// Huvudnyckelns fil. `None` om ingen lämplig plats finns.
    fil: Option<PathBuf>,
    /// Tom tills nyckeln har behövts. Låset gör att den bara skapas en gång.
    nyckel: Arc<Mutex<Option<Nyckel>>>,
}

impl fmt::Debug for Nyckelskydd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Nyckelskydd([skyddad])")
    }
}

impl Nyckelskydd {
    /// Skapar en tillfällig slumpad huvudnyckel i minnet (för in-memory-databaser i tester).
    pub fn slumpad() -> Self {
        Self::fran_nyckel(slumpa())
    }

    /// Skapar ett nyckelskydd med en given 32-byte-nyckel (för tester).
    pub fn fran_nyckel(nyckel: Nyckel) -> Self {
        Self { fil: None, nyckel: Arc::new(Mutex::new(Some(nyckel))) }
    }

    /// Huvudnyckeln på standardplatsen utanför datakatalogen. Filen rörs inte förrän den behövs.
    pub fn standard() -> Self {
        Self { fil: standard_nyckelfil(), nyckel: Arc::default() }
    }

    /// Huvudnyckeln i en viss fil. Filen rörs inte förrän den behövs.
    pub fn fran_fil(sokvag: impl Into<PathBuf>) -> Self {
        Self { fil: Some(sokvag.into()), nyckel: Arc::default() }
    }

    /// Läser huvudnyckeln. Saknas filen skapas den om `skapa` är satt.
    fn huvudnyckel(&self, skapa: bool) -> Result<Nyckel> {
        let mut nyckel = self.nyckel.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(n) = *nyckel {
            return Ok(n);
        }
        let Some(fil) = &self.fil else {
            return Err(Fel::regel(
                "Det finns ingen plats för krypteringsnyckeln till AI-nycklar. \
                 Ange en fil med miljövariabeln GRUNDBOK_NYCKELFIL.",
            ));
        };
        let n = las_eller_skapa(fil, skapa).map_err(|e| {
            Fel::regel(format!(
                "Krypteringsnyckeln för AI-nycklar går inte att {} i {}: {e}. \
                 Kontrollera filen, eller ange en annan med miljövariabeln GRUNDBOK_NYCKELFIL.",
                if skapa { "läsa eller skapa" } else { "läsa" },
                fil.display()
            ))
        })?;
        *nyckel = Some(n);
        Ok(n)
    }

    /// Ser till att det går att kryptera. Skapar huvudnyckeln om den saknas.
    pub fn forbered(&self) -> Result<()> {
        self.huvudnyckel(true).map(|_| ())
    }

    /// Returnerar `true` om värdet redan är krypterat.
    pub fn ar_krypterad(varde: &str) -> bool {
        varde.starts_with(PREFIX)
    }

    fn aad(foretag_id: i64, leverantor: &str) -> String {
        format!("grundbok:ai_installning:v1:{foretag_id}:{leverantor}")
    }

    /// Krypterar en API-nyckel bunden till `(foretag_id, leverantor)`. Tom sträng ger tom sträng.
    pub fn kryptera(&self, foretag_id: i64, leverantor: &str, klartext: &str) -> Result<String> {
        let ren = klartext.trim();
        if ren.is_empty() {
            return Ok(String::new());
        }
        let cipher = XChaCha20Poly1305::new((&self.huvudnyckel(true)?).into());
        let mut nonce_bytes = [0u8; NONCE_LANGD];
        rand::rngs::OsRng.fill_bytes(&mut nonce_bytes);
        let nonce = XNonce::from_slice(&nonce_bytes);
        let aad = Self::aad(foretag_id, leverantor);
        let krypterat = cipher
            .encrypt(
                nonce,
                Payload {
                    msg: ren.as_bytes(),
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| Fel::regel("Kunde inte kryptera API-nyckeln"))?;
        let mut buf = Vec::with_capacity(NONCE_LANGD + krypterat.len());
        buf.extend_from_slice(&nonce_bytes);
        buf.extend_from_slice(&krypterat);
        Ok(format!("{PREFIX}{}", base64::engine::general_purpose::STANDARD.encode(buf)))
    }

    /// Dekrypterar en sparad API-nyckel. Misslyckas aldrig med ett fel som stoppar starten;
    /// returnerar i stället [`Dekryptering::Olaslig`].
    pub fn dekryptera(&self, foretag_id: i64, leverantor: &str, varde: &str) -> Dekryptering {
        let ren = varde.trim();
        if ren.is_empty() {
            return Dekryptering::Tom;
        }
        let Some(rest) = ren.strip_prefix(PREFIX) else {
            // Gammalt klartextvärde som inte hunnit migreras ännu
            return Dekryptering::Klartext(SecretString::from(ren.to_string()));
        };
        let Ok(buf) = base64::engine::general_purpose::STANDARD.decode(rest) else {
            return Dekryptering::Olaslig;
        };
        if buf.len() <= NONCE_LANGD {
            return Dekryptering::Olaslig;
        }
        let (nonce_bytes, chiffertext) = buf.split_at(NONCE_LANGD);
        let huvudnyckel = match self.huvudnyckel(false) {
            Ok(n) => n,
            Err(e) => {
                tracing::warn!("{e}");
                return Dekryptering::Olaslig;
            }
        };
        let cipher = XChaCha20Poly1305::new((&huvudnyckel).into());
        let nonce = XNonce::from_slice(nonce_bytes);
        let aad = Self::aad(foretag_id, leverantor);
        match cipher.decrypt(
            nonce,
            Payload {
                msg: chiffertext,
                aad: aad.as_bytes(),
            },
        ) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(s) if !s.trim().is_empty() => Dekryptering::Klartext(SecretString::from(s)),
                _ => Dekryptering::Olaslig,
            },
            Err(_) => Dekryptering::Olaslig,
        }
    }
}

fn slumpa() -> Nyckel {
    let mut nyckel = [0u8; NYCKEL_LANGD];
    rand::rngs::OsRng.fill_bytes(&mut nyckel);
    nyckel
}

fn las_eller_skapa(sokvag: &Path, skapa: bool) -> Result<Nyckel> {
    match std::fs::read(sokvag) {
        Ok(ra) => return avkoda_nyckelfil(&ra),
        Err(e) if skapa && e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let nyckel = slumpa();
    match spara_nyckelfil(sokvag, &nyckel) {
        Ok(()) => Ok(nyckel),
        Err(Fel::Io(e)) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            // En annan process hann skapa nyckelfilen samtidigt
            avkoda_nyckelfil(&std::fs::read(sokvag)?)
        }
        Err(e) => Err(e),
    }
}

fn avkoda_nyckelfil(ra: &[u8]) -> Result<Nyckel> {
    #[cfg(windows)]
    let klart = dpapi_avskydda(ra)?;
    #[cfg(windows)]
    let ra = klart.as_slice();

    Nyckel::try_from(ra).map_err(|_| Fel::regel("filen har fel längd"))
}

fn standard_nyckelfil() -> Option<PathBuf> {
    if let Ok(egen) = std::env::var("GRUNDBOK_NYCKELFIL") {
        let ren = egen.trim();
        if !ren.is_empty() {
            return Some(PathBuf::from(ren));
        }
    }
    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            if !appdata.trim().is_empty() {
                return Some(PathBuf::from(appdata).join("Grundbok").join("ai.key"));
            }
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            if !xdg.trim().is_empty() {
                return Some(PathBuf::from(xdg).join("grundbok").join("ai.key"));
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            if !home.trim().is_empty() {
                return Some(PathBuf::from(home).join(".config").join("grundbok").join("ai.key"));
            }
        }
    }
    None
}

fn spara_nyckelfil(sokvag: &Path, nyckel: &[u8; NYCKEL_LANGD]) -> Result<()> {
    if let Some(foralder) = sokvag.parent() {
        if !foralder.as_os_str().is_empty() {
            std::fs::create_dir_all(foralder)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(foralder, std::fs::Permissions::from_mode(0o700));
            }
        }
    }
    #[cfg(windows)]
    let att_skriva = dpapi_skydda(nyckel)?;
    #[cfg(not(windows))]
    let att_skriva = nyckel.to_vec();

    // Skrivs färdig vid sidan av, så att en annan process aldrig läser en halv nyckel.
    // Finns filen redan ligger den kvar orörd och felet blir AlreadyExists.
    let katalog = sokvag.parent().filter(|k| !k.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut ny = tempfile::NamedTempFile::new_in(katalog)?;
    ny.write_all(&att_skriva)?;
    ny.as_file().sync_all()?;
    ny.persist_noclobber(sokvag).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(windows)]
mod dpapi {
    use std::ffi::c_void;
    use std::ptr;

    use crate::types::{Fel, Result};

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            data_in: *const DataBlob,
            data_descr: *const u16,
            optional_entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt_struct: *const c_void,
            flags: u32,
            data_out: *mut DataBlob,
        ) -> i32;

        fn CryptUnprotectData(
            data_in: *const DataBlob,
            data_descr: *mut *mut u16,
            optional_entropy: *const DataBlob,
            reserved: *mut c_void,
            prompt_struct: *const c_void,
            flags: u32,
            data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(hmem: *mut c_void) -> *mut c_void;
    }

    pub fn skydda(data: &[u8]) -> Result<Vec<u8>> {
        let in_blob = DataBlob {
            cb_data: u32::try_from(data.len()).map_err(|_| Fel::regel("Nyckeldata är för stor"))?,
            pb_data: data.as_ptr() as *mut u8,
        };
        let mut out_blob = DataBlob { cb_data: 0, pb_data: ptr::null_mut() };
        let ok = unsafe {
            CryptProtectData(
                &in_blob,
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 {
            return Err(Fel::regel("Windows DPAPI kunde inte skydda krypteringsnyckeln"));
        }
        let ut = unsafe { std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize).to_vec() };
        unsafe {
            LocalFree(out_blob.pb_data as *mut c_void);
        }
        Ok(ut)
    }

    pub fn avskydda(data: &[u8]) -> Result<Vec<u8>> {
        let in_blob = DataBlob {
            cb_data: u32::try_from(data.len()).map_err(|_| Fel::regel("Nyckeldata är för stor"))?,
            pb_data: data.as_ptr() as *mut u8,
        };
        let mut out_blob = DataBlob { cb_data: 0, pb_data: ptr::null_mut() };
        let ok = unsafe {
            CryptUnprotectData(
                &in_blob,
                ptr::null_mut(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 {
            return Err(Fel::regel("Windows DPAPI kunde inte läsa krypteringsnyckeln"));
        }
        let ut = unsafe { std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize).to_vec() };
        unsafe {
            LocalFree(out_blob.pb_data as *mut c_void);
        }
        Ok(ut)
    }
}

#[cfg(windows)]
use dpapi::{avskydda as dpapi_avskydda, skydda as dpapi_skydda};

#[cfg(test)]
mod tests {
    use secrecy::ExposeSecret;

    use super::*;

    #[test]
    fn kryptering_binder_foretag_och_leverantor() {
        let skydd = Nyckelskydd::slumpad();
        let chiffer = skydd.kryptera(1, "claude", "sk-ant-hemlig-123").unwrap();
        assert!(Nyckelskydd::ar_krypterad(&chiffer));
        assert!(!chiffer.contains("sk-ant-hemlig-123"));

        // Rätt företag och leverantör -> dekrypteras
        match skydd.dekryptera(1, "claude", &chiffer) {
            Dekryptering::Klartext(s) => assert_eq!(s.expose_secret(), "sk-ant-hemlig-123"),
            _ => panic!("borde dekrypteras"),
        }

        // Flyttad till annat företag -> nekas
        assert!(matches!(skydd.dekryptera(2, "claude", &chiffer), Dekryptering::Olaslig));
        // Flyttad till annan leverantör -> nekas
        assert!(matches!(skydd.dekryptera(1, "codex", &chiffer), Dekryptering::Olaslig));
        // Annan huvudnyckel -> nekas
        let annat = Nyckelskydd::slumpad();
        assert!(matches!(annat.dekryptera(1, "claude", &chiffer), Dekryptering::Olaslig));
    }

    #[test]
    fn filen_skapas_forst_nar_en_nyckel_sparas() {
        let tmp = tempfile::tempdir().unwrap();
        let fil = tmp.path().join("katalog").join("ai.key");
        let skydd = Nyckelskydd::fran_fil(&fil);
        assert!(matches!(skydd.dekryptera(1, "claude", ""), Dekryptering::Tom));
        let annat = Nyckelskydd::slumpad().kryptera(1, "claude", "sk-prov").unwrap();
        assert!(matches!(skydd.dekryptera(1, "claude", &annat), Dekryptering::Olaslig));
        assert!(!fil.exists(), "att läsa får inte skapa filen");

        let chiffer = skydd.kryptera(1, "claude", "sk-prov").unwrap();
        assert!(fil.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&fil).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let igen = Nyckelskydd::fran_fil(&fil);
        assert!(matches!(igen.dekryptera(1, "claude", &chiffer), Dekryptering::Klartext(_)));
    }

    #[test]
    fn felet_namner_filen_och_miljovariabeln() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("fil"), "x").unwrap();
        // En fil i stället för en katalog: går inte att skapa, även för root
        let fil = tmp.path().join("fil").join("ai.key");
        let fel = Nyckelskydd::fran_fil(&fil).kryptera(1, "claude", "sk-prov").unwrap_err().to_string();
        assert!(fel.contains(&fil.display().to_string()) && fel.contains("GRUNDBOK_NYCKELFIL"), "{fel}");

        let trasig = tmp.path().join("trasig.key");
        std::fs::write(&trasig, "kort").unwrap();
        let fel = Nyckelskydd::fran_fil(&trasig).kryptera(1, "claude", "sk-prov").unwrap_err().to_string();
        assert!(fel.contains(&trasig.display().to_string()), "{fel}");
        assert_eq!(std::fs::read(&trasig).unwrap(), b"kort", "en trasig nyckelfil får inte skrivas över");
    }

    #[test]
    fn samtidiga_starter_far_samma_nyckel() {
        for _ in 0..20 {
            let tmp = tempfile::tempdir().unwrap();
            let fil = tmp.path().join("ai.key");
            let tradar: Vec<_> = (0..8)
                .map(|_| {
                    let skydd = Nyckelskydd::fran_fil(&fil);
                    std::thread::spawn(move || skydd.huvudnyckel(true).unwrap())
                })
                .collect();
            let nycklar: Vec<Nyckel> = tradar.into_iter().map(|t| t.join().unwrap()).collect();
            assert!(nycklar.windows(2).all(|n| n[0] == n[1]));
        }
    }
}
