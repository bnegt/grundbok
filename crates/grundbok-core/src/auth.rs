//! Autentisering, lösenordshashning (Argon2id) och API-nycklar.

use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use rand::RngCore;
use sha2::{Digest, Sha256};

use crate::types::{Fel, Result};

/// Hashar ett lösenord med Argon2id.
pub fn hash_password(password: &str) -> Result<String> {
    if password.len() < 8 {
        return Err(Fel::regel("Lösenordet måste vara minst 8 tecken"));
    }
    let salt = SaltString::generate(&mut OsRng);
    let argon2 = Argon2::default();
    let hash = argon2
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| Fel::regel(format!("Kunde inte hasha lösenord: {e}")))?;
    Ok(hash.to_string())
}

/// Verifierar ett lösenord mot en Argon2id-hash.
pub fn verify_password(password: &str, hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Genererar en ny API-nyckel (`gb_<hex>`), dess prefix och dess SHA-256-hash.
pub fn generate_api_key() -> (String, String, String) {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let raw = format!("gb_{}", hex::encode(bytes));
    let prefix = raw[..11].to_string();
    let key_hash = hash_token(&raw);
    (raw, prefix, key_hash)
}

/// En kod som är lätt att skriva av: tre grupper om fyra tecken, utan sådana som liknar varandra. 60 bitar slump.
pub fn slumpkod() -> String {
    const TECKEN: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut bytes = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    // 256 är jämnt delbart med 32, så alla tecken är lika sannolika
    let tecken: Vec<char> = bytes.iter().map(|b| char::from(TECKEN[usize::from(b % 32)])).collect();
    tecken.chunks(4).map(|g| g.iter().collect::<String>()).collect::<Vec<_>>().join("-")
}

/// SHA-256-hash av en token/API-nyckel för säker databaslagring.
pub fn hash_token(token: &str) -> String {
    let mut h = Sha256::new();
    h.update(token.as_bytes());
    hex::encode(h.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_hash_and_verify() {
        let h = hash_password("hemligt-losen-123").unwrap();
        assert!(verify_password("hemligt-losen-123", &h));
        assert!(!verify_password("fel-losen", &h));
    }

    #[test]
    fn api_key_generation() {
        let (raw, prefix, hash) = generate_api_key();
        assert!(raw.starts_with("gb_"));
        assert_eq!(prefix.len(), 11);
        assert_eq!(hash_token(&raw), hash);
    }
}
