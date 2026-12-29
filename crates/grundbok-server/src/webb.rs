//! Webbklienten i `clients/web` och inloggningen den använder.
//!
//! Webbläsaren får en sessionscookie som JavaScript inte kan läsa. Sessionerna finns bara i minnet,
//! så alla loggas ut när servern startas om.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Path, Request, State};
use axum::http::uri::Authority;
use axum::http::{header, HeaderMap, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use grundbok_core::auth::{hash_password, hash_token, verify_password};
use grundbok_core::{foretag, Actor, Fel};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{ApiResult, AppState, FelSvar};

const COOKIE: &str = "grundbok_session";
/// En session upphör efter så lång tid utan anrop.
const GILTIGHET: Duration = Duration::from_secs(12 * 60 * 60);
const MAX_FORSOK: u32 = 5;
const VANTETID: Duration = Duration::from_secs(60);

struct Session {
    anvandare_id: i64,
    /// Lösenordets hash när sessionen skapades, hashad igen. Byts lösenordet slutar sessionen gälla.
    losenord: String,
    senast: Instant,
}

/// Inloggade webbläsare och misslyckade inloggningar.
#[derive(Clone, Default)]
pub struct Sessioner(Arc<Inre>);

#[derive(Default)]
struct Inre {
    /// Nyckeln är cookiens hash.
    sessioner: Mutex<HashMap<String, Session>>,
    /// Försök per användarnamn sedan den senaste lyckade inloggningen.
    forsok: Mutex<HashMap<String, (u32, Instant)>>,
    /// Lösenord kontrolleras ett i taget, eftersom varje kontroll kräver mycket minne.
    kontroll: tokio::sync::Mutex<()>,
}

impl Sessioner {
    fn skapa(&self, anvandare_id: i64, losenord_hash: &str) -> String {
        let mut bytes = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        let nyckel = hex::encode(bytes);
        let mut alla = self.0.sessioner.lock().unwrap();
        alla.retain(|_, s| s.senast.elapsed() < GILTIGHET);
        alla.insert(hash_token(&nyckel), Session { anvandare_id, losenord: hash_token(losenord_hash), senast: Instant::now() });
        nyckel
    }

    fn anvandare(&self, nyckel: &str) -> Option<(i64, String)> {
        let mut alla = self.0.sessioner.lock().unwrap();
        let s = alla.get_mut(&hash_token(nyckel)).filter(|s| s.senast.elapsed() < GILTIGHET)?;
        s.senast = Instant::now();
        Some((s.anvandare_id, s.losenord.clone()))
    }

    /// Kontrollerar att en webbsession med given hash fortfarande lever (används för pluginbiljetter).
    pub(crate) fn ar_giltig_hash(&self, nyckel_hash: &str) -> Option<(i64, String)> {
        let alla = self.0.sessioner.lock().unwrap();
        let s = alla.get(nyckel_hash).filter(|s| s.senast.elapsed() < GILTIGHET)?;
        Some((s.anvandare_id, s.losenord.clone()))
    }

    fn avsluta(&self, nyckel: &str) {
        self.0.sessioner.lock().unwrap().remove(&hash_token(nyckel));
    }

    /// Räknar försöket innan lösenordet kontrolleras, så att många samtidiga försök inte slipper förbi.
    pub(crate) fn far_forsoka(&self, namn: &str) -> bool {
        let mut alla = self.0.forsok.lock().unwrap();
        alla.retain(|_, (_, senast)| senast.elapsed() < VANTETID);
        let (antal, senast) = alla.entry(namn.to_string()).or_insert((0, Instant::now()));
        if *antal >= MAX_FORSOK {
            return false;
        }
        *antal += 1;
        *senast = Instant::now();
        true
    }

    pub(crate) fn lyckades(&self, namn: &str) {
        self.0.forsok.lock().unwrap().remove(namn);
    }

    pub(crate) async fn en_i_taget(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.0.kontroll.lock().await
    }
}

fn sessionsnyckel(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|del| del.trim().split_once('='))
        .find_map(|(namn, varde)| (namn == COOKIE && !varde.is_empty()).then_some(varde))
}

pub(crate) fn sessionsnyckel_hash(headers: &HeaderMap) -> Option<String> {
    sessionsnyckel(headers).map(hash_token)
}

fn cookie(state: &AppState, varde: &str, max_age: u64) -> [(header::HeaderName, String); 1] {
    let secure = if state.local_mode { "" } else { "; Secure" };
    [(header::SET_COOKIE, format!("{COOKIE}={varde}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{secure}"))]
}

/// Sant om anropet kommer från en sida som den här servern själv har visat.
pub(crate) fn samma_ursprung(headers: &HeaderMap) -> bool {
    let vard = headers.get(header::HOST).and_then(|v| v.to_str().ok()).and_then(|s| s.parse::<Authority>().ok());
    let ursprung = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()).and_then(|s| s.parse::<Uri>().ok());
    match (vard, ursprung.as_ref().and_then(Uri::authority)) {
        (Some(vard), Some(ursprung)) => vard == *ursprung,
        _ => false,
    }
}

pub(crate) fn for_manga_forsok() -> Response {
    let fel = "För många försök. Vänta en minut och försök igen.".to_string();
    (StatusCode::TOO_MANY_REQUESTS, Json(FelSvar::ny(fel))).into_response()
}

pub(crate) fn nekat_ursprung() -> Response {
    let fel = "Anropet kom från en annan webbplats".to_string();
    (StatusCode::FORBIDDEN, Json(FelSvar::ny(fel))).into_response()
}

/// Middleware: webbläsaren skickar cookien även när en annan sida på samma dator gör anropet.
/// `SameSite` skiljer inte på portar, så ursprunget kontrolleras också här.
pub(crate) async fn sessionsskydd(req: Request, next: Next) -> Response {
    if req.uri().path().starts_with("/plugin/") {
        return next.run(req).await;
    }
    let headers = req.headers();
    if sessionsnyckel(headers).is_some() && !headers.contains_key(header::AUTHORIZATION) {
        let laser = matches!(*req.method(), Method::GET | Method::HEAD);
        let api = req.uri().path().starts_with("/api/");
        let fran_annan_sida =
            headers.get("sec-fetch-site").is_some_and(|v| v != "same-origin" && v != "none");
        if (!laser && !samma_ursprung(headers)) || (api && fran_annan_sida) {
            return nekat_ursprung();
        }
    }
    next.run(req).await
}

/// Den inloggade användaren enligt cookien. `None` om sessionen har upphört, lösenordet är bytt eller användaren
/// är inaktiv.
pub(crate) async fn session_actor(state: &AppState, headers: &HeaderMap) -> ApiResult<Option<Actor>> {
    let Some((id, losenord)) = sessionsnyckel(headers).and_then(|n| state.sessioner.anvandare(n)) else {
        return Ok(None);
    };
    let rad: Option<(String, String)> = sqlx::query_as("SELECT anvandarnamn, losenord_hash FROM anvandare WHERE id = ? AND aktiv = 1")
        .bind(id)
        .fetch_optional(state.db.pool())
        .await
        .map_err(Fel::Databas)?;
    Ok(rad.filter(|(_, hash)| hash_token(hash) == losenord).map(|(namn, _)| Actor::new(id, namn, "webb")))
}

/// Användarens rättigheter i företaget. `None` om användaren inte hör till företaget.
pub(crate) async fn ratter(state: &AppState, foretag_id: i64, anvandare_id: i64) -> ApiResult<Option<Vec<String>>> {
    let rad: Option<(bool, String)> =
        sqlx::query_as("SELECT admin, ratter FROM medlemskap WHERE foretag_id = ? AND anvandare_id = ?")
            .bind(foretag_id)
            .bind(anvandare_id)
            .fetch_optional(state.db.pool())
            .await
            .map_err(Fel::Databas)?;
    Ok(rad.map(|(admin, ratter)| tolka_ratter(admin, &ratter)))
}

fn tolka_ratter(admin: bool, ratter: &str) -> Vec<String> {
    if admin {
        return ["las", "forslag", "skriv", "admin"].map(String::from).to_vec();
    }
    serde_json::from_str(ratter).unwrap_or_default()
}

/// Den som är administratör i något företag får skapa fler. Finns inget företag får vem som helst skapa det första.
pub(crate) async fn far_skapa_foretag(state: &AppState, anvandare_id: i64) -> ApiResult<bool> {
    let (far,): (bool,) = sqlx::query_as(
        "SELECT NOT EXISTS (SELECT 1 FROM foretag) \
             OR EXISTS (SELECT 1 FROM medlemskap WHERE anvandare_id = ? AND admin = 1)",
    )
    .bind(anvandare_id)
    .fetch_one(state.db.pool())
    .await
    .map_err(Fel::Databas)?;
    Ok(far)
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SessionSvar {
    pub inloggad: bool,
    /// Ingen användare finns ännu. Den första skapas med `POST /api/v1/auth/setup`.
    pub forsta_start: bool,
    pub anvandare: Option<SessionAnvandare>,
    pub foretag: Vec<SessionForetag>,
    pub far_skapa_foretag: bool,
    /// Programmet är startat från skrivbordet och kan avslutas med `POST /api/v1/app/quit`.
    pub kan_avslutas: bool,
    /// Ett glömt lösenord kan återställas med `POST /api/v1/auth/recovery`.
    pub kan_aterstalla: bool,
    /// Visas en gång efter att databasen har uppgraderats vid start.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uppgradering: Option<SessionUppgradering>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SessionUppgradering {
    pub fran_version: usize,
    pub till_version: usize,
    pub kopia_sokvag: String,
    pub tid: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SessionAnvandare {
    pub id: i64,
    pub anvandarnamn: String,
    pub namn: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SessionForetag {
    pub id: i64,
    pub namn: String,
    pub ratter: Vec<String>,
}

async fn finns_anvandare(state: &AppState) -> ApiResult<bool> {
    let (finns,): (bool,) = sqlx::query_as("SELECT EXISTS (SELECT 1 FROM anvandare)")
        .fetch_one(state.db.pool())
        .await
        .map_err(Fel::Databas)?;
    Ok(finns)
}

async fn sessionssvar(state: &AppState, anvandare_id: i64) -> ApiResult<SessionSvar> {
    let (anvandarnamn, namn): (String, String) =
        sqlx::query_as("SELECT anvandarnamn, namn FROM anvandare WHERE id = ?")
            .bind(anvandare_id)
            .fetch_one(state.db.pool())
            .await
            .map_err(Fel::Databas)?;
    let foretag: Vec<(i64, String, bool, String)> = sqlx::query_as(
        "SELECT f.id, f.namn, m.admin, m.ratter FROM medlemskap m JOIN foretag f ON f.id = m.foretag_id \
         WHERE m.anvandare_id = ? ORDER BY f.namn, f.id",
    )
    .bind(anvandare_id)
    .fetch_all(state.db.pool())
    .await
    .map_err(Fel::Databas)?;
    Ok(SessionSvar {
        inloggad: true,
        forsta_start: false,
        anvandare: Some(SessionAnvandare { id: anvandare_id, anvandarnamn, namn }),
        foretag: foretag
            .into_iter()
            .map(|(id, namn, admin, ratter)| SessionForetag { id, namn, ratter: tolka_ratter(admin, &ratter) })
            .collect(),
        far_skapa_foretag: far_skapa_foretag(state, anvandare_id).await?,
        kan_avslutas: state.avslut.gar(),
        kan_aterstalla: state.local_mode && state.aterstallning.gar(),
        uppgradering: state.db.uppgraderingsnotis().map(|u| SessionUppgradering {
            fran_version: u.fran_version,
            till_version: u.till_version,
            kopia_sokvag: u.kopia_sokvag,
            tid: u.tid,
        }),
    })
}

pub(crate) async fn losenordshash(state: &AppState, anvandare_id: i64) -> ApiResult<String> {
    Ok(sqlx::query_scalar("SELECT losenord_hash FROM anvandare WHERE id = ?")
        .bind(anvandare_id)
        .fetch_one(state.db.pool())
        .await
        .map_err(Fel::Databas)?)
}

/// Skapar en ny session, som ersätter den webbläsaren hade.
pub(crate) async fn logga_in(
    state: &AppState,
    headers: &HeaderMap,
    anvandare_id: i64,
    losenord_hash: &str,
) -> ApiResult<Response> {
    if let Some(gammal) = sessionsnyckel(headers) {
        state.sessioner.avsluta(gammal);
    }
    let nyckel = state.sessioner.skapa(anvandare_id, losenord_hash);
    Ok((cookie(state, &nyckel, GILTIGHET.as_secs()), Json(sessionssvar(state, anvandare_id).await?)).into_response())
}

/// Vem som är inloggad i webbläsaren, och vilka företag den kan öppna.
#[utoipa::path(get, path = "/api/v1/auth/session", responses((status = 200, body = SessionSvar)))]
pub(crate) async fn hamta_session_ep(State(state): State<Arc<AppState>>, headers: HeaderMap) -> ApiResult<Json<SessionSvar>> {
    if let Some(actor) = session_actor(&state, &headers).await? {
        return Ok(Json(sessionssvar(&state, actor.user_id).await?));
    }
    Ok(Json(SessionSvar {
        inloggad: false,
        forsta_start: state.local_mode && !finns_anvandare(&state).await?,
        anvandare: None,
        foretag: Vec::new(),
        far_skapa_foretag: false,
        kan_avslutas: state.avslut.gar(),
        kan_aterstalla: state.local_mode && state.aterstallning.gar(),
        uppgradering: None,
    }))
}

/// Kvitterar uppgraderingsnotisen så att den inte visas igen i webbklienten.
#[utoipa::path(post, path = "/api/v1/auth/upgrade-notice/dismiss", responses((status = 204)))]
pub(crate) async fn kvittera_uppgradering_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<StatusCode> {
    if session_actor(&state, &headers).await?.is_none() {
        return Err(Fel::obehorig("Logga in först").into());
    }
    state.db.kvittera_uppgraderingsnotis();
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, ToSchema)]
pub struct LoggaInReq {
    pub anvandarnamn: String,
    pub losenord: String,
}

/// Loggar in webbläsaren med en sessionscookie.
#[utoipa::path(post, path = "/api/v1/auth/session", request_body = LoggaInReq, responses((status = 200, body = SessionSvar)))]
pub(crate) async fn logga_in_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<LoggaInReq>,
) -> ApiResult<Response> {
    if !samma_ursprung(&headers) {
        return Ok(nekat_ursprung());
    }
    let namn = req.anvandarnamn.trim().to_string();
    if !state.sessioner.far_forsoka(&namn) {
        return Ok(for_manga_forsok());
    }
    let rad: Option<(i64, String)> =
        sqlx::query_as("SELECT id, losenord_hash FROM anvandare WHERE anvandarnamn = ? AND aktiv = 1")
            .bind(&namn)
            .fetch_optional(state.db.pool())
            .await
            .map_err(Fel::Databas)?;
    let traff = {
        let _en_i_taget = state.sessioner.en_i_taget().await;
        tokio::task::spawn_blocking(move || match rad {
            Some((id, hash)) => verify_password(&req.losenord, &hash).then_some((id, hash)),
            None => {
                // Lika långsamt som ett fel lösenord, så att svarstiden inte avslöjar vilka namn som finns
                let _ = hash_password("inget-sådant-konto");
                None
            }
        })
        .await
        .ok()
        .flatten()
    };
    let Some((id, hash)) = traff else {
        return Err(Fel::obehorig("Fel användarnamn eller lösenord").into());
    };
    state.sessioner.lyckades(&namn);
    logga_in(&state, &headers, id, &hash).await
}

/// Loggar ut webbläsaren.
#[utoipa::path(delete, path = "/api/v1/auth/session", responses((status = 204)))]
pub(crate) async fn logga_ut_ep(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !samma_ursprung(&headers) {
        return nekat_ursprung();
    }
    if let Some(nyckel) = sessionsnyckel(&headers) {
        state.sessioner.avsluta(nyckel);
        state.plugins.rensa_sessionsbiljetter(&hash_token(nyckel));
    }
    (StatusCode::NO_CONTENT, cookie(&state, "", 0)).into_response()
}

#[derive(Deserialize, ToSchema)]
pub struct ForstaStartReq {
    pub anvandarnamn: String,
    #[serde(default)]
    pub namn: String,
    #[serde(default)]
    pub epost: String,
    pub losenord: String,
}

/// Skapar den första användaren och loggar in. Går bara i lokalt läge och innan någon användare finns.
#[utoipa::path(post, path = "/api/v1/auth/setup", request_body = ForstaStartReq, responses((status = 200, body = SessionSvar)))]
pub(crate) async fn forsta_start_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<ForstaStartReq>,
) -> ApiResult<Response> {
    if !samma_ursprung(&headers) {
        return Ok(nekat_ursprung());
    }
    if !state.local_mode {
        return Err(Fel::obehorig("Den första användaren skapas med tjänstetoken på den här servern").into());
    }
    let id =
        foretag::skapa_forsta_anvandare(&state.db, &req.anvandarnamn, &req.namn, &req.epost, &req.losenord).await?;
    tracing::info!(anvandare = id, "Första användaren skapad i webbklienten");
    logga_in(&state, &headers, id, &losenordshash(&state, id).await?).await
}

/// Avslutar programmet när det är startat från skrivbordet. Pågående anrop får bli klara.
#[utoipa::path(post, path = "/api/v1/app/quit", responses((status = 204), (status = 400), (status = 401)))]
pub(crate) async fn avsluta_ep(State(state): State<Arc<AppState>>, headers: HeaderMap) -> ApiResult<Response> {
    let Some(actor) = session_actor(&state, &headers).await? else {
        return Err(Fel::obehorig("Logga in i webbläsaren för att avsluta Grundbok").into());
    };
    if !samma_ursprung(&headers) {
        return Ok(nekat_ursprung());
    }
    if !state.avslut.gar() {
        return Err(Fel::regel("Den här servern avslutas där den startades").into());
    }
    tracing::info!(anvandare = actor.user_id, "Avslutas från webbklienten");
    state.avslut.begar();
    Ok(StatusCode::NO_CONTENT.into_response())
}

const JS: &str = "text/javascript; charset=utf-8";
const FILER: &[(&str, &str, &[u8])] = &[
    ("app.js", JS, include_bytes!("../../../clients/web/app.js")),
    ("api.js", JS, include_bytes!("../../../clients/web/api.js")),
    ("oversikt.js", JS, include_bytes!("../../../clients/web/oversikt.js")),
    ("verifikationer.js", JS, include_bytes!("../../../clients/web/verifikationer.js")),
    ("konteringsmallar.js", JS, include_bytes!("../../../clients/web/konteringsmallar.js")),
    ("underlag.js", JS, include_bytes!("../../../clients/web/underlag.js")),
    ("bokslut.js", JS, include_bytes!("../../../clients/web/bokslut.js")),
    ("delagare.js", JS, include_bytes!("../../../clients/web/delagare.js")),
    ("fakturor.js", JS, include_bytes!("../../../clients/web/fakturor.js")),
    ("offerter.js", JS, include_bytes!("../../../clients/web/offerter.js")),
    ("inventarier.js", JS, include_bytes!("../../../clients/web/inventarier.js")),
    ("lon.js", JS, include_bytes!("../../../clients/web/lon.js")),
    ("plugin.js", JS, include_bytes!("../../../clients/web/plugin.js")),
    ("kundimport.js", JS, include_bytes!("../../../clients/web/kundimport.js")),
    ("kunder.js", JS, include_bytes!("../../../clients/web/kunder.js")),
    ("foretag.js", JS, include_bytes!("../../../clients/web/foretag.js")),
    ("bankkonton.js", JS, include_bytes!("../../../clients/web/bankkonton.js")),
    ("export.js", JS, include_bytes!("../../../clients/web/export.js")),
    ("ingaendebalans.js", JS, include_bytes!("../../../clients/web/ingaendebalans.js")),
    ("sieimport.js", JS, include_bytes!("../../../clients/web/sieimport.js")),
    ("medlemmar.js", JS, include_bytes!("../../../clients/web/medlemmar.js")),
    ("nycklar.js", JS, include_bytes!("../../../clients/web/nycklar.js")),
    ("mall.js", JS, include_bytes!("../../../clients/web/mall.js")),
    ("ai.js", JS, include_bytes!("../../../clients/web/ai.js")),
    ("forslag.js", JS, include_bytes!("../../../clients/web/forslag.js")),
    ("bank.js", JS, include_bytes!("../../../clients/web/bank.js")),
    ("bankregler.js", JS, include_bytes!("../../../clients/web/bankregler.js")),
    ("avstamning.js", JS, include_bytes!("../../../clients/web/avstamning.js")),
    ("kopkvitton.js", JS, include_bytes!("../../../clients/web/kopkvitton.js")),
    ("rapporter.js", JS, include_bytes!("../../../clients/web/rapporter.js")),
    ("reskontra.js", JS, include_bytes!("../../../clients/web/reskontra.js")),
    ("granskning.js", JS, include_bytes!("../../../clients/web/granskning.js")),
    ("dom.js", JS, include_bytes!("../../../clients/web/dom.js")),
    ("style.css", "text/css; charset=utf-8", include_bytes!("../../../clients/web/style.css")),
    ("ikon.png", "image/png", include_bytes!("../../../clients/web/ikon.png")),
];

/// Sidan får bara ladda egna filer och prata med den egna servern, och ingen annan sida får bädda in den.
/// `blob:` i ramar är förhandsvisningen av fakturamallen, som sidan själv har hämtat.
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; frame-src 'self' blob:; \
form-action 'self'; base-uri 'none'; frame-ancestors 'none'";

fn fil(typ: &'static str, innehall: impl IntoResponse) -> Response {
    let huvuden = [
        (header::CONTENT_TYPE, typ),
        (header::CONTENT_SECURITY_POLICY, CSP),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        // Efter en uppgradering ska webbläsaren inte köra en gammal klient mot ett nytt API
        (header::CACHE_CONTROL, "no-cache"),
    ];
    (huvuden, innehall).into_response()
}

/// En egen sida med samma skydd som webbklienten.
pub(crate) fn sida(html: String) -> Response {
    fil("text/html; charset=utf-8", html)
}

pub(crate) async fn stilmall() -> Response {
    webbfil(Path("style.css".into())).await
}

pub(crate) async fn startsida() -> Response {
    fil("text/html; charset=utf-8", include_str!("../../../clients/web/index.html"))
}

pub(crate) async fn webbfil(Path(namn): Path<String>) -> Response {
    match FILER.iter().find(|(n, ..)| *n == namn) {
        Some((_, typ, innehall)) => fil(typ, *innehall),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alla_filer_i_webbklienten_finns_med() {
        let mapp = concat!(env!("CARGO_MANIFEST_DIR"), "/../../clients/web");
        for fil in std::fs::read_dir(mapp).unwrap() {
            let namn = fil.unwrap().file_name().into_string().unwrap();
            assert!(namn == "index.html" || FILER.iter().any(|(n, ..)| *n == namn), "{namn} saknas i FILER");
        }
    }

    #[test]
    fn sessionen_upphor_efter_en_tid_utan_anrop() {
        let s = Sessioner::default();
        let nyckel = s.skapa(7, "hash");
        assert_eq!(s.anvandare(&nyckel), Some((7, hash_token("hash"))));
        assert_eq!(s.anvandare("gissning"), None);
        let Some(gammal) = Instant::now().checked_sub(GILTIGHET) else { return };
        s.0.sessioner.lock().unwrap().values_mut().for_each(|s| s.senast = gammal);
        assert_eq!(s.anvandare(&nyckel), None);
    }
}
