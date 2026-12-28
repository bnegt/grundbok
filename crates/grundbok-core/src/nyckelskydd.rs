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

use std::fmt;
use std::path::{Path, PathBuf};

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

/// Hanterar kryptering och dekryptering av sparade AI-nycklar med en 256-bitars huvudnyckel.
#[derive(Clone)]
pub struct Nyckelskydd {
    nyckel: [u8; NYCKEL_LANGD],
}

impl fmt::Debug for Nyckelskydd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Nyckelskydd([skyddad])")
    }
}

impl Nyckelskydd {
    /// Skapar en tillfällig slumpad huvudnyckel i minnet (för in-memory-databaser i tester).
    pub fn slumpad() -> Self {
        let mut nyckel = [0u8; NYCKEL_LANGD];
        rand::rngs::OsRng.fill_bytes(&mut nyckel);
        Self { nyckel }
    }

    /// Skapar ett nyckelskydd med en given 32-byte-nyckel (för tester).
    pub fn fran_nyckel(nyckel: [u8; NYCKEL_LANGD]) -> Self {
        Self { nyckel }
    }

    /// Laddar eller skapar huvudnyckeln på standardplatsen utanför datakatalogen.
    pub fn ladda_eller_skapa() -> Result<Self> {
        let sokvag = standard_nyckelfil();
        Self::fran_fil(&sokvag)
    }

    /// Laddar huvudnyckeln från en specifik fil, eller skapar en ny om filen saknas.
    pub fn fran_fil(sokvag: &Path) -> Result<Self> {
        if sokvag.exists() {
            let ra = std::fs::read(sokvag)?;
            return Self::avkoda_nyckelfil(&ra);
        }
        let skydd = Self::slumpad();
        match spara_nyckelfil(sokvag, &skydd.nyckel) {
            Ok(()) => Ok(skydd),
            Err(Fel::Io(e)) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // En annan process hann skapa nyckelfilen samtidigt
                let ra = std::fs::read(sokvag)?;
                Self::avkoda_nyckelfil(&ra)
            }
            Err(e) => Err(e),
        }
    }

    fn avkoda_nyckelfil(ra: &[u8]) -> Result<Self> {
        #[cfg(windows)]
        let klart = dpapi_avskydda(ra)?;
        #[cfg(not(windows))]
        let klart = ra.to_vec();

        if klart.len() != NYCKEL_LANGD {
            return Err(Fel::regel(
                "Krypteringsnyckeln för AI-nycklar har fel längd och kan inte läsas",
            ));
        }
        let mut nyckel = [0u8; NYCKEL_LANGD];
        nyckel.copy_from_slice(&klart);
        Ok(Self { nyckel })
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
        let cipher = XChaCha20Poly1305::new((&self.nyckel).into());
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
        let cipher = XChaCha20Poly1305::new((&self.nyckel).into());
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

fn standard_nyckelfil() -> PathBuf {
    if let Ok(egen) = std::env::var("GRUNDBOK_NYCKELFIL") {
        let ren = egen.trim();
        if !ren.is_empty() {
            return PathBuf::from(ren);
        }
    }
    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            if !appdata.trim().is_empty() {
                return PathBuf::from(appdata).join("Grundbok").join("ai.key");
            }
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            if !xdg.trim().is_empty() {
                return PathBuf::from(xdg).join("grundbok").join("ai.key");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            if !home.trim().is_empty() {
                return PathBuf::from(home).join(".config").join("grundbok").join("ai.key");
            }
        }
    }
    tracing::warn!("Hittade ingen användarkonfigurationskatalog för AI-nyckelfilen; använder temporär katalog");
    std::env::temp_dir().join("grundbok-ai.key")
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

    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut fil = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(sokvag)?;
        fil.write_all(&att_skriva)?;
        fil.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(sokvag, &att_skriva)?;
    }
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
}
