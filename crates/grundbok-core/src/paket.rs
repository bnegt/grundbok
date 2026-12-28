//! Företagspaket och säkerhetskopiering: paketera ett företags bokföring + kvitton i en ZIP med manifest och SHA-256.

use std::collections::HashSet;
use std::io::Write;

use chrono::Utc;
use serde::Serialize;
use sqlx::FromRow;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

use crate::ctx::ForetagCtx;
use crate::db::Db;
use crate::faktura::{self, Faktura, FakturaRad, Kund};
use crate::filstore::FileStore;
use crate::foretag::{hamta_foretag, Rakenskapsar};
use crate::mall;
use crate::pdf;
use crate::sie;
use crate::types::{Fel, Result};

/// En fil i bokföringen som databasen hänvisar till.
#[derive(Debug, FromRow)]
struct Bokforingsfil {
    slag: String,
    id: i64,
    fil: String,
    namn: String,
    /// Tom för filer som sparas utan kontrollsumma.
    sha256: String,
}

impl Bokforingsfil {
    fn las(&self, store: &FileStore) -> std::result::Result<Vec<u8>, TrasigFil> {
        let sha256 = Some(self.sha256.as_str()).filter(|s| !s.is_empty());
        store.read_verified(&self.fil, sha256).map_err(|e| TrasigFil {
            slag: self.slag.clone(),
            id: self.id,
            namn: self.namn.clone(),
            fil: self.fil.clone(),
            orsak: match e {
                Fel::Saknas(_) => "saknas",
                Fel::Konflikt(_) => "skadad",
                _ => "går inte att läsa",
            },
        })
    }
}

/// En fil som saknas eller vars innehåll inte stämmer med kontrollsumman.
#[derive(Debug, Clone, Serialize)]
pub struct TrasigFil {
    /// Tabellen som hänvisar till filen, till exempel `underlag`.
    pub slag: String,
    pub id: i64,
    pub namn: String,
    pub fil: String,
    pub orsak: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct Filkontroll {
    pub antal: usize,
    pub trasiga: Vec<TrasigFil>,
}

pub struct Paket {
    pub zip: Vec<u8>,
    /// Filer som inte kunde tas med. De står också i manifestet.
    pub trasiga: Vec<TrasigFil>,
}

/// Kvitton, fakturor, bankfiler, dokument, årsbokslut och fakturamallens bilder. Visningskopior tas inte med, eftersom
/// de skapas från originalen.
async fn bokforingsfiler(db: &Db, foretag_id: i64) -> Result<Vec<Bokforingsfil>> {
    Ok(sqlx::query_as(
        "SELECT 'underlag' AS slag, id, fil, filnamn AS namn, sha256 FROM underlag WHERE foretag_id = ?1 \
         UNION ALL SELECT 'fil', id, fil, namn, sha256 FROM fil WHERE foretag_id = ?1 \
         UNION ALL SELECT 'faktura', id, pdf, 'Faktura ' || COALESCE(nummer, ''), pdf_sha256 FROM faktura \
             WHERE foretag_id = ?1 AND pdf <> '' \
         UNION ALL SELECT 'bankimport', id, fil, filnamn, fil_sha256 FROM bankimport WHERE foretag_id = ?1 AND fil <> '' \
         UNION ALL SELECT 'dokument', id, pdf, slag || ' ' || COALESCE(nummer, ''), pdf_sha256 FROM dokument \
             WHERE foretag_id = ?1 AND pdf <> '' \
         UNION ALL SELECT 'arsbokslut', id, pdf, slag, pdf_sha256 FROM arsbokslut WHERE foretag_id = ?1 \
         UNION ALL SELECT 'mallbild', id, logotyp, 'Logotyp', '' FROM mall WHERE foretag_id = ?1 AND logotyp <> '' \
         UNION ALL SELECT 'mallbild', id, faktura_logotyp, 'Logotyp för fakturor', '' FROM mall WHERE foretag_id = ?1 AND faktura_logotyp <> '' \
         UNION ALL SELECT 'mallbild', id, offert_logotyp, 'Logotyp för offerter', '' FROM mall WHERE foretag_id = ?1 AND offert_logotyp <> '' \
         UNION ALL SELECT 'mallbild', id, foljesedel_logotyp, 'Logotyp för följesedlar', '' FROM mall WHERE foretag_id = ?1 AND foljesedel_logotyp <> '' \
         UNION ALL SELECT 'mallbild', id, brevpapper, 'Brevpapper', '' FROM mall WHERE foretag_id = ?1 AND brevpapper <> '' \
         ORDER BY slag, id",
    )
    .bind(foretag_id)
    .fetch_all(db.pool())
    .await?)
}

/// Läser alla bokföringens filer och jämför dem med deras kontrollsummor.
pub async fn kontrollera_filer(db: &Db, store: &FileStore, ctx: &ForetagCtx) -> Result<Filkontroll> {
    let filer = bokforingsfiler(db, ctx.id()).await?;
    Ok(Filkontroll {
        antal: filer.len(),
        trasiga: filer.iter().filter_map(|f| f.las(store).err()).collect(),
    })
}

fn ofullstandigt(trasiga: &[TrasigFil]) -> Fel {
    const VISA: usize = 10;
    let mut lista: Vec<String> =
        trasiga.iter().take(VISA).map(|t| format!("{} ({} {}, {})", t.namn, t.slag, t.id, t.orsak)).collect();
    if trasiga.len() > VISA {
        lista.push(format!("och {} till", trasiga.len() - VISA));
    }
    Fel::konflikt(format!("Paketet blir inte komplett. Filer som saknas eller är skadade: {}", lista.join(", ")))
}

/// Skapar ett företagspaket (ZIP) med manifest, SIE 4 för alla räkenskapsår och bokföringens alla filer.
/// Saknas eller skadas en fil nekas exporten, om inte `tillat_trasiga` är satt.
pub async fn exportera_paket(db: &Db, store: &FileStore, ctx: &ForetagCtx, tillat_trasiga: bool) -> Result<Paket> {
    let foretag = hamta_foretag(db, ctx.id()).await?;
    let ar_lista: Vec<Rakenskapsar> =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE foretag_id = ? ORDER BY start")
            .bind(ctx.id())
            .fetch_all(db.pool())
            .await?;

    let mut trasiga = Vec::new();
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

        let mut manifest_filer = Vec::new();
        for ar in &ar_lista {
            let sie_bytes = sie::exportera_pc8(db, ctx, ar).await?;
            let namn = format!("sie/{}.se", ar.etikett().replace('/', "-"));
            zip.start_file(&namn, opts)
                .map_err(|e| Fel::regel(format!("ZIP-fel: {e}")))?;
            zip.write_all(&sie_bytes)?;
            manifest_filer.push(serde_json::json!({
                "fil": namn,
                "sha256": FileStore::sha256_hex(&sie_bytes),
            }));
        }

        let mut tagna = HashSet::new();
        for post in bokforingsfiler(db, ctx.id()).await? {
            let bytes = match post.las(store) {
                Ok(bytes) => bytes,
                Err(t) => {
                    trasiga.push(t);
                    continue;
                }
            };
            // Hela sökvägen, eftersom två filer i olika mappar kan heta likadant
            let namn = format!("filer/{}", post.fil.replace('\\', "/"));
            manifest_filer.push(serde_json::json!({
                "fil": namn,
                "sha256": FileStore::sha256_hex(&bytes),
                "slag": post.slag,
                "id": post.id,
            }));
            // Samma bankfil kan vara importerad flera gånger
            if tagna.insert(namn.clone()) {
                zip.start_file(&namn, opts)
                    .map_err(|e| Fel::regel(format!("ZIP-fel: {e}")))?;
                zip.write_all(&bytes)?;
            }
        }
        // Utfärdade fakturor utan sparad original-PDF på disk genereras ur den låsta ögonblicksbilden
        let fakturor: Vec<Faktura> = sqlx::query_as(
            "SELECT * FROM faktura WHERE foretag_id = ? AND nummer IS NOT NULL AND pdf = '' ORDER BY nummer",
        )
        .bind(ctx.id())
        .fetch_all(db.pool())
        .await?;
        for f in fakturor {
            let kund: Kund = sqlx::query_as("SELECT * FROM kund WHERE id = ?")
                .bind(f.kund_id)
                .fetch_one(db.pool())
                .await?;
            let rader: Vec<FakturaRad> = sqlx::query_as("SELECT * FROM fakturarad WHERE faktura_id = ? ORDER BY id")
                .bind(f.id)
                .fetch_all(db.pool())
                .await?;
            let (f_vid, k_vid) = faktura::uppgifter_vid_utfardandet(foretag.clone(), kund, f.kopia.as_deref());
            let utseende = mall::utseende(db, store, ctx.id(), "faktura", f.nummer, f.kopia.as_deref()).await?;
            let bytes = pdf::faktura_pdf(&f_vid, &k_vid, &f, &rader, &utseende)?;
            let nr = f.nummer.unwrap_or(f.id);
            let namn = format!("fakturor/faktura_{nr}.pdf");
            zip.start_file(&namn, opts)
                .map_err(|e| Fel::regel(format!("ZIP-fel: {e}")))?;
            zip.write_all(&bytes)?;
            manifest_filer.push(serde_json::json!({
                "fil": namn,
                "sha256": FileStore::sha256_hex(&bytes),
                "slag": "faktura",
                "id": f.id,
            }));
        }

        if !trasiga.is_empty() && !tillat_trasiga {
            return Err(ofullstandigt(&trasiga));
        }

        let manifest = serde_json::json!({
            "format": "grundbok-paket-v1",
            "skapad": Utc::now().to_rfc3339(),
            "foretag": { "namn": foretag.namn, "orgnr": foretag.orgnr, "form": foretag.form },
            "filer": manifest_filer,
            "trasiga_filer": trasiga,
        });
        zip.start_file("manifest.json", opts)
            .map_err(|e| Fel::regel(format!("ZIP-fel: {e}")))?;
        zip.write_all(serde_json::to_string_pretty(&manifest)?.as_bytes())?;
        zip.finish().map_err(|e| Fel::regel(format!("ZIP-fel: {e}")))?;
    }

    Ok(Paket { zip: buf.into_inner(), trasiga })
}
