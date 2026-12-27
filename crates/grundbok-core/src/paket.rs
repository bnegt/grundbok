//! Företagspaket och säkerhetskopiering: paketera ett företags bokföring + kvitton i en ZIP med manifest och SHA-256.

use std::io::Write;
use std::path::Path;

use chrono::Utc;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::filstore::FileStore;
use crate::foretag::{hamta_foretag, Rakenskapsar};
use crate::sie;
use crate::types::{Fel, Result};

/// Skapar ett årsarkiv / företagspaket som ZIP-bytes med manifest, SIE 4 för alla räkenskapsår och alla verifierade underlagsfiler.
pub async fn exportera_paket(db: &Db, store: &FileStore, ctx: &ForetagCtx) -> Result<Vec<u8>> {
    let foretag = hamta_foretag(db, ctx.id()).await?;
    let ar_lista: Vec<Rakenskapsar> =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE foretag_id = ? ORDER BY start")
            .bind(ctx.id())
            .fetch_all(db.pool())
            .await?;

    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

        let mut manifest_filer = Vec::new();
        for ar in &ar_lista {
            let sie_text = sie::exportera(db, ctx, ar).await?;
            let namn = format!("sie/{}.se", ar.etikett().replace('/', "-"));
            zip.start_file(&namn, opts)
                .map_err(|e| Fel::regel(format!("ZIP-fel: {e}")))?;
            zip.write_all(sie_text.as_bytes())?;
            manifest_filer.push(serde_json::json!({
                "fil": namn,
                "sha256": FileStore::sha256_hex(sie_text.as_bytes()),
            }));
        }

        // Inkludera alla underlagsfiler med verifierad SHA-256
        let underlag: Vec<(String, String)> =
            sqlx::query_as("SELECT fil, sha256 FROM underlag WHERE foretag_id = ? ORDER BY id")
                .bind(ctx.id())
                .fetch_all(db.pool())
                .await?;
        for (rel, sha) in underlag {
            if let Ok(bytes) = store.read_verified(&rel, Some(&sha)) {
                let zip_path = format!(
                    "filer/{}",
                    Path::new(&rel)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("underlag")
                );
                zip.start_file(&zip_path, opts)
                    .map_err(|e| Fel::regel(format!("ZIP-fel: {e}")))?;
                zip.write_all(&bytes)?;
                manifest_filer.push(serde_json::json!({
                    "fil": zip_path,
                    "sha256": sha,
                }));
            }
        }

        let manifest = serde_json::json!({
            "format": "grundbok-paket-v1",
            "skapad": Utc::now().to_rfc3339(),
            "foretag": { "namn": foretag.namn, "orgnr": foretag.orgnr, "form": foretag.form },
            "filer": manifest_filer,
        });
        zip.start_file("manifest.json", opts)
            .map_err(|e| Fel::regel(format!("ZIP-fel: {e}")))?;
        zip.write_all(serde_json::to_string_pretty(&manifest)?.as_bytes())?;
        zip.finish().map_err(|e| Fel::regel(format!("ZIP-fel: {e}")))?;
    }

    Ok(buf.into_inner())
}
