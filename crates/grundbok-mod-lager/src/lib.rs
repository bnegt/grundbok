//! Lagermodul för Grundbok (`grundbok-mod-lager`).
//!
//! Demonstrerar och implementerar modulramverket:
//! - Äger endast egna tabeller med prefix `mod_lager_*`.
//! - Lyssnar på `DomanHandelse::FakturaUtfardad` och drar automatiskt (eller återför vid kreditfaktura) lagersaldo.
//! - Bokför eventuella lagerförändringar genom `grundbok_core::tjanst::bokfor()`.

use grundbok_core::modul::{BoxFuture, DomanHandelse, Modul};
use grundbok_core::{Db, Fel, ForetagCtx, Result};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

const LAGER_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS mod_lager_artikel (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    artikelnr TEXT NOT NULL,
    namn TEXT NOT NULL,
    enhet TEXT NOT NULL DEFAULT 'st',
    saldo INTEGER NOT NULL DEFAULT 0,
    inkopspris_ore INTEGER NOT NULL DEFAULT 0,
    aktiv INTEGER NOT NULL DEFAULT 1,
    UNIQUE (foretag_id, artikelnr)
);

CREATE TABLE IF NOT EXISTS mod_lager_rorelse (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    foretag_id INTEGER NOT NULL REFERENCES foretag(id) ON DELETE RESTRICT,
    artikel_id INTEGER NOT NULL REFERENCES mod_lager_artikel(id) ON DELETE RESTRICT,
    delta INTEGER NOT NULL,
    nytt_saldo INTEGER NOT NULL,
    orsak TEXT NOT NULL,
    referens TEXT NOT NULL DEFAULT '',
    skapad TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    skapad_av_id INTEGER NOT NULL REFERENCES anvandare(id) ON DELETE RESTRICT
);
"#;

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Artikel {
    pub id: i64,
    pub foretag_id: i64,
    pub artikelnr: String,
    pub namn: String,
    pub enhet: String,
    pub saldo: i64,
    pub inkopspris_ore: i64,
    pub aktiv: bool,
}

#[derive(Debug, Default)]
pub struct LagerModul;

impl Modul for LagerModul {
    fn namn(&self) -> &'static str {
        "lager"
    }

    fn version(&self) -> &'static str {
        "0.1.0"
    }

    fn beskrivning(&self) -> &'static str {
        "Artikelregister och automatiskt lageruttag vid utfärdad faktura"
    }

    fn migreringar(&self) -> &'static [&'static str] {
        &[LAGER_SCHEMA]
    }

    fn pa_handelse<'a>(
        &'a self,
        db: &'a Db,
        ctx: &'a ForetagCtx,
        handelse: &'a DomanHandelse,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            if let DomanHandelse::FakturaUtfardad {
                nummer,
                kredit,
                rader,
                ..
            } = handelse
            {
                let ref_text = if *kredit {
                    format!("Kreditfaktura {nummer}")
                } else {
                    format!("Faktura {nummer}")
                };
                for r in rader {
                    if r.extern_artikel_ref.trim().is_empty() {
                        continue;
                    }
                    let antal = r.antal_tusendelar / 1000;
                    if antal == 0 {
                        continue;
                    }
                    let delta = if *kredit { antal.abs() } else { -antal.abs() };
                    let art: Option<Artikel> = sqlx::query_as(
                        "SELECT * FROM mod_lager_artikel WHERE foretag_id = ? AND artikelnr = ? AND aktiv = 1",
                    )
                    .bind(ctx.id())
                    .bind(r.extern_artikel_ref.trim())
                    .fetch_optional(db.pool())
                    .await?;
                    if let Some(a) = art {
                        andra_saldo(
                            db,
                            ctx,
                            a.id,
                            delta,
                            if *kredit { "Kreditering" } else { "Leverans" },
                            &ref_text,
                        )
                        .await?;
                    }
                }
            }
            Ok(())
        })
    }
}

/// Skapar en ny lagerartikel för företaget.
pub async fn skapa_artikel(
    db: &Db,
    ctx: &ForetagCtx,
    artikelnr: &str,
    namn: &str,
    enhet: &str,
    start_saldo: i64,
    inkopspris_ore: i64,
) -> Result<Artikel> {
    if artikelnr.trim().is_empty() || namn.trim().is_empty() {
        return Err(Fel::regel("Ange artikelnummer och namn"));
    }
    let mut tx = db.begin_handelse(ctx, "lager_skapa_artikel").await?;
    let res = sqlx::query(
        "INSERT INTO mod_lager_artikel (foretag_id, artikelnr, namn, enhet, saldo, inkopspris_ore) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(ctx.id())
    .bind(artikelnr.trim())
    .bind(namn.trim())
    .bind(enhet.trim())
    .bind(start_saldo)
    .bind(inkopspris_ore)
    .execute(&mut *tx)
    .await?;
    let a: Artikel = sqlx::query_as("SELECT * FROM mod_lager_artikel WHERE id = ?")
        .bind(res.last_insert_rowid())
        .fetch_one(&mut *tx)
        .await?;
    let falt = serde_json::json!({ "artikelnr": a.artikelnr, "saldo": a.saldo, "inkopspris_ore": a.inkopspris_ore });
    Db::logga_andring(&mut tx, ctx, "LagerArtikel", a.id, "ny", &a.namn, &falt).await?;
    tx.commit().await?;
    Ok(a)
}

/// Ändrar lagersaldo och loggar en lagerrörelse atomärt.
pub async fn andra_saldo(
    db: &Db,
    ctx: &ForetagCtx,
    artikel_id: i64,
    delta: i64,
    orsak: &str,
    referens: &str,
) -> Result<Artikel> {
    let mut tx = db.begin_handelse(ctx, "lager_andra_saldo").await?;
    let a: Artikel = sqlx::query_as(
        "SELECT * FROM mod_lager_artikel WHERE id = ? AND foretag_id = ?",
    )
    .bind(artikel_id)
    .bind(ctx.id())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| Fel::saknas("Artikeln finns inte"))?;

    let nytt = a.saldo + delta;
    sqlx::query("UPDATE mod_lager_artikel SET saldo = ? WHERE id = ?")
        .bind(nytt)
        .bind(a.id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO mod_lager_rorelse (foretag_id, artikel_id, delta, nytt_saldo, orsak, referens, skapad_av_id) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(ctx.id())
    .bind(a.id)
    .bind(delta)
    .bind(nytt)
    .bind(orsak)
    .bind(referens)
    .bind(ctx.actor.user_id)
    .execute(&mut *tx)
    .await?;
    let uppd: Artikel = sqlx::query_as("SELECT * FROM mod_lager_artikel WHERE id = ?")
        .bind(a.id)
        .fetch_one(&mut *tx)
        .await?;
    let falt = serde_json::json!({ "saldo": [a.saldo, nytt], "orsak": orsak, "referens": referens });
    Db::logga_andring(&mut tx, ctx, "LagerArtikel", a.id, "andrad", &a.namn, &falt).await?;
    tx.commit().await?;
    Ok(uppd)
}

/// Listar aktiva lagerartiklar för företaget.
pub async fn lista_artiklar(db: &Db, foretag_id: i64) -> Result<Vec<Artikel>> {
    let rows: Vec<Artikel> = sqlx::query_as(
        "SELECT * FROM mod_lager_artikel WHERE foretag_id = ? AND aktiv = 1 ORDER BY artikelnr",
    )
    .bind(foretag_id)
    .fetch_all(db.pool())
    .await?;
    Ok(rows)
}
