//! Säker fillagring med atomisk skrivning, SHA-256-kontrollsumma och path-traversal-skydd.

use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::types::{Fel, Result};

/// Maximal filstorlek för uppladdade underlag/filer (25 MB).
pub const MAX_FILSTORLEK: usize = 25 * 1024 * 1024;

/// Resultat av en sparad fil.
#[derive(Debug, Clone)]
pub struct SparadFil {
    /// Relativ sökväg inom FileStore (sparas i databasen).
    pub rel_path: String,
    /// SHA-256 i gemener hex (64 tecken).
    pub sha256: String,
    /// Filstorlek i byte.
    pub storlek: u64,
}

/// En fil som väntar på att tas bort.
pub(crate) struct UndanlagdFil {
    full: PathBuf,
    undan: PathBuf,
}

impl UndanlagdFil {
    pub(crate) fn ta_bort(self) -> std::io::Result<()> {
        fs::remove_file(self.undan)
    }

    pub(crate) fn lagg_tillbaka(self) -> std::io::Result<()> {
        fs::rename(self.undan, self.full)
    }
}

/// Lokal fillagring för kvitton, fakturor, bankfiler och bokslut.
#[derive(Debug, Clone)]
pub struct FileStore {
    root: PathBuf,
}

impl FileStore {
    pub fn new(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Beräknar SHA-256 i hex för ett byte-slice.
    pub fn sha256_hex(data: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(data);
        hex::encode(hasher.finalize())
    }

    /// Validerar att en relativ sökväg aldrig kan lämna `root` (path-traversal-skydd).
    pub fn resolve_safe(&self, rel_path: &str) -> Result<PathBuf> {
        let p = Path::new(rel_path);
        if p.is_absolute() {
            return Err(Fel::regel("Ogiltig filsökväg"));
        }
        let mut clean = PathBuf::new();
        for comp in p.components() {
            match comp {
                Component::Normal(c) => clean.push(c),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(Fel::regel("Ogiltig filsökväg"));
                }
            }
        }
        if clean.as_os_str().is_empty() {
            return Err(Fel::regel("Tom filsökväg"));
        }
        Ok(self.root.join(clean))
    }

    /// Sparar bytes atomiskt (tempfil + rename) under `rel_path` och returnerar SHA-256.
    pub fn write_atomic(&self, rel_path: &str, data: &[u8]) -> Result<SparadFil> {
        if data.len() > MAX_FILSTORLEK {
            return Err(Fel::regel("Filen är för stor (max 25 MB)"));
        }
        let full = self.resolve_safe(rel_path)?;
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent)?;
        }
        let sha256 = Self::sha256_hex(data);
        let tmp_name = format!(
            ".tmp-{}-{}",
            uuid::Uuid::new_v4(),
            full.file_name().and_then(|n| n.to_str()).unwrap_or("fil")
        );
        let tmp_path = full.with_file_name(tmp_name);
        {
            let mut f = fs::File::create(&tmp_path)?;
            f.write_all(data)?;
            f.sync_all()?;
        }
        fs::rename(&tmp_path, &full)?;
        Ok(SparadFil {
            rel_path: rel_path.replace('\\', "/"),
            sha256,
            storlek: data.len() as u64,
        })
    }

    /// Döper om en fil som ska tas bort, så att den går att lägga tillbaka om resten misslyckas. `None` om den redan saknas.
    pub(crate) fn lagg_undan(&self, rel_path: &str) -> Result<Option<UndanlagdFil>> {
        let full = self.resolve_safe(rel_path)?;
        let undan = full.with_file_name(format!(
            ".borttagen-{}-{}",
            uuid::Uuid::new_v4(),
            full.file_name().and_then(|n| n.to_str()).unwrap_or("fil")
        ));
        match fs::rename(&full, &undan) {
            Ok(()) => Ok(Some(UndanlagdFil { full, undan })),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Läser en fil och verifierar valfritt dess SHA-256.
    pub fn read_verified(&self, rel_path: &str, expected_sha256: Option<&str>) -> Result<Vec<u8>> {
        let full = self.resolve_safe(rel_path)?;
        let data = fs::read(&full).map_err(|_| Fel::saknas(format!("Filen saknas på disk: {rel_path}")))?;
        if let Some(expected) = expected_sha256 {
            let actual = Self::sha256_hex(&data);
            if actual != expected {
                return Err(Fel::konflikt(format!(
                    "Kontrollsumman stämmer inte för {rel_path} (förväntade {expected}, fick {actual})"
                )));
            }
        }
        Ok(data)
    }

    /// Rensar ett filnamn från farliga tecken.
    pub fn sanitize_filename(name: &str) -> String {
        let base = Path::new(name)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("fil");
        let cleaned: String = base
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if cleaned.is_empty() || cleaned.starts_with('.') {
            format!("fil_{cleaned}")
        } else {
            cleaned
        }
    }
}

/// Kontrollerar att en bild är giltig och inte en decompression bomb (max 100 MP).
pub fn validera_bild(data: &[u8]) -> Result<(u32, u32)> {
    let reader = image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .map_err(|_| Fel::regel("Bilden går inte att läsa"))?;
    let (w, h) = reader
        .into_dimensions()
        .map_err(|_| Fel::regel("Ogiltig bildfil (välj PNG, JPEG eller WebP)"))?;
    if u64::from(w) * u64::from(h) > 100_000_000 {
        return Err(Fel::regel("Bilden har för hög upplösning (max 100 megapixlar)"));
    }
    Ok((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_traversal_blocked() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path()).unwrap();
        assert!(store.resolve_safe("../secret.txt").is_err());
        assert!(store.resolve_safe("/etc/passwd").is_err());
        assert!(store.resolve_safe("1/underlag/kvitto.pdf").is_ok());
    }

    #[test]
    fn atomic_write_and_verify() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path()).unwrap();
        let saved = store.write_atomic("1/underlag/test.txt", b"kvitto-123").unwrap();
        let bytes = store.read_verified(&saved.rel_path, Some(&saved.sha256)).unwrap();
        assert_eq!(bytes, b"kvitto-123");
        assert!(store.read_verified(&saved.rel_path, Some("0000")).is_err());
    }
}
