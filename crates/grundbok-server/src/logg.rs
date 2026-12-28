//! Driftloggen: vad som visas, en rad per anrop och felkoder för interna fel.
//!
//! Nycklar, huvuden, frågesträngar och anropens innehåll skrivs aldrig i loggen.

use std::time::Instant;

use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use grundbok_core::Fel;
use tracing_subscriber::EnvFilter;

use crate::FelSvar;

/// Nivån från `RUST_LOG`, annars `info`. Ett värde som inte går att tolka är ett fel, så att loggen inte tystnar.
pub fn niva(rust_log: Option<&str>) -> anyhow::Result<EnvFilter> {
    let vald = rust_log.map(str::trim).filter(|v| !v.is_empty()).unwrap_or("info");
    EnvFilter::try_new(vald).map_err(|e| anyhow::anyhow!("RUST_LOG går inte att tolka: {e}"))
}

/// Följer med svaret till [`logga_anrop`], som vet vilket anrop felet gäller.
#[derive(Clone)]
struct InterntFel {
    felkod: String,
    orsak: String,
}

/// Svar 500. Orsaken hamnar i loggen, och klienten får felkoden att hänvisa till.
pub(crate) fn internt_fel(fel: &Fel) -> Response {
    let felkod = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
    let orsak = match fel {
        // Felets egen text kan innehålla värden ur uppgifterna
        Fel::Json(e) => format!("JSON-fel: {:?} på rad {}, kolumn {}", e.classify(), e.line(), e.column()),
        annat => annat.to_string(),
    };
    let svar = FelSvar {
        fel: format!("Ett internt fel inträffade. Felkod: {felkod}"),
        felkod: Some(felkod.clone()),
    };
    let mut svar = (StatusCode::INTERNAL_SERVER_ERROR, Json(svar)).into_response();
    svar.extensions_mut().insert(InterntFel { felkod, orsak });
    svar
}

/// Maskar pluginbiljetter i sökvägar (`/plugin/<namn>/<biljett>/…` -> `/plugin/<namn>/***/…`)
/// så att hemliga biljetter aldrig hamnar i server- eller händelseloggen.
pub fn maska_sokvag(sokvag: &str) -> String {
    let Some(efter) = sokvag.strip_prefix("/plugin/") else {
        return sokvag.to_owned();
    };
    let mut delar = efter.splitn(3, '/');
    let Some(namn) = delar.next() else {
        return sokvag.to_owned();
    };
    let Some(_) = delar.next() else {
        return sokvag.to_owned();
    };
    match delar.next() {
        Some(rest) if !rest.is_empty() => format!("/plugin/{namn}/***/{rest}"),
        Some(_) => format!("/plugin/{namn}/***/"),
        None => format!("/plugin/{namn}/***"),
    }
}

/// Middleware: en rad per anrop med metod, sökväg, status och tid.
pub(crate) async fn logga_anrop(req: Request, next: Next) -> Response {
    let (metod, sokvag) = (req.method().clone(), maska_sokvag(req.uri().path()));
    let start = Instant::now();
    let svar = next.run(req).await;
    let (status, ms) = (svar.status().as_u16(), start.elapsed().as_millis() as u64);
    if let Some(fel) = svar.extensions().get::<InterntFel>() {
        tracing::error!(%metod, sokvag, status, ms, felkod = fel.felkod, "{}", fel.orsak);
    } else if svar.status().is_server_error() {
        tracing::error!(%metod, sokvag, status, ms, "Anrop misslyckades");
    } else if matches!(status, 401 | 403 | 429) {
        tracing::warn!(%metod, sokvag, status, ms, "Anrop nekades");
    } else {
        tracing::info!(%metod, sokvag, status, ms, "Anrop");
    }
    svar
}
