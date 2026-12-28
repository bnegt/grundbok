//! Isolerad reverse proxy för pluginsidor under `/plugin/<namn>/<biljett>/…` (#315).
//!
//! - `Cookie` och `Authorization` tas alltid bort innan anropet skickas till pluginet.
//! - Pluginet får användare, företag, godkända rättigheter, biljett och delad hemlighet i egna headers.
//! - Alla svar från proxyn får `Content-Security-Policy: sandbox allow-scripts allow-forms allow-downloads; frame-ancestors 'self'`
//!   (utan `allow-same-origin`), och pluginet kan aldrig lätta på skyddet eller sätta cookies.

use std::sync::Arc;
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::extract::{Path, Request, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use grundbok_core::auth::hash_token;
use grundbok_core::{modul, Fel};

use super::korning::BiljettKalla;
use crate::{plugin_data_dir, webb, AppState};

/// Tvingande sandbox-CSP på alla svar från `/plugin/…`. Utan `allow-same-origin` får ramen ett
/// ogenomskinligt ursprung (`null`) och kan inte använda användarens Grundbok-session.
pub const PLUGIN_CSP: &str =
    "sandbox allow-scripts allow-forms allow-downloads; frame-ancestors 'self'";

/// Maxstorlek på anropskropp och svar som skickas genom pluginproxyn (25 MB).
const MAX_PROXY_BYTES: usize = 25 * 1024 * 1024;

/// Hanterar `/plugin/{namn}/{biljett}` (utan avslutande snedstreck).
pub async fn proxy_rot_ep(
    State(state): State<Arc<AppState>>,
    Path((namn, biljett)): Path<(String, String)>,
    req: Request,
) -> Response {
    proxy_inre(state, namn, biljett, String::new(), req).await
}

/// Hanterar `/plugin/{namn}/{biljett}/{*rest}`.
pub async fn proxy_sokvag_ep(
    State(state): State<Arc<AppState>>,
    Path((namn, biljett, rest)): Path<(String, String, String)>,
    req: Request,
) -> Response {
    proxy_inre(state, namn, biljett, rest, req).await
}

fn saker_felsvar(status: StatusCode, meddelande: &str) -> Response {
    let html = format!(
        "<!doctype html><html lang=\"sv\"><meta charset=\"utf-8\"><title>Plugin</title>\
         <style>body{{font:1rem/1.5 system-ui,sans-serif;max-width:40rem;margin:2rem auto;padding:0 1rem}}</style>\
         <h1>Pluginet kan inte visas</h1><p>{}</p></html>",
        crate::skrivbord::html(meddelande)
    );
    let mut resp = (status, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response();
    satt_sakerhetshuvuden(resp.headers_mut());
    resp
}

fn satt_sakerhetshuvuden(headers: &mut HeaderMap) {
    // Rensa allt pluginet självt kan ha försökt sätta för att lätta på skyddet eller sätta cookies.
    for h in [
        header::CONTENT_SECURITY_POLICY,
        HeaderName::from_static("content-security-policy-report-only"),
        header::SET_COOKIE,
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
        header::X_FRAME_OPTIONS,
    ] {
        headers.remove(&h);
    }
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(PLUGIN_CSP));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
}

async fn validera_biljett_for_proxy(
    state: &AppState,
    namn: &str,
    biljett_str: &str,
) -> Result<(i64, i64, String, Vec<String>), (StatusCode, String)> {
    let biljett = state
        .plugins
        .hamta_biljett(biljett_str)
        .ok_or_else(|| (StatusCode::UNAUTHORIZED, "Ogiltig eller utgången pluginbiljett".to_string()))?;
    if biljett.plugin_namn != namn {
        return Err((StatusCode::UNAUTHORIZED, "Biljetten gäller för ett annat plugin".to_string()));
    }

    let aktivt = modul::hamta_aktivt_plugin(&state.db, biljett.foretag_id, namn)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Kunde inte läsa pluginets status".to_string()))?
        .ok_or_else(|| (StatusCode::FORBIDDEN, "Pluginet är inte aktiverat för företaget".to_string()))?;
    let godkanda = aktivt.godkanda_ratter();
    let data_dir = plugin_data_dir(state);
    if let Ok(inst) = super::installera::hamta_installerat(&data_dir, namn) {
        if modul::kraver_nytt_godkannande(&godkanda, &inst.ratter) {
            return Err((
                StatusCode::FORBIDDEN,
                "Pluginet har uppdaterats och begär fler rättigheter som måste godkännas av en administratör"
                    .to_string(),
            ));
        }
    }

    // Verifiera att inloggningen som skapade biljetten fortfarande lever.
    let anvandarnamn = match &biljett.kalla {
        BiljettKalla::Session {
            sessionsnyckel_hash,
            losenord_hash,
        } => {
            let Some((uid, sess_losen)) = state.sessioner.ar_giltig_hash(sessionsnyckel_hash) else {
                return Err((StatusCode::UNAUTHORIZED, "Inloggningen har upphört".to_string()));
            };
            if uid != biljett.anvandare_id || sess_losen != *losenord_hash {
                return Err((StatusCode::UNAUTHORIZED, "Inloggningen har upphört".to_string()));
            }
            let rad: Option<(String, String)> = sqlx::query_as(
                "SELECT anvandarnamn, losenord_hash FROM anvandare WHERE id = ? AND aktiv = 1",
            )
            .bind(biljett.anvandare_id)
            .fetch_optional(state.db.pool())
            .await
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Databasfel".to_string()))?;
            let Some((uname, db_hash)) = rad else {
                return Err((StatusCode::UNAUTHORIZED, "Användaren är inaktiv".to_string()));
            };
            if hash_token(&db_hash) != *losenord_hash {
                return Err((StatusCode::UNAUTHORIZED, "Lösenordet har ändrats".to_string()));
            }
            uname
        }
        BiljettKalla::Nyckel { nyckel_hash } => {
            let rad: Option<(String,)> = sqlx::query_as(
                "SELECT u.anvandarnamn FROM api_nyckel k JOIN anvandare u ON u.id = k.anvandare_id \
                 WHERE k.nyckel_hash = ? AND k.aktiv = 1 AND k.foretag_id = ? AND k.anvandare_id = ? AND u.aktiv = 1",
            )
            .bind(nyckel_hash)
            .bind(biljett.foretag_id)
            .bind(biljett.anvandare_id)
            .fetch_optional(state.db.pool())
            .await
            .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Databasfel".to_string()))?;
            let Some((uname,)) = rad else {
                return Err((StatusCode::UNAUTHORIZED, "API-nyckeln har återkallats".to_string()));
            };
            uname
        }
        BiljettKalla::Tjanst { .. } => {
            if biljett.ar_tjanst_utgangen() {
                return Err((StatusCode::UNAUTHORIZED, "Biljetten har gått ut".to_string()));
            }
            let rad: Option<(String,)> =
                sqlx::query_as("SELECT anvandarnamn FROM anvandare WHERE id = ? AND aktiv = 1")
                    .bind(biljett.anvandare_id)
                    .fetch_optional(state.db.pool())
                    .await
                    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Databasfel".to_string()))?;
            let Some((uname,)) = rad else {
                return Err((StatusCode::UNAUTHORIZED, "Användaren är inaktiv".to_string()));
            };
            uname
        }
    };

    let anv_ratter = webb::ratter(state, biljett.foretag_id, biljett.anvandare_id)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Databasfel".to_string()))?
        .ok_or_else(|| (StatusCode::UNAUTHORIZED, "Användaren är inte längre medlem i företaget".to_string()))?;
    if !anv_ratter.iter().any(|r| r == "las" || r == "admin") {
        return Err((StatusCode::FORBIDDEN, "Saknar läsrätt i företaget".to_string()));
    }
    // Effektiva rättigheter: snittet av pluginets godkända rättigheter och användarens rättigheter (aldrig admin).
    let effektiva: Vec<String> = godkanda
        .into_iter()
        .filter(|r| anv_ratter.iter().any(|a| a == r || a == "admin"))
        .collect();

    Ok((biljett.foretag_id, biljett.anvandare_id, anvandarnamn, effektiva))
}

fn ar_hop_by_hop_eller_kanslig(namn: &str) -> bool {
    let n = namn.to_ascii_lowercase();
    matches!(
        n.as_str(),
        "cookie"
            | "authorization"
            | "host"
            | "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailers"
            | "transfer-encoding"
            | "upgrade"
            | "content-length"
    ) || n.starts_with("x-grundbok-")
        || n.starts_with("x-plugin-")
}

async fn proxy_inre(
    state: Arc<AppState>,
    namn: String,
    biljett: String,
    rest: String,
    req: Request,
) -> Response {
    let (foretag_id, user_id, anvandarnamn, effektiva_ratter) =
        match validera_biljett_for_proxy(&state, &namn, &biljett).await {
            Ok(v) => v,
            Err((status, msg)) => return saker_felsvar(status, &msg),
        };

    let Some((port, hemlighet)) = state.plugins.anslutning(&namn) else {
        let orsak = state
            .plugins
            .tillstand(&namn)
            .and_then(|t| t.fel)
            .unwrap_or_else(|| format!("Pluginet '{namn}' är inte igång"));
        return saker_felsvar(StatusCode::SERVICE_UNAVAILABLE, &orsak);
    };

    let metod = req.method().clone();
    let query = req.uri().query().map(|q| format!("?{q}")).unwrap_or_default();
    let inre_sokvag = rest.trim_start_matches('/');
    let mal_url = format!("http://127.0.0.1:{port}/{inre_sokvag}{query}");
    let bas_sokvag = format!("/plugin/{namn}/{biljett}");

    let in_headers = req.headers().clone();
    let body_bytes = match to_bytes(req.into_body(), MAX_PROXY_BYTES).await {
        Ok(b) => b,
        Err(_) => return saker_felsvar(StatusCode::PAYLOAD_TOO_LARGE, "Anropet är för stort"),
    };

    let klient = match reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(k) => k,
        Err(_) => return saker_felsvar(StatusCode::INTERNAL_SERVER_ERROR, "Kunde inte kontakta pluginet"),
    };

    let req_method = match reqwest::Method::from_bytes(metod.as_str().as_bytes()) {
        Ok(m) => m,
        Err(_) => return saker_felsvar(StatusCode::METHOD_NOT_ALLOWED, "Ogiltig HTTP-metod"),
    };
    let mut rb = klient.request(req_method, &mal_url);
    for (k, v) in &in_headers {
        if ar_hop_by_hop_eller_kanslig(k.as_str()) {
            continue;
        }
        rb = rb.header(k.as_str(), v.as_bytes());
    }
    rb = rb
        .header("X-Grundbok-Secret", &hemlighet)
        .header("X-Grundbok-Company-Id", foretag_id.to_string())
        .header("X-Grundbok-User-Id", user_id.to_string())
        .header("X-Grundbok-User-Name", &anvandarnamn)
        .header("X-Grundbok-User-Rights", effektiva_ratter.join(","))
        .header("X-Grundbok-Ticket", &biljett)
        .header("X-Grundbok-Base-Path", &bas_sokvag);
    if !body_bytes.is_empty() {
        rb = rb.body(body_bytes);
    }

    let svar = match rb.send().await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("Pluginproxy för '{namn}' misslyckades: {e}");
            return saker_felsvar(
                StatusCode::BAD_GATEWAY,
                &format!("Pluginet '{namn}' svarar inte just nu"),
            );
        }
    };

    let status = StatusCode::from_u16(svar.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let ut_headers_in = svar.headers().clone();
    let ut_bytes = match svar.bytes().await {
        Ok(b) if b.len() <= MAX_PROXY_BYTES => b,
        _ => return saker_felsvar(StatusCode::BAD_GATEWAY, "Pluginets svar kunde inte läsas"),
    };

    let mut resp = Response::builder().status(status).body(Body::from(ut_bytes)).unwrap_or_else(|_| {
        saker_felsvar(StatusCode::INTERNAL_SERVER_ERROR, &Fel::regel("Ogiltigt svar").to_string())
    });

    for (k, v) in &ut_headers_in {
        let kn = k.as_str().to_ascii_lowercase();
        if matches!(
            kn.as_str(),
            "connection"
                | "keep-alive"
                | "transfer-encoding"
                | "content-length"
                | "set-cookie"
                | "content-security-policy"
                | "content-security-policy-report-only"
                | "access-control-allow-origin"
                | "access-control-allow-credentials"
                | "x-frame-options"
        ) {
            continue;
        }
        if kn == "location" {
            if let Ok(loc) = v.to_str() {
                if loc.starts_with('/') && !loc.starts_with("//") {
                    let omskriven = if loc.starts_with(&bas_sokvag) {
                        loc.to_string()
                    } else {
                        format!("{bas_sokvag}{loc}")
                    };
                    if let Ok(hv) = HeaderValue::from_str(&omskriven) {
                        resp.headers_mut().insert(header::LOCATION, hv);
                    }
                }
            }
            continue;
        }
        if let Ok(hn) = HeaderName::from_bytes(k.as_str().as_bytes()) {
            if let Ok(hv) = HeaderValue::from_bytes(v.as_bytes()) {
                resp.headers_mut().append(hn, hv);
            }
        }
    }

    satt_sakerhetshuvuden(resp.headers_mut());
    resp
}
