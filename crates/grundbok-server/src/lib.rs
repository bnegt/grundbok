//! Grundbok HTTP-API-tjänst (Axum + OpenAPI 3.1 + säkerhetshärdning + realtids-SSE).

pub mod anslutning;
pub mod events;
pub mod logg;
pub mod losenord;
mod medlemmar;
mod nycklar;
pub mod plugin;
pub mod skrivbord;
pub mod start;
pub mod webb;

use std::collections::HashSet;
use std::convert::Infallible;
use std::net::SocketAddr;

use base64::Engine;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{ConnectInfo, DefaultBodyLimit, Multipart, Path, Query, Request, State};
use axum::http::uri::Authority;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Extension, Json, Router};
use chrono::NaiveDate;
use events::{EventBus, LiveEvent};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;
use grundbok_core::ab;
use grundbok_core::ab_bokslut;
use grundbok_core::ai_providers;
use grundbok_core::arsbokslut;
use grundbok_core::auth::hash_token;
use grundbok_core::bank::Avstamning;
use grundbok_core::bokslut::Dokumentation;
use grundbok_core::command::{self, Command, CommandResponse};
use grundbok_core::db::Andring;
use grundbok_core::dokument::{Dokument, DokumentRad};
use grundbok_core::faktura::{self, Faktura, FakturaRad, FakturaSummor, Kund};
use grundbok_core::foretag::{self, Bankkonto, Delagare, Foretag, Konto, Mall, NyttForetag, Rakenskapsar};
use grundbok_core::forslag::Forslag;
use grundbok_core::handelselogg::{self, Forsok, Handelse, HandelseDetalj, HandelseFilter};
use grundbok_core::ink2;
use grundbok_core::ink4;
use grundbok_core::inventarier::{self, Inventarie};
use grundbok_core::ixbrl;
use grundbok_core::k2_ab;
use grundbok_core::mall;
use grundbok_core::modul::ModulRegistry;
use grundbok_core::oversikt;
use grundbok_core::paket;
use grundbok_core::pdf;
use grundbok_core::bankfil::{self, Granskning, Kolumner};
use grundbok_core::planenlig;
use grundbok_core::rapporter::{self, BalansRapport, GrundbokRapport, HuvudbokKonto, Period, ResultatRapport};
use grundbok_core::reskontra;
use grundbok_core::sie;
use grundbok_core::tjanst::{self, NyRad, VerifikationDetalj, VerifikationFilter, VerifikationListrad};
use grundbok_core::kundfil;
use grundbok_core::underlag;
use grundbok_core::{angra, Actor, Bolagsform, Db, Fel, FileStore, ForetagCtx, Metod, Ore};
use serde::{Deserialize, Serialize};
use utoipa::{OpenApi, ToSchema};

/// Delat serverläge.
#[derive(Clone)]
pub struct AppState {
    pub db: Db,
    pub store: FileStore,
    pub moduler: ModulRegistry,
    pub events: EventBus,
    /// Lokal start-token (används i `--local` eller som tjänstetoken för betrodda klienter).
    pub service_token_hash: String,
    pub local_mode: bool,
    /// Namnen som servern nås på genom en proxy med HTTPS. Tomt i lokalt läge.
    pub servernamn: Vec<String>,
    /// Inloggade webbläsare.
    pub sessioner: webb::Sessioner,
    /// Om webbklienten får avsluta programmet.
    pub avslut: start::Avslut,
    /// Hur ett glömt lösenord återställs.
    pub aterstallning: losenord::Aterstallning,
    /// Processhanterare, tokens och biljetter för installerade plugin (#314).
    pub plugins: plugin::korning::PluginHanterare,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FelSvar {
    pub fel: String,
    /// Finns vid interna fel. Samma kod står i serverns logg.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub felkod: Option<String>,
}

impl FelSvar {
    fn ny(fel: impl Into<String>) -> Self {
        Self { fel: fel.into(), felkod: None }
    }
}

pub struct ApiError(pub Fel);

impl From<Fel> for ApiError {
    fn from(f: Fel) -> Self {
        Self(f)
    }
}

/// Felet i ett svar, så att [`logga_nekade`] slipper läsa kroppen.
#[derive(Clone)]
struct Orsak(String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        // Databasens egna spärrar, till exempel mot att ändra en bokförd verifikation. Texten är skriven för användaren.
        const SQLITE_CONSTRAINT_TRIGGER: &str = "1811";
        let status = match &self.0 {
            Fel::Regel(_) => StatusCode::BAD_REQUEST,
            Fel::Obehorig(_) => StatusCode::UNAUTHORIZED,
            Fel::Saknas(_) => StatusCode::NOT_FOUND,
            Fel::Konflikt(_) => StatusCode::CONFLICT,
            // En ändring utanför en händelse är ett programfel och inget användaren kan rätta
            Fel::Databas(sqlx::Error::Database(e))
                if e.code().as_deref() == Some(SQLITE_CONSTRAINT_TRIGGER)
                    && !e.message().starts_with("Ändring utanför en händelse") =>
            {
                return Self(Fel::konflikt(e.message())).into_response();
            }
            Fel::Databas(_) | Fel::Io(_) | Fel::Json(_) => return logg::internt_fel(&self.0),
        };
        let orsak = Orsak(self.0.to_string());
        (status, Extension(orsak.clone()), Json(FelSvar::ny(orsak.0))).into_response()
    }
}

type ApiResult<T> = std::result::Result<T, ApiError>;

#[derive(Debug, Deserialize, ToSchema)]
pub struct SkapaAnvandareReq {
    pub anvandarnamn: String,
    pub namn: String,
    pub epost: String,
    pub losenord: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct IdSvar {
    pub id: i64,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SkapaForetagReq {
    pub user_id: i64,
    pub namn: String,
    pub orgnr: String,
    pub form: String,
    pub metod: String,
    pub momsregistrerad: bool,
    pub momsperiod: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct BokforRadReq {
    pub konto: u16,
    /// Belopp i ören (debet +, kredit -).
    pub ore: i64,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct BokforReq {
    pub datum: String,
    pub text: String,
    pub motpart: String,
    #[serde(default)]
    pub hanvisning: String,
    #[serde(default = "default_kalla")]
    pub kalla: String,
    pub rader: Vec<BokforRadReq>,
    #[serde(default)]
    pub underlag_ids: Vec<i64>,
}

fn default_kalla() -> String {
    "manuell".to_string()
}

#[derive(Debug, Deserialize)]
struct PaketQuery {
    /// Exportera även om filer saknas eller är skadade. De listas då i manifestet.
    #[serde(default)]
    tillat_trasiga: bool,
}

#[derive(Debug, Deserialize)]
pub struct DryRunQuery {
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct RattaReq {
    pub datum: Option<String>,
    pub nya_rader: Option<Vec<BokforRadReq>>,
    pub text: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct ForslagReq {
    pub motivering: String,
    pub verifikation: BokforReq,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct GodkannReq {
    #[serde(default)]
    pub svar: String,
}

#[derive(Debug, Deserialize)]
pub struct ArQuery {
    pub ar_id: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct SieQuery {
    pub ar_id: Option<i64>,
    /// Bara saldon, utan verifikationer (SIE typ 1)
    #[serde(default)]
    pub bara_saldon: bool,
}

#[derive(Debug, Deserialize)]
pub struct RapportQuery {
    pub ar_id: Option<i64>,
    /// Bara en del av året. Utan datum gäller hela året.
    pub fran: Option<NaiveDate>,
    pub tom: Option<NaiveDate>,
    /// Ta med förra räkenskapsåret
    #[serde(default)]
    pub jamfor: bool,
}

#[derive(Debug, Deserialize)]
pub struct AvskrivningQuery {
    pub ar_id: Option<i64>,
    /// Månader som en enskild firma har drivits under sitt första år. Räkenskapsårets längd om inget anges.
    pub manader: Option<i32>,
}

#[derive(Debug, Deserialize)]
pub struct MomsQuery {
    pub fran: String,
    pub tom: String,
}

#[derive(Debug, Deserialize)]
pub struct DagQuery {
    pub dag: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SkapaWebhookReq {
    pub url: String,
    #[serde(default)]
    pub handelser: Vec<String>,
    #[serde(default)]
    pub hemlighet: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct RegistreraModulReq {
    pub namn: String,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default)]
    pub beskrivning: String,
    #[serde(default)]
    pub bas_url: String,
}

fn default_version() -> String {
    "0.1.0".to_string()
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Grundbok API",
        version = "0.1.0",
        description = "Fristående svensk bokföringsmotor med BFL-triggers, provkörning och idempotency."
    ),
    paths(
        health,
        lista_kommandon_ep,
        kor_kommando_ep,
        skapa_anvandare_ep,
        webb::hamta_session_ep,
        webb::logga_in_ep,
        webb::logga_ut_ep,
        webb::forsta_start_ep,
        webb::avsluta_ep,
        losenord::byt_losenord_ep,
        medlemmar::lista_ep,
        medlemmar::lagg_till_ep,
        medlemmar::andra_ep,
        medlemmar::ta_bort_ep,
        nycklar::lista_ep,
        nycklar::skapa_ep,
        nycklar::aterkalla_ep,
        losenord::begar_kod_ep,
        losenord::aterstall_losenord_ep,
        skapa_foretag_ep,
        hamta_foretag_ep,
        lista_konton_ep,
        lista_bankkonton_ep,
        granska_bankimport_ep,
        lista_bankimporter_ep,
        hamta_mall_ep,
        ladda_upp_mallbild_ep,
        forhandsvisa_mall_ep,
        lista_ar_ep,
        lista_verifikationer_ep,
        hamta_verifikation_ep,
        bokfor_ep,
        ratta_ep,
        resultat_ep,
        resultat_pdf_ep,
        balans_ep,
        balans_pdf_ep,
        huvudbok_ep,
        huvudbok_pdf_ep,
        grundbok_ep,
        grundbok_pdf_ep,
        moms_ep,
        sie4_ep,
        skapa_forslag_ep,
        lista_forslag_ep,
        hamta_forslag_ep,
        godkann_forslag_ep,
        oversikt_ep,
        k1_ep,
        k1_pdf_ep,
        hb_arsbokslut_pdf_ep,
        k2_ep,
        k2_pdf_ep,
        k2_ixbrl_ep,
        periodiseringsfonder_ep,
        periodisering_ep,
        genomgang_ep,
        stammoprotokoll_pdf_ep,
        lista_arsbokslut_ep,
        hamta_arsbokslut_ep,
        sparat_arsbokslut_pdf_ep,
        ink2_ep,
        ink2_blankett_ep,
        ink4_ep,
        sru_ep,
        sru_fil_ep,
        ab_agarskuld_ep,
        avskrivning_ep,
        reskontra_ep,
        reskontra_avstamning_ep,
        lista_kunder_ep,
        hamta_kund_ep,
        exportera_kunder_ep,
        granska_kundimport_ep,
        lista_fakturor_ep,
        hamta_faktura_ep,
        faktura_pdf_ep,
        lista_dokument_ep,
        hamta_dokument_ep,
        dokument_pdf_ep,
        lista_inventarier_ep,
        hamta_inventarie_ep,
        lista_delagare_ep,
        hamta_delagare_ep,
        delagarkapital_ep,
        lista_avstamningar_ep,
        hamta_avstamning_ep,
        lista_andringar_ep,
        hamta_andring_ep,
        lista_handelser_ep,
        hamta_handelse_ep,
        lista_handelser_utan_foretag_ep,
        lista_dokumentation_ep,
        hamta_dokumentation_ep,
        skapa_webhook_ep,
        lista_moduler_ep,
        registrera_modul_ep,
        ai_discover_ep,
    ),
    components(schemas(
        FelSvar,
        IdSvar,
        SkapaAnvandareReq,
        SkapaForetagReq,
        BokforRadReq,
        BokforReq,
        RattaReq,
        ForslagReq,
        GodkannReq,
        SkapaWebhookReq,
        RegistreraModulReq,
        webb::SessionSvar,
        webb::SessionAnvandare,
        webb::SessionForetag,
        webb::LoggaInReq,
        webb::ForstaStartReq,
        losenord::BytLosenordReq,
        medlemmar::NyMedlemReq,
        medlemmar::RollReq,
        nycklar::NyNyckelReq,
        losenord::AterstallningSvar,
        losenord::AterstallLosenordReq,
    ))
)]
pub struct ApiDoc;

fn ar_lokal_vard(vard: &str) -> bool {
    ["127.0.0.1", "localhost", "[::1]"].iter().any(|v| vard.eq_ignore_ascii_case(v))
}

/// Bara den egna datorn, med valfri port. `null` nekas: det skickas av sidor utan eget ursprung, även främmande.
fn ar_lokalt_ursprung(origin: &HeaderValue) -> bool {
    let Some(uri) = origin.to_str().ok().and_then(|s| s.parse::<Uri>().ok()) else {
        return false;
    };
    let vard = uri.host().unwrap_or_default();
    match uri.scheme_str() {
        Some("http" | "https") => ar_lokal_vard(vard),
        Some("tauri") => vard.eq_ignore_ascii_case("localhost"),
        _ => false,
    }
}

/// Sant om servern är inställd för namnet.
fn ar_servernamn(state: &AppState, vard: &str) -> bool {
    state.servernamn.iter().any(|n| n.eq_ignore_ascii_case(vard))
}

/// Middleware: Godtar bara den egna datorn och de inställda servernamnen, som skydd mot cross-origin och
/// DNS-rebinding från webbläsare. Servernamnen nås bara krypterat.
async fn local_origin_guard(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    if state.local_mode || !state.servernamn.is_empty() {
        let nekad = |fel: &str| (StatusCode::FORBIDDEN, Json(FelSvar::ny(fel))).into_response();
        let fran_servern = |v: &HeaderValue| {
            v.to_str().ok().and_then(|s| s.parse::<Uri>().ok()).is_some_and(|u| {
                u.scheme_str() == Some("https") && u.host().is_some_and(|h| ar_servernamn(&state, h))
            })
        };
        let ar_plugin_vag = req.uri().path().starts_with("/plugin/");
        let tillaten_origin = |o: &HeaderValue| {
            ar_lokalt_ursprung(o) || fran_servern(o) || (ar_plugin_vag && o.as_bytes() == b"null")
        };
        if !req.headers().get_all(header::ORIGIN).iter().all(tillaten_origin) {
            return nekad("Otillåten Origin mot lokal Grundbok-tjänst");
        }
        // Vid DNS-rebinding pekar ett främmande namn på den här datorn. Då avslöjar Host-namnet det.
        let lokal_host = |v: &HeaderValue| {
            v.to_str()
                .ok()
                .and_then(|s| s.parse::<Authority>().ok())
                .is_some_and(|a| ar_lokal_vard(a.host()) || ar_servernamn(&state, a.host()))
        };
        if !req.headers().get_all(header::HOST).iter().all(lokal_host)
            || !req.uri().host().is_none_or(|h| ar_lokal_vard(h) || ar_servernamn(&state, h))
        {
            return nekad("Otillåtet Host-namn mot lokal Grundbok-tjänst");
        }
        // Proxyn berättar om den tog emot anropet okrypterat
        if !state.local_mode && req.headers().get_all("x-forwarded-proto").iter().any(|v| v != "https") {
            return nekad("Anslutningen är inte krypterad. Använd https://");
        }
    }
    next.run(req).await
}

/// Vem som anropar: betrodd klient med tjänstetoken, en API-nyckel för ett visst företag,
/// en användare som har loggat in i webbklienten, eller ett körande plugin.
enum Inloggad {
    Tjanst,
    Nyckel { foretag_id: i64, actor: Actor, ratter: Vec<String> },
    Session(Actor),
    Plugin { namn: String },
}

async fn inloggad(state: &AppState, headers: &HeaderMap) -> ApiResult<Inloggad> {
    if !headers.contains_key(header::AUTHORIZATION) {
        if let Some(actor) = webb::session_actor(state, headers).await? {
            return Ok(Inloggad::Session(actor));
        }
    }
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .ok_or_else(|| Fel::obehorig("Saknar Authorization: Bearer-token"))?;
    let token_hash = hash_token(auth);
    if token_hash == state.service_token_hash {
        return Ok(Inloggad::Tjanst);
    }
    if let Some(namn) = state.plugins.verifiera_token_hash(&token_hash) {
        return Ok(Inloggad::Plugin { namn });
    }

    let row: Option<(i64, i64, String, String, i64, bool)> = sqlx::query_as(
        "SELECT k.foretag_id, k.anvandare_id, u.anvandarnamn, k.ratter, k.id, \
         COALESCE(k.senast_anvand < strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-1 hour'), 1) \
         FROM api_nyckel k JOIN anvandare u ON u.id = k.anvandare_id \
         WHERE k.nyckel_hash = ? AND k.aktiv = 1 AND u.aktiv = 1",
    )
    .bind(&token_hash)
    .fetch_optional(state.db.pool())
    .await
    .map_err(Fel::Databas)?;
    let Some((foretag_id, uid, uname, ratter_json, nyckel_id, anteckna)) = row else {
        return Err(Fel::obehorig("Ogiltig API-nyckel eller token").into());
    };
    if anteckna {
        // Får inte hindra anropet
        if let Err(e) = foretag::nyckel_anvand(&state.db, nyckel_id).await {
            tracing::warn!("Kunde inte anteckna när nyckel {nyckel_id} användes: {e}");
        }
    }
    Ok(Inloggad::Nyckel {
        foretag_id,
        actor: Actor::new(uid, uname, "api"),
        ratter: serde_json::from_str(&ratter_json).unwrap_or_default(),
    })
}

fn krav_ratt(ratter: &[String], kravd_ratt: &str) -> ApiResult<()> {
    if !ratter.iter().any(|r| r == kravd_ratt || r == "admin") {
        return Err(Fel::obehorig(format!("Saknar behörighet: {kravd_ratt}")).into());
    }
    Ok(())
}

/// Användaren som en betrodd klient anger med `X-Actor-Id`. Krävs när något skrivs.
async fn tjanst_actor(state: &AppState, headers: &HeaderMap, ar_skrivande: bool) -> ApiResult<Actor> {
    let actor_id_raw = headers.get("x-actor-id").and_then(|v| v.to_str().ok()).map(str::trim);
    let (actor_id, anvandarnamn) = match actor_id_raw {
        None | Some("") => {
            if ar_skrivande {
                return Err(ApiError(Fel::regel("X-Actor-Id krävs vid skrivande anrop med tjänstetoken")));
            }
            (0, "system".to_string())
        }
        Some(s) => {
            let id: i64 = s
                .parse()
                .map_err(|_| ApiError(Fel::regel(format!("Ogiltigt X-Actor-Id: '{s}'"))))?;
            let rad: Option<(String, bool)> =
                sqlx::query_as("SELECT anvandarnamn, aktiv FROM anvandare WHERE id = ?")
                    .bind(id)
                    .fetch_optional(state.db.pool())
                    .await
                    .map_err(Fel::Databas)?;
            match rad {
                Some((namn, true)) => (id, namn),
                Some((_, false)) => {
                    return Err(ApiError(Fel::regel(format!("Användare {id} (X-Actor-Id) är inaktiv"))));
                }
                None => {
                    return Err(ApiError(Fel::regel(format!("Användare {id} (X-Actor-Id) finns inte"))));
                }
            }
        }
    };
    let actor_name = headers
        .get("x-actor-name")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .unwrap_or(anvandarnamn);
    Ok(Actor::new(actor_id, actor_name, "service"))
}

/// Kontrollerar Bearer-token (tjänstetoken eller API-nyckel i databasen) och bygger `ForetagCtx`.
async fn authenticate(
    state: &AppState,
    headers: &HeaderMap,
    company_id: i64,
    kravd_ratt: &str,
) -> ApiResult<ForetagCtx> {
    match inloggad(state, headers).await? {
        Inloggad::Tjanst => {
            let actor = tjanst_actor(state, headers, kravd_ratt != "las").await?;
            Ok(ForetagCtx::new(company_id, actor))
        }
        Inloggad::Nyckel { foretag_id, actor, ratter } => {
            if foretag_id != company_id {
                return Err(Fel::obehorig("Nyckeln gäller inte för valt företag").into());
            }
            krav_ratt(&ratter, kravd_ratt)?;
            Ok(ForetagCtx::new(company_id, actor))
        }
        Inloggad::Session(actor) => {
            let ratter = webb::ratter(state, company_id, actor.user_id)
                .await?
                .ok_or_else(|| Fel::obehorig("Du har inte tillgång till företaget"))?;
            krav_ratt(&ratter, kravd_ratt)?;
            Ok(ForetagCtx::new(company_id, actor))
        }
        Inloggad::Plugin { namn } => {
            autentisera_plugin(state, headers, company_id, &namn, kravd_ratt).await
        }
    }
}

/// Kontrollerar pluginets aktivering, godkända rättigheter och eventuell biljett (`X-Plugin-Ticket`).
/// Ett plugin får aldrig rättigheten `admin`, skrivning kräver alltid en giltig biljett, och
/// effektiv rättighet är snittet av pluginets godkända rättigheter och användarens rättigheter.
async fn autentisera_plugin(
    state: &AppState,
    headers: &HeaderMap,
    company_id: i64,
    namn: &str,
    kravd_ratt: &str,
) -> ApiResult<ForetagCtx> {
    if kravd_ratt == "admin" {
        return Err(Fel::obehorig("Ett plugin får aldrig utföra åtgärder som kräver admin").into());
    }
    let aktivt = grundbok_core::modul::hamta_aktivt_plugin(&state.db, company_id, namn)
        .await?
        .ok_or_else(|| Fel::obehorig("Pluginet är inte aktiverat för valt företag"))?;
    let godkanda = aktivt.godkanda_ratter();
    let data_dir = plugin_data_dir(state);
    if let Ok(inst) = plugin::installera::hamta_installerat(&data_dir, namn) {
        if grundbok_core::modul::kraver_nytt_godkannande(&godkanda, &inst.ratter) {
            return Err(Fel::obehorig(
                "Pluginet har uppdaterats och begär fler rättigheter som måste godkännas av en administratör",
            )
            .into());
        }
    }
    if !godkanda.iter().any(|r| r == kravd_ratt) {
        return Err(Fel::obehorig(format!("Pluginet saknar godkänd behörighet: {kravd_ratt}")).into());
    }

    let biljett_raw = headers
        .get("x-plugin-ticket")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let Some(biljett_str) = biljett_raw else {
        if kravd_ratt != "las" {
            return Err(Fel::obehorig("Skrivning från ett plugin kräver en giltig biljett").into());
        }
        return Ok(ForetagCtx::new(
            company_id,
            Actor::new(0, format!("plugin:{namn}"), format!("plugin:{namn}")),
        ));
    };

    let biljett = state
        .plugins
        .hamta_biljett(biljett_str)
        .ok_or_else(|| Fel::obehorig("Ogiltig eller utgången pluginbiljett"))?;
    if biljett.plugin_namn != namn || biljett.foretag_id != company_id {
        return Err(Fel::obehorig("Biljetten gäller inte för detta företag eller plugin").into());
    }

    match &biljett.kalla {
        plugin::korning::BiljettKalla::Session {
            sessionsnyckel_hash,
            losenord_hash,
        } => {
            let Some((uid, sess_losen)) = state.sessioner.ar_giltig_hash(sessionsnyckel_hash) else {
                return Err(Fel::obehorig("Inloggningen har upphört och biljetten gäller inte längre").into());
            };
            if uid != biljett.anvandare_id || sess_losen != *losenord_hash {
                return Err(Fel::obehorig("Inloggningen har upphört och biljetten gäller inte längre").into());
            }
            let rad: Option<(String, String)> = sqlx::query_as(
                "SELECT anvandarnamn, losenord_hash FROM anvandare WHERE id = ? AND aktiv = 1",
            )
            .bind(biljett.anvandare_id)
            .fetch_optional(state.db.pool())
            .await
            .map_err(Fel::Databas)?;
            let Some((anvandarnamn, db_hash)) = rad else {
                return Err(Fel::obehorig("Användaren är inaktiv").into());
            };
            if hash_token(&db_hash) != *losenord_hash {
                return Err(Fel::obehorig("Lösenordet har ändrats och biljetten gäller inte längre").into());
            }
            let anv_ratter = webb::ratter(state, company_id, biljett.anvandare_id)
                .await?
                .ok_or_else(|| Fel::obehorig("Användaren är inte längre medlem i företaget"))?;
            krav_ratt(&anv_ratter, kravd_ratt)?;
            Ok(ForetagCtx::new(
                company_id,
                Actor::new(biljett.anvandare_id, anvandarnamn, format!("plugin:{namn}")),
            ))
        }
        plugin::korning::BiljettKalla::Nyckel { nyckel_hash } => {
            let rad: Option<(String, String)> = sqlx::query_as(
                "SELECT u.anvandarnamn, k.ratter FROM api_nyckel k \
                 JOIN anvandare u ON u.id = k.anvandare_id \
                 WHERE k.nyckel_hash = ? AND k.aktiv = 1 AND k.foretag_id = ? \
                   AND k.anvandare_id = ? AND u.aktiv = 1",
            )
            .bind(nyckel_hash)
            .bind(company_id)
            .bind(biljett.anvandare_id)
            .fetch_optional(state.db.pool())
            .await
            .map_err(Fel::Databas)?;
            let Some((anvandarnamn, nyckel_ratter_json)) = rad else {
                return Err(Fel::obehorig("API-nyckeln har återkallats och biljetten gäller inte längre").into());
            };
            let nyckel_ratter: Vec<String> = serde_json::from_str(&nyckel_ratter_json).unwrap_or_default();
            krav_ratt(&nyckel_ratter, kravd_ratt)?;
            let anv_ratter = webb::ratter(state, company_id, biljett.anvandare_id)
                .await?
                .ok_or_else(|| Fel::obehorig("Användaren är inte längre medlem i företaget"))?;
            krav_ratt(&anv_ratter, kravd_ratt)?;
            Ok(ForetagCtx::new(
                company_id,
                Actor::new(biljett.anvandare_id, anvandarnamn, format!("plugin:{namn}")),
            ))
        }
        plugin::korning::BiljettKalla::Tjanst { .. } => {
            if biljett.ar_tjanst_utgangen() {
                return Err(Fel::obehorig("Biljetten har gått ut").into());
            }
            let rad: Option<(String,)> =
                sqlx::query_as("SELECT anvandarnamn FROM anvandare WHERE id = ? AND aktiv = 1")
                    .bind(biljett.anvandare_id)
                    .fetch_optional(state.db.pool())
                    .await
                    .map_err(Fel::Databas)?;
            let Some((anvandarnamn,)) = rad else {
                return Err(Fel::obehorig("Användaren är inaktiv").into());
            };
            let anv_ratter = webb::ratter(state, company_id, biljett.anvandare_id)
                .await?
                .ok_or_else(|| Fel::obehorig("Användaren är inte längre medlem i företaget"))?;
            krav_ratt(&anv_ratter, kravd_ratt)?;
            Ok(ForetagCtx::new(
                company_id,
                Actor::new(biljett.anvandare_id, anvandarnamn, format!("plugin:{namn}")),
            ))
        }
    }
}

async fn resolve_ar(db: &Db, company_id: i64, ar_id: Option<i64>) -> ApiResult<Rakenskapsar> {
    let ar = if let Some(id) = ar_id {
        sqlx::query_as::<_, Rakenskapsar>(
            "SELECT * FROM rakenskapsar WHERE id = ? AND foretag_id = ?",
        )
        .bind(id)
        .bind(company_id)
        .fetch_optional(db.pool())
        .await
        .map_err(Fel::Databas)?
    } else {
        sqlx::query_as::<_, Rakenskapsar>(
            "SELECT * FROM rakenskapsar WHERE foretag_id = ? ORDER BY start DESC LIMIT 1",
        )
        .bind(company_id)
        .fetch_optional(db.pool())
        .await
        .map_err(Fel::Databas)?
    };
    ar.ok_or_else(|| Fel::saknas("Räkenskapsår saknas").into())
}

// ── Endpoints ─────────────────────────────────────────────────────────────────

#[utoipa::path(get, path = "/health", responses((status = 200, description = "OK")))]
async fn health() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "status": "ok", "motor": "grundbok-rust" }))
}

async fn openapi_json() -> Json<utoipa::openapi::OpenApi> {
    Json(ApiDoc::openapi())
}

async fn docs_html() -> Html<&'static str> {
    Html(
        r#"<!doctype html><html lang="sv"><head><meta charset="utf-8"><title>Grundbok API</title></head>
        <body style="font-family:system-ui;max-width:860px;margin:2rem auto;padding:0 1rem">
        <h1>Grundbok OpenAPI 3.1</h1>
        <p>OpenAPI-specifikationen finns på <a href="/openapi.json"><code>/openapi.json</code></a>.</p>
        <pre id="spec" style="background:#f5f5f5;padding:1rem;overflow:auto;border-radius:6px">Laddar...</pre>
        <script>fetch('/openapi.json').then(r=>r.json()).then(d=>{document.getElementById('spec').textContent=JSON.stringify(d,null,2)})</script>
        </body></html>"#,
    )
}

#[utoipa::path(post, path = "/api/v1/auth/users", request_body = SkapaAnvandareReq, responses((status = 201, body = IdSvar)))]
async fn skapa_anvandare_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<SkapaAnvandareReq>,
) -> ApiResult<(StatusCode, Json<IdSvar>)> {
    let (actor, foretag_id) = match inloggad(&state, &headers).await? {
        Inloggad::Tjanst => {
            // I en tom databas finns ingen att ange. Den första användaren skapas med bara tjänstetoken.
            let (finns,): (bool,) = sqlx::query_as("SELECT EXISTS (SELECT 1 FROM anvandare)")
                .fetch_one(state.db.pool())
                .await
                .map_err(Fel::Databas)?;
            let actor = if finns {
                tjanst_actor(&state, &headers, true).await?
            } else {
                Actor::new(0, "system", "service")
            };
            (actor, None)
        }
        Inloggad::Nyckel { foretag_id, actor, ratter } => {
            krav_ratt(&ratter, "admin")?;
            (actor, Some(foretag_id))
        }
        Inloggad::Session(_) | Inloggad::Plugin { .. } => {
            return Err(Fel::obehorig("Fler användare skapas med tjänstetoken eller en API-nyckel").into());
        }
    };
    let svar = foretag::skapa_anvandare_som(
        &state.db,
        &actor,
        foretag_id,
        &req.anvandarnamn,
        &req.namn,
        &req.epost,
        &req.losenord,
    )
    .await;
    let id = med_logg(&state, foretag_id, &actor, "skapa_anvandare", svar).await?;
    Ok((StatusCode::CREATED, Json(IdSvar { id })))
}

#[utoipa::path(post, path = "/api/v1/companies", request_body = SkapaForetagReq, responses((status = 201)))]
async fn skapa_foretag_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<SkapaForetagReq>,
) -> ApiResult<(StatusCode, Json<Foretag>)> {
    let actor = match inloggad(&state, &headers).await? {
        Inloggad::Tjanst => tjanst_actor(&state, &headers, true).await?,
        Inloggad::Nyckel { actor, ratter, .. } => {
            krav_ratt(&ratter, "admin")?;
            if req.user_id != actor.user_id {
                return Err(Fel::obehorig("Med en API-nyckel kan företaget bara skapas åt nyckelns egen användare").into());
            }
            actor
        }
        Inloggad::Session(actor) => {
            if req.user_id != actor.user_id || !webb::far_skapa_foretag(&state, actor.user_id).await? {
                return Err(Fel::obehorig("Bara en administratör kan skapa ett nytt företag, och bara åt sig själv").into());
            }
            actor
        }
        Inloggad::Plugin { .. } => {
            return Err(Fel::obehorig("Ett plugin kan inte skapa nya företag").into());
        }
    };
    let svar = foretag::skapa_foretag_som(
        &state.db,
        &actor,
        req.user_id,
        NyttForetag {
            namn: req.namn,
            orgnr: req.orgnr,
            form: Bolagsform::parse(&req.form)?,
            metod: Metod::parse(&req.metod)?,
            momsregistrerad: req.momsregistrerad,
            momsperiod: req.momsperiod,
            ar_borjar: None,
        },
    )
    .await;
    let f = med_logg(&state, None, &actor, "skapa_foretag", svar).await?;
    Ok((StatusCode::CREATED, Json(f)))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}", responses((status = 200)))]
async fn hamta_foretag_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<Foretag>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    Ok(Json(foretag::hamta_foretag(&state.db, ctx.id()).await?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/accounts", responses((status = 200)))]
async fn lista_konton_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<Vec<Konto>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let map = foretag::alla_konton(&state.db, ctx.id()).await?;
    Ok(Json(map.into_values().collect()))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/bank/accounts", responses((status = 200)))]
async fn lista_bankkonton_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<Vec<Bankkonto>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    Ok(Json(foretag::lista_bankkonton(&state.db, ctx.id()).await?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/template", responses((status = 200)))]
async fn hamta_mall_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<Mall>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    Ok(Json(foretag::hamta_mall(&state.db, ctx.id()).await?))
}

#[derive(Deserialize)]
struct MallbildQuery {
    /// Fältet i mallen som bilden är till för, till exempel `logotyp` eller `brevpapper`.
    falt: String,
}

#[utoipa::path(post, path = "/api/v1/companies/{company_id}/template/images", responses((status = 201), (status = 400)))]
async fn ladda_upp_mallbild_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<MallbildQuery>,
    mut multipart: Multipart,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let ctx = authenticate(&state, &headers, company_id, "admin").await?;
    let falt = multipart.next_field().await.map_err(|e| Fel::regel(format!("Fel vid filuppladdning: {e}")))?;
    let falt = falt.ok_or_else(|| Fel::regel("Ingen fil skickades med"))?;
    let bytes = falt.bytes().await.map_err(|e| Fel::regel(format!("Kunde inte läsa fil: {e}")))?;
    let fil = mall::spara_bild(&state.store, &ctx, &q.falt, &bytes)?;
    Ok((StatusCode::CREATED, Json(serde_json::json!({ "falt": q.falt, "fil": fil }))))
}

#[derive(Deserialize)]
struct MallslagQuery {
    slag: Option<String>,
}

#[utoipa::path(post, path = "/api/v1/companies/{company_id}/template/preview/pdf", request_body = serde_json::Value, responses((status = 200), (status = 400)))]
async fn forhandsvisa_mall_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<MallslagQuery>,
    Json(andring): Json<foretag::UppdateraMall>,
) -> ApiResult<Response> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let slag = q.slag.as_deref().unwrap_or("faktura");
    let bytes = mall::forhandsvisning(&state.db, &state.store, ctx.id(), slag, &andring).await?;
    Ok(([(header::CONTENT_TYPE, "application/pdf")], bytes).into_response())
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/fiscal-years", responses((status = 200)))]
async fn lista_ar_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<Vec<Rakenskapsar>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let rows: Vec<Rakenskapsar> =
        sqlx::query_as("SELECT * FROM rakenskapsar WHERE foretag_id = ? ORDER BY start DESC")
            .bind(ctx.id())
            .fetch_all(state.db.pool())
            .await
            .map_err(Fel::Databas)?;
    Ok(Json(rows))
}

#[derive(Deserialize)]
struct VerifikationQuery {
    ar_id: Option<i64>,
    #[serde(alias = "sok")]
    q: Option<String>,
    fran: Option<String>,
    tom: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

#[derive(Deserialize)]
struct HuvudbokQuery {
    ar_id: Option<i64>,
    #[serde(alias = "account")]
    konto: Option<u16>,
    fran: Option<NaiveDate>,
    tom: Option<NaiveDate>,
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/vouchers", responses((status = 200)))]
async fn lista_verifikationer_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<VerifikationQuery>,
) -> ApiResult<Json<Vec<VerifikationListrad>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let fran = match q.fran.as_deref() {
        Some(s) if !s.trim().is_empty() => Some(
            NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d")
                .map_err(|_| Fel::regel("Ogiltigt från-datum (YYYY-MM-DD)"))?,
        ),
        _ => None,
    };
    let tom = match q.tom.as_deref() {
        Some(s) if !s.trim().is_empty() => Some(
            NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d")
                .map_err(|_| Fel::regel("Ogiltigt till-datum (YYYY-MM-DD)"))?,
        ),
        _ => None,
    };
    let filter = VerifikationFilter {
        sok: q.q,
        fran,
        tom,
        limit: q.limit,
        offset: q.offset,
    };
    let vers = tjanst::lista_verifikationer(&state.db, ar.id, &filter).await?;
    Ok(Json(vers))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/vouchers/{voucher_id}", responses((status = 200), (status = 404)))]
async fn hamta_verifikation_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, voucher_id)): Path<(i64, i64)>,
) -> ApiResult<Json<VerifikationDetalj>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let detalj = tjanst::hamta_verifikation(&state.db, ctx.id(), voucher_id).await?;
    Ok(Json(detalj))
}

enum IdemReservation {
    Cached(StatusCode, CommandResponse),
    Reserved,
}

/// Reserverar en `Idempotency-Key` atomärt under skrivlås (`BEGIN IMMEDIATE`).
/// Samtidiga anrop med samma nyckel väntar tills det första är klart och får exakt samma svar.
/// Samma nyckel med annat innehåll eller kommando nekas direkt.
async fn reserve_idempotency(
    db: &Db,
    foretag_id: i64,
    key: &str,
    cmd_name: &str,
    request_hash: &str,
) -> ApiResult<IdemReservation> {
    for _ in 0..200 {
        let mut tx = db.begin_write().await?;
        let existing: Option<(i64, String, String)> = sqlx::query_as(
            "SELECT statuskod, svar_json, request_hash FROM idempotency_post WHERE foretag_id = ? AND nyckel = ?",
        )
        .bind(foretag_id)
        .bind(key)
        .fetch_optional(&mut *tx)
        .await
        .map_err(Fel::Databas)?;

        match existing {
            Some((_, _, sparad_hash)) if sparad_hash != request_hash => {
                return Err(Fel::konflikt(
                    "Idempotency-Key har redan använts med ett annat innehåll eller kommando.",
                )
                .into());
            }
            Some((code, body, _)) if code > 0 => {
                drop(tx);
                let status = StatusCode::from_u16(code as u16).unwrap_or(StatusCode::OK);
                let resp: CommandResponse = serde_json::from_str(&body).map_err(Fel::Json)?;
                return Ok(IdemReservation::Cached(status, resp));
            }
            Some(_) => {
                // Pågående (eller avbruten) begäran med samma nyckel – släpp låset och vänta kort.
                drop(tx);
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            None => {
                sqlx::query(
                    "INSERT INTO idempotency_post (foretag_id, nyckel, metod, sokvag, request_hash, statuskod, svar_json) \
                     VALUES (?, ?, 'COMMAND', ?, ?, 0, '')",
                )
                .bind(foretag_id)
                .bind(key)
                .bind(cmd_name)
                .bind(request_hash)
                .execute(&mut *tx)
                .await
                .map_err(Fel::Databas)?;
                tx.commit().await.map_err(Fel::Databas)?;
                return Ok(IdemReservation::Reserved);
            }
        }
    }
    Err(Fel::konflikt(
        "En begäran med samma Idempotency-Key pågår redan eller avbröts. Kontrollera bokföringen innan du försöker igen.",
    )
    .into())
}

/// Den gemensamma kommandokanalen för både `POST /commands` och alla REST-endpoints.
/// Hanterar autentisering, atomär `Idempotency-Key`, `dry_run` och domänhändelser på ett enda ställe.
async fn dispatch_command(
    state: &AppState,
    headers: &HeaderMap,
    company_id: i64,
    cmd: Command,
    dry_run: bool,
) -> ApiResult<(StatusCode, CommandResponse)> {
    let ctx = match cmd {
        // Samma behörighet som för det som ångras
        Command::AngraHandelse { handelse_id } if !dry_run => {
            let ratt = angra::kravd_ratt(&state.db, company_id, handelse_id).await?;
            authenticate(state, headers, company_id, ratt).await?
        }
        _ => authenticate(state, headers, company_id, cmd.kravd_ratt(dry_run)).await?,
    };
    let cmd_name = cmd.namn();

    let idem_key = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let request_hash = if !dry_run && idem_key.is_some() {
        let canonical = serde_json::to_string(&cmd).map_err(Fel::Json)?;
        hash_token(&canonical)
    } else {
        String::new()
    };

    if !dry_run {
        if let Some(ref key) = idem_key {
            if let IdemReservation::Cached(status, resp) =
                reserve_idempotency(&state.db, ctx.id(), key, cmd_name, &request_hash).await?
            {
                return Ok((status, resp));
            }
        }
    }

    let exec_res = command::execute_med_filer(&state.db, Some(&state.store), &state.moduler, &ctx, cmd, dry_run).await;
    let resp = match exec_res {
        Ok(r) => r,
        Err(e) => {
            if !dry_run {
                if let Some(ref key) = idem_key {
                    let _ = sqlx::query(
                        "DELETE FROM idempotency_post WHERE foretag_id = ? AND nyckel = ? AND statuskod = 0",
                    )
                    .bind(ctx.id())
                    .bind(key)
                    .execute(state.db.pool())
                    .await;
                }
            }
            return Err(e.into());
        }
    };
    let status = if dry_run { StatusCode::OK } else { StatusCode::CREATED };

    if !dry_run {
        if let Some(ref key) = idem_key {
            let body = serde_json::to_string(&resp).map_err(Fel::Json)?;
            sqlx::query(
                "UPDATE idempotency_post SET statuskod = ?, svar_json = ? WHERE foretag_id = ? AND nyckel = ?",
            )
            .bind(i64::from(status.as_u16()))
            .bind(&body)
            .bind(ctx.id())
            .bind(key)
            .execute(state.db.pool())
            .await
            .map_err(Fel::Databas)?;
        }
        sand_handelse(state, &ctx, resp.handelse_id, resp.result.clone()).await;
    }

    Ok((status, resp))
}

/// Skickar händelsen, och det den ledde till, till anslutna klienter. Utan id ändrades inget.
async fn sand_handelse(state: &AppState, ctx: &ForetagCtx, id: Option<i64>, data: serde_json::Value) {
    let Some(id) = id else { return };
    match handelselogg::med_foljder(&state.db, ctx.id(), id).await {
        Ok(rader) => {
            for h in rader {
                let mut ev = LiveEvent::ur_loggen(ctx.id(), h);
                if ev.seq == id {
                    ev.actor.clone_from(&ctx.actor.username);
                    ev.data = data.clone();
                }
                state.events.publish(ev);
            }
        }
        // Kommandot är redan sparat, och klienten får händelsen nästa gång den ansluter
        Err(e) => tracing::warn!("Händelse {id} kunde inte skickas i strömmen: {e}"),
    }
}

/// Loggar om något utanför kommandokanalen misslyckades.
async fn med_logg<T>(state: &AppState, foretag_id: Option<i64>, actor: &Actor, kommando: &str, svar: Result<T, Fel>) -> Result<T, Fel> {
    if let Err(fel) = &svar {
        let forsok = Forsok { foretag_id, actor: Some(actor), kommando, ..Forsok::default() };
        handelselogg::misslyckades(&state.db, forsok, fel).await;
    }
    svar
}

/// Middleware: sparar nekade anrop i händelseloggen, även från okända. Nyckeln sparas aldrig.
async fn logga_nekade(State(state): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let huvuden = req.headers().clone();
    let anrop = format!("{} {}", req.method(), logg::maska_sokvag(req.uri().path()));
    let kalla = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip().to_string()).unwrap_or_default();
    let svar = next.run(req).await;
    let status = svar.status();
    if !matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS) {
        return svar;
    }
    let (foretag_id, actor) = match status {
        StatusCode::UNAUTHORIZED => vem_nekades(&state, &huvuden, &anrop).await,
        // En främmande sida kan ha skickat med webbläsarens cookie. Det var inte användaren.
        _ => (None, None),
    };
    let orsak = svar.extensions().get::<Orsak>().map_or_else(
        || match status {
            StatusCode::TOO_MANY_REQUESTS => "För många inloggningsförsök".to_string(),
            _ => "Anropet kom från en otillåten sida eller ett otillåtet värdnamn".to_string(),
        },
        |o| o.0.clone(),
    );
    let forsok = Forsok { foretag_id, actor: actor.as_ref(), kommando: &anrop, kalla: &kalla, orsakad_av: None };
    handelselogg::nekades(&state.db, forsok, &orsak).await;
    svar
}

/// Företaget och användaren bakom ett nekat anrop, om de är kända. Företaget i adressen räcker inte som bevis.
async fn vem_nekades(state: &AppState, headers: &HeaderMap, anrop: &str) -> (Option<i64>, Option<Actor>) {
    match inloggad(state, headers).await {
        Ok(Inloggad::Nyckel { foretag_id, actor, .. }) => (Some(foretag_id), Some(actor)),
        Ok(Inloggad::Session(actor)) => {
            let id = anrop.split("/companies/").nth(1).and_then(|s| s.split('/').next()?.parse().ok());
            let medlem = match id {
                Some(id) => matches!(webb::ratter(state, id, actor.user_id).await, Ok(Some(_))),
                None => false,
            };
            (id.filter(|_| medlem), Some(actor))
        }
        _ => (None, None),
    }
}

#[utoipa::path(get, path = "/api/v1/commands", responses((status = 200, description = "Katalog över alla kommandon")))]
async fn lista_kommandon_ep() -> Json<serde_json::Value> {
    Json(serde_json::json!(Command::katalog()))
}

#[utoipa::path(post, path = "/api/v1/companies/{company_id}/commands", request_body = serde_json::Value, responses((status = 201), (status = 200)))]
async fn kor_kommando_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<DryRunQuery>,
    Json(raw): Json<serde_json::Value>,
) -> ApiResult<(StatusCode, Json<CommandResponse>)> {
    let cmd: Command = serde_json::from_value(raw)
        .map_err(|e| Fel::regel(format!("Ogiltigt kommando eller fält: {e}")))?;
    // Körs klart även om klienten kopplar ner, så att ett betalt AI-svar sparas och nyckeln inte blir hängande.
    let (status, resp) =
        tokio::spawn(async move { dispatch_command(&state, &headers, company_id, cmd, q.dry_run).await })
            .await
            .map_err(|_| Fel::regel("Kommandot avbröts av ett internt fel"))??;
    Ok((status, Json(resp)))
}

#[utoipa::path(post, path = "/api/v1/companies/{company_id}/vouchers", request_body = BokforReq, responses((status = 201), (status = 200)))]
async fn bokfor_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<DryRunQuery>,
    Json(req): Json<BokforReq>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let datum = NaiveDate::parse_from_str(&req.datum, "%Y-%m-%d")
        .map_err(|_| Fel::regel("Ogiltigt datum (ange ÅÅÅÅ-MM-DD)"))?;
    let cmd = Command::BokforVerifikation {
        datum,
        text: req.text,
        motpart: req.motpart,
        hanvisning: req.hanvisning,
        kalla: req.kalla,
        rader: req
            .rader
            .into_iter()
            .map(|r| NyRad { konto: r.konto, ore: Ore(r.ore) })
            .collect(),
        underlag_ids: req.underlag_ids,
    };
    let (status, resp) = dispatch_command(&state, &headers, company_id, cmd, q.dry_run).await?;
    Ok((status, Json(resp.result)))
}

#[utoipa::path(post, path = "/api/v1/companies/{company_id}/vouchers/{voucher_id}/correct", request_body = RattaReq, responses((status = 201)))]
async fn ratta_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, voucher_id)): Path<(i64, i64)>,
    Json(req): Json<RattaReq>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let datum = req
        .datum
        .as_deref()
        .map(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d"))
        .transpose()
        .map_err(|_| Fel::regel("Ogiltigt datum"))?;
    let nya_rader = req.nya_rader.map(|rs| {
        rs.into_iter()
            .map(|r| NyRad { konto: r.konto, ore: Ore(r.ore) })
            .collect()
    });
    let cmd = Command::RattaVerifikation {
        verifikation_id: voucher_id,
        datum,
        nya_rader,
        text: req.text,
    };
    let (status, resp) = dispatch_command(&state, &headers, company_id, cmd, false).await?;
    Ok((status, Json(resp.result)))
}

async fn lista_underlag_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<serde_json::Value>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let lista = underlag::lista(&state.db, ctx.id()).await?;
    Ok(Json(serde_json::to_value(lista).map_err(Fel::Json)?))
}

/// `Content-Disposition` med filens namn. HTTP-huvuden tål bara ASCII, så å, ä och ö skickas i `filename*` (RFC 6266).
fn content_disposition(satt: &str, filnamn: &str) -> String {
    let namn = FileStore::sanitize_filename(filnamn);
    let enkelt: String = namn.chars().map(|c| if c.is_ascii() { c } else { '_' }).collect();
    if enkelt == namn {
        return format!("{satt}; filename=\"{namn}\"");
    }
    let kodat: String = namn
        .bytes()
        .map(|b| match b {
            b'.' | b'-' | b'_' => char::from(b).to_string(),
            b if b.is_ascii_alphanumeric() => char::from(b).to_string(),
            b => format!("%{b:02X}"),
        })
        .collect();
    format!("{satt}; filename=\"{enkelt}\"; filename*=UTF-8''{kodat}")
}

async fn ladda_ner_underlag_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, receipt_id)): Path<(i64, i64)>,
) -> ApiResult<Response> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let (u, bytes) = underlag::hamta_fil(&state.db, &state.store, ctx.id(), receipt_id).await?;
    // Filtypen kommer från den som laddade upp. En webbsida som visades härifrån skulle kunna göra anrop som den
    // inloggade användaren, så bara bilder och PDF visas i webbläsaren. Resten laddas ner.
    let visas = matches!(
        u.mime.as_str(),
        "application/pdf" | "image/jpeg" | "image/png" | "image/webp" | "image/gif" | "image/heic"
    );
    let satt = if visas { "inline" } else { "attachment" };
    let disp = content_disposition(satt, &u.filnamn);
    Ok((
        [
            (header::CONTENT_TYPE, u.mime),
            (header::CONTENT_DISPOSITION, disp),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
        ],
        bytes,
    )
        .into_response())
}

async fn verifikation_bilagor_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, voucher_id)): Path<(i64, i64)>,
) -> ApiResult<Json<serde_json::Value>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let lista = underlag::for_verifikation(&state.db, ctx.id(), voucher_id).await?;
    Ok(Json(serde_json::to_value(lista).map_err(Fel::Json)?))
}

async fn upload_receipt_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    mut multipart: Multipart,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let ctx = authenticate(&state, &headers, company_id, "skriv").await?;
    if let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| Fel::regel(format!("Fel vid filuppladdning: {e}")))?
    {
        let filnamn = field.file_name().unwrap_or("underlag.bin").to_string();
        let mime = field
            .content_type()
            .unwrap_or("application/octet-stream")
            .to_string();
        let bytes = field
            .bytes()
            .await
            .map_err(|e| Fel::regel(format!("Kunde inte läsa fil: {e}")))?;
        let ctx = ctx.for_kommando("ladda_upp_underlag");
        let svar = underlag::spara(&state.db, &state.store, &ctx, &filnamn, &mime, &bytes).await;
        let u = med_logg(&state, Some(ctx.id()), &ctx.actor, "ladda_upp_underlag", svar).await?;
        let val = serde_json::to_value(&u).map_err(Fel::Json)?;
        sand_handelse(&state, &ctx, ctx.handelse_id(), val.clone()).await;
        return Ok((StatusCode::CREATED, Json(val)));
    }
    Err(Fel::regel("Ingen fil skickades med").into())
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/reports/income-statement", responses((status = 200)))]
async fn resultat_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<RapportQuery>,
) -> ApiResult<Json<ResultatRapport>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let period = Period::inom(&ar, q.fran, q.tom)?;
    Ok(Json(rapporter::resultatrapport_period(&state.db, &ar, period, q.jamfor).await?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/reports/balance-sheet", responses((status = 200)))]
async fn balans_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<RapportQuery>,
) -> ApiResult<Json<BalansRapport>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let period = Period::inom(&ar, q.fran, q.tom)?;
    Ok(Json(rapporter::balansrapport_period(&state.db, &ar, period, q.jamfor).await?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/reports/general-ledger", responses((status = 200)))]
async fn huvudbok_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<HuvudbokQuery>,
) -> ApiResult<Json<Vec<HuvudbokKonto>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let period = Period::inom(&ar, q.fran, q.tom)?;
    Ok(Json(rapporter::huvudbok(&state.db, &ar, q.konto, period).await?))
}

fn pdf_svar(bytes: Vec<u8>) -> Response {
    ([(header::CONTENT_TYPE, "application/pdf")], bytes).into_response()
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/reports/income-statement/pdf", responses((status = 200)))]
async fn resultat_pdf_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<RapportQuery>,
) -> ApiResult<Response> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let foretag = foretag::hamta_foretag(&state.db, ctx.id()).await?;
    let period = Period::inom(&ar, q.fran, q.tom)?;
    let rapport = rapporter::resultatrapport_period(&state.db, &ar, period, q.jamfor).await?;
    Ok(pdf_svar(pdf::resultatrapport_pdf(&foretag, &rapport, period, grundbok_core::types::idag())?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/reports/balance-sheet/pdf", responses((status = 200)))]
async fn balans_pdf_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<RapportQuery>,
) -> ApiResult<Response> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let foretag = foretag::hamta_foretag(&state.db, ctx.id()).await?;
    let period = Period::inom(&ar, q.fran, q.tom)?;
    let rapport = rapporter::balansrapport_period(&state.db, &ar, period, q.jamfor).await?;
    Ok(pdf_svar(pdf::balansrapport_pdf(&foretag, &rapport, period, grundbok_core::types::idag())?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/reports/general-ledger/pdf", responses((status = 200)))]
async fn huvudbok_pdf_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<HuvudbokQuery>,
) -> ApiResult<Response> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let foretag = foretag::hamta_foretag(&state.db, ctx.id()).await?;
    let period = Period::inom(&ar, q.fran, q.tom)?;
    let konton = rapporter::huvudbok(&state.db, &ar, q.konto, period).await?;
    Ok(pdf_svar(pdf::huvudbok_pdf(&foretag, &konton, period, grundbok_core::types::idag())?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/reports/journal", responses((status = 200)))]
async fn grundbok_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Json<GrundbokRapport>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    Ok(Json(rapporter::grundbok(&state.db, &ar).await?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/reports/journal/pdf", responses((status = 200)))]
async fn grundbok_pdf_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Response> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let foretag = foretag::hamta_foretag(&state.db, ctx.id()).await?;
    let gb = rapporter::grundbok(&state.db, &ar).await?;
    let bytes = pdf::grundbok_pdf(&foretag, &gb)?;
    Ok(([(header::CONTENT_TYPE, "application/pdf")], bytes).into_response())
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/reports/vat", responses((status = 200)))]
async fn moms_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<MomsQuery>,
) -> ApiResult<Json<std::collections::BTreeMap<String, i64>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let fran = NaiveDate::parse_from_str(&q.fran, "%Y-%m-%d").map_err(|_| Fel::regel("Ogiltigt från-datum"))?;
    let tom = NaiveDate::parse_from_str(&q.tom, "%Y-%m-%d").map_err(|_| Fel::regel("Ogiltigt till-datum"))?;
    Ok(Json(rapporter::momsrapport(&state.db, ctx.id(), fran, tom).await?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/reports/sie4", responses((status = 200)))]
async fn sie4_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<SieQuery>,
) -> ApiResult<Response> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let bytes = if q.bara_saldon {
        sie::exportera_saldon_pc8(&state.db, &ctx, &ar).await?
    } else {
        sie::exportera_pc8(&state.db, &ctx, &ar).await?
    };
    Ok(([(header::CONTENT_TYPE, "text/plain; charset=IBM437")], bytes).into_response())
}

#[utoipa::path(post, path = "/api/v1/companies/{company_id}/proposals", request_body = ForslagReq, responses((status = 201)))]
async fn skapa_forslag_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Json(req): Json<ForslagReq>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let datum = NaiveDate::parse_from_str(&req.verifikation.datum, "%Y-%m-%d")
        .map_err(|_| Fel::regel("Ogiltigt datum"))?;
    let cmd = Command::ForeslaVerifikation {
        motivering: req.motivering,
        datum,
        text: req.verifikation.text,
        motpart: req.verifikation.motpart,
        hanvisning: req.verifikation.hanvisning,
        kalla: req.verifikation.kalla,
        rader: req
            .verifikation
            .rader
            .into_iter()
            .map(|r| NyRad { konto: r.konto, ore: Ore(r.ore) })
            .collect(),
    };
    let (status, resp) = dispatch_command(&state, &headers, company_id, cmd, false).await?;
    Ok((status, Json(resp.result)))
}

#[utoipa::path(post, path = "/api/v1/companies/{company_id}/proposals/{proposal_id}/approve", request_body = GodkannReq, responses((status = 200)))]
async fn godkann_forslag_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, proposal_id)): Path<(i64, i64)>,
    Json(req): Json<GodkannReq>,
) -> ApiResult<Json<serde_json::Value>> {
    let cmd = Command::GodkannForslag {
        forslag_id: proposal_id,
        svar: req.svar,
    };
    let (_, resp) = dispatch_command(&state, &headers, company_id, cmd, false).await?;
    Ok(Json(resp.result))
}

async fn export_package_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<PaketQuery>,
) -> ApiResult<Response> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let paket = paket::exportera_paket(&state.db, &state.store, &ctx, q.tillat_trasiga).await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/zip"),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"grundbok-paket.zip\""),
        ],
        [("X-Grundbok-Trasiga-Filer", paket.trasiga.len().to_string())],
        paket.zip,
    )
        .into_response())
}

async fn kontroll_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<DagQuery>,
) -> ApiResult<Json<grundbok_core::kontroll::Bokforingskontroll>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let dag = match q.dag {
        Some(s) => NaiveDate::parse_from_str(&s, "%Y-%m-%d").map_err(|_| Fel::regel("Ogiltigt datum"))?,
        None => grundbok_core::types::idag(),
    };
    Ok(Json(grundbok_core::kontroll::kontrollera(&state.db, &state.store, &ctx, dag).await?))
}

async fn kontrollera_filer_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<paket::Filkontroll>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    Ok(Json(paket::kontrollera_filer(&state.db, &state.store, &ctx).await?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/overview", responses((status = 200)))]
async fn oversikt_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let kort = oversikt::kort(&state.db, &ar).await?;
    let manader = oversikt::manadsoversikt(&state.db, &ar).await?;
    Ok(Json(serde_json::json!({ "kort": kort, "manader": manader })))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/closing/k1", responses((status = 200)))]
async fn k1_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let k1 = arsbokslut::berakna(&state.db, &ar).await?;
    Ok(Json(serde_json::to_value(k1).map_err(Fel::Json)?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/closing/k1/pdf", responses((status = 200)))]
async fn k1_pdf_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Response> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let foretag = foretag::hamta_foretag(&state.db, ctx.id()).await?;
    let k1 = arsbokslut::berakna(&state.db, &ar).await?;
    let bytes = pdf::arsbokslut_pdf(&foretag, &k1)?;
    Ok(([(header::CONTENT_TYPE, "application/pdf")], bytes).into_response())
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/closing/hb-arsbokslut/pdf", responses((status = 200)))]
async fn hb_arsbokslut_pdf_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Response> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let hb = arsbokslut::berakna_hb(&state.db, &ctx, &ar).await?;
    let bytes = pdf::hb_arsbokslut_pdf(&hb)?;
    Ok(([(header::CONTENT_TYPE, "application/pdf")], bytes).into_response())
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/closing/statements", responses((status = 200)))]
async fn lista_arsbokslut_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<Vec<arsbokslut::SparatArsbokslut>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    Ok(Json(arsbokslut::lista(&state.db, ctx.id()).await?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/closing/statements/{statement_id}", responses((status = 200), (status = 404)))]
async fn hamta_arsbokslut_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, statement_id)): Path<(i64, i64)>,
) -> ApiResult<Json<arsbokslut::SparatArsbokslut>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    Ok(Json(arsbokslut::hamta(&state.db, ctx.id(), statement_id).await?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/closing/statements/{statement_id}/pdf", responses((status = 200), (status = 404)))]
async fn sparat_arsbokslut_pdf_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, statement_id)): Path<(i64, i64)>,
) -> ApiResult<Response> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let stmt = arsbokslut::hamta(&state.db, ctx.id(), statement_id).await?;
    let bytes = state.store.read_verified(&stmt.pdf, Some(&stmt.pdf_sha256))?;
    Ok(([(header::CONTENT_TYPE, "application/pdf")], bytes).into_response())
}

#[derive(Deserialize)]
struct K2Query {
    ar_id: Option<i64>,
    medelantal_anstallda: Option<u32>,
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/closing/k2", responses((status = 200)))]
async fn k2_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<K2Query>,
) -> ApiResult<Json<serde_json::Value>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let k2 = k2_ab::berakna_med_anstallda(&state.db, &ar, q.medelantal_anstallda).await?;
    Ok(Json(serde_json::to_value(k2).map_err(Fel::Json)?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/closing/k2/pdf", responses((status = 200)))]
async fn k2_pdf_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<K2Query>,
) -> ApiResult<Response> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let k2 = k2_ab::berakna_med_anstallda(&state.db, &ar, q.medelantal_anstallda).await?;
    let bytes = pdf::k2_arsredovisning_pdf(&k2)?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/pdf"),
            (header::CONTENT_DISPOSITION, "inline; filename=\"arsredovisning-k2.pdf\""),
        ],
        bytes,
    )
        .into_response())
}

/// Årsredovisningen som iXBRL-fil i Bolagsverkets format. Inget sparas och inget skickas in.
#[utoipa::path(post, path = "/api/v1/companies/{company_id}/closing/k2/ixbrl", request_body = serde_json::Value, responses((status = 200), (status = 400)))]
async fn k2_ixbrl_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
    Json(intyg): Json<ixbrl::Intyg>,
) -> ApiResult<Response> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let bytes = ixbrl::fil(&state.db, &ar, &intyg).await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/xhtml+xml; charset=utf-8".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"arsredovisning-{}-{}.xhtml\"", ar.start, ar.slut)),
        ],
        bytes,
    )
        .into_response())
}

/// Kostnader och intäkter som delvis hör till ett annat år: förslag, bokförda och att återföra.
#[utoipa::path(get, path = "/api/v1/companies/{company_id}/closing/accruals", responses((status = 200)))]
async fn periodisering_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Json<grundbok_core::periodisering::Oversikt>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    Ok(Json(grundbok_core::periodisering::oversikt(&state.db, ctx.id(), ar.id).await?))
}

/// Aktiebolagets periodiseringsfonder vid årets slut, per avsättningsår.
#[utoipa::path(get, path = "/api/v1/companies/{company_id}/closing/allocation-funds", responses((status = 200)))]
async fn periodiseringsfonder_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Json<Vec<ab_bokslut::Periodiseringsfond>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    Ok(Json(ab_bokslut::periodiseringsfonder(&state.db, &ar).await?))
}

/// Punkterna att gå igenom före årsavslutet, och vem som har gjort det och när.
#[utoipa::path(get, path = "/api/v1/companies/{company_id}/closing/review", responses((status = 200)))]
async fn genomgang_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let punkter: Vec<_> =
        ab_bokslut::GENOMGANG.iter().map(|(id, text)| serde_json::json!({ "id": id, "text": text })).collect();
    Ok(Json(serde_json::json!({
        "ar_id": ar.id,
        "punkter": punkter,
        "genomgang": ab_bokslut::genomgang(&ar),
    })))
}

/// Underlag till årsstämmans protokoll. `ar_id` är året som stämman behandlar.
#[utoipa::path(get, path = "/api/v1/companies/{company_id}/closing/meeting-minutes/pdf", responses((status = 200)))]
async fn stammoprotokoll_pdf_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Response> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let bytes = pdf::stammoprotokoll_pdf(&ab_bokslut::stammoprotokoll(&state.db, &ar).await?);
    Ok((
        [
            (header::CONTENT_TYPE, "application/pdf"),
            (header::CONTENT_DISPOSITION, "inline; filename=\"stammoprotokoll.pdf\""),
        ],
        bytes,
    )
        .into_response())
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/closing/ink2", responses((status = 200)))]
async fn ink2_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let ink = ink2::berakna(&state.db, &ar).await?;
    Ok(Json(serde_json::to_value(ink).map_err(Fel::Json)?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/closing/ink2/form", responses((status = 200)))]
async fn ink2_blankett_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let blankett = grundbok_core::ink2_blankett::berakna(&state.db, &ar).await?;
    Ok(Json(serde_json::to_value(blankett).map_err(Fel::Json)?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/ab/owner-debt", responses((status = 200)))]
async fn ab_agarskuld_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<serde_json::Value>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let saldon = ab::agarskuld_saldon(&state.db, ctx.id()).await?;
    let lista: Vec<serde_json::Value> = saldon
        .into_iter()
        .map(|(namn, ore)| serde_json::json!({ "namn": namn, "ore": ore }))
        .collect();
    Ok(Json(serde_json::json!(lista)))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/modules", responses((status = 200)))]
async fn lista_moduler_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<serde_json::Value>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let lista = state.moduler.lista_for_foretag(&state.db, ctx.id()).await?;
    Ok(Json(serde_json::to_value(lista).map_err(Fel::Json)?))
}

#[utoipa::path(post, path = "/api/v1/companies/{company_id}/modules", request_body = RegistreraModulReq, responses((status = 201)))]
async fn registrera_modul_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Json(req): Json<RegistreraModulReq>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let cmd = Command::RegistreraExternModul {
        namn: req.namn,
        version: req.version,
        beskrivning: req.beskrivning,
        bas_url: req.bas_url,
    };
    let (status, resp) = dispatch_command(&state, &headers, company_id, cmd, false).await?;
    Ok((status, Json(resp.result)))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/closing/ink4", responses((status = 200)))]
async fn ink4_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let ink = ink4::berakna(&state.db, &ar).await?;
    Ok(Json(serde_json::to_value(ink).map_err(Fel::Json)?))
}

/// Vad SRU-filerna till Skatteverket innehåller, vad som saknas och vad som hindrar nedladdningen.
#[utoipa::path(get, path = "/api/v1/companies/{company_id}/closing/sru", responses((status = 200)))]
async fn sru_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Json<grundbok_core::sru::SruUnderlag>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    Ok(Json(grundbok_core::sru::underlag(&state.db, &ar).await?))
}

/// `INFO.SRU` eller `BLANKETTER.SRU`. Skatteverket vill ha båda.
#[utoipa::path(get, path = "/api/v1/companies/{company_id}/closing/sru/{file}", responses((status = 200)))]
async fn sru_fil_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, file)): Path<(i64, String)>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Response> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    if !matches!(file.as_str(), "INFO.SRU" | "BLANKETTER.SRU") {
        return Err(Fel::saknas("Filen heter INFO.SRU eller BLANKETTER.SRU").into());
    }
    let (info, blanketter) = grundbok_core::sru::filer(&state.db, &ar, grundbok_core::types::nu_i_sverige()).await?;
    let innehall = if file == "INFO.SRU" { info } else { blanketter };
    Ok((
        [
            (header::CONTENT_TYPE, "text/plain; charset=ISO-8859-1".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{file}\"")),
        ],
        innehall,
    )
        .into_response())
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/depreciation", responses((status = 200)))]
async fn avskrivning_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<AvskrivningQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let f = foretag::hamta_foretag(&state.db, ctx.id()).await?;
    let mut svar = if f.bolagsform().juridisk() {
        serde_json::to_value(planenlig::berakna(&state.db, &ar).await?)
    } else {
        let manader = q.manader.map_or_else(|| planenlig::manader_i_ar(&ar), Ok)?;
        serde_json::to_value(inventarier::berakna(&state.db, &ar, manader).await?)
    }
    .map_err(Fel::Json)?;
    let mut conn = state.db.pool().acquire().await.map_err(Fel::Databas)?;
    svar["verifikation_id"] = serde_json::json!(inventarier::arets_avskrivning(&mut conn, ar.id).await?);
    Ok(Json(svar))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/ledger/{kind}", responses((status = 200)))]
async fn reskontra_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, kind)): Path<(i64, String)>,
    Query(q): Query<DagQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let slag = match kind.as_str() {
        "receivables" | "kund" => "kund",
        "payables" | "lev" => "lev",
        _ => return Err(Fel::regel("Välj receivables eller payables").into()),
    };
    let dag = match q.dag {
        Some(s) => NaiveDate::parse_from_str(&s, "%Y-%m-%d").map_err(|_| Fel::regel("Ogiltigt datum"))?,
        None => grundbok_core::types::idag(),
    };
    let r = reskontra::reskontra(&state.db, ctx.id(), slag, dag).await?;
    Ok(Json(serde_json::to_value(r).map_err(Fel::Json)?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/ledger/reconcile", responses((status = 200)))]
async fn reskontra_avstamning_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<DagQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let dag = match q.dag {
        Some(s) => NaiveDate::parse_from_str(&s, "%Y-%m-%d").map_err(|_| Fel::regel("Ogiltigt datum"))?,
        None => grundbok_core::types::idag(),
    };
    let a = reskontra::avstamning(&state.db, ctx.id(), dag).await?;
    Ok(Json(serde_json::to_value(a).map_err(Fel::Json)?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/payroll", responses((status = 200)))]
async fn egen_lon_oversikt_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<grundbok_core::egen_lon::EgenLonOversikt>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    Ok(Json(grundbok_core::egen_lon::oversikt(&state.db, ctx.id()).await?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/payroll/{payout_id}/pdf", responses((status = 200)))]
async fn egen_lon_pdf_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, payout_id)): Path<(i64, i64)>,
) -> ApiResult<Response> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let besked = grundbok_core::egen_lon::hamta_lonebesked(&state.db, ctx.id(), payout_id).await?;
    let bytes = grundbok_core::pdf::lonebesked_pdf(&besked);
    let filnamn = format!("lonebesked-{}-{:02}.pdf", besked.ar, besked.manad);
    Ok((
        [
            (header::CONTENT_TYPE, "application/pdf".to_string()),
            (header::CONTENT_DISPOSITION, format!("inline; filename=\"{filnamn}\"")),
        ],
        bytes,
    )
        .into_response())
}

#[derive(Serialize)]
struct FakturaDetalj {
    faktura: Faktura,
    rader: Vec<RadMedNetto>,
    summor: FakturaSummor,
}

#[derive(Serialize)]
struct RadMedNetto {
    #[serde(flatten)]
    rad: FakturaRad,
    /// Radens belopp utan moms
    netto_ore: Ore,
}

#[derive(Serialize)]
struct DokumentDetalj {
    dokument: Dokument,
    rader: Vec<DokumentradMedNetto>,
    summor: FakturaSummor,
}

#[derive(Serialize)]
struct DokumentradMedNetto {
    #[serde(flatten)]
    rad: DokumentRad,
    /// Radens belopp utan moms
    netto_ore: Ore,
}

#[derive(Deserialize)]
struct StatusFilterQuery {
    status: Option<String>,
}

#[derive(Deserialize)]
struct SlagFilterQuery {
    slag: Option<String>,
}

#[derive(Deserialize)]
struct AndringQuery {
    slag: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/customers", responses((status = 200)))]
async fn lista_kunder_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<Vec<Kund>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let rows: Vec<Kund> =
        sqlx::query_as("SELECT * FROM kund WHERE foretag_id = ? ORDER BY namn, id")
            .bind(ctx.id())
            .fetch_all(state.db.pool())
            .await
            .map_err(Fel::Databas)?;
    Ok(Json(rows))
}

/// Kundregistret som CSV-fil.
#[utoipa::path(get, path = "/api/v1/companies/{company_id}/customers/export", responses((status = 200)))]
async fn exportera_kunder_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Response> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let csv = kundfil::exportera(&state.db, ctx.id()).await?;
    let huvuden = [
        (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
        (header::CONTENT_DISPOSITION, "attachment; filename=\"kunder.csv\""),
    ];
    Ok((huvuden, csv).into_response())
}

#[derive(Deserialize, ToSchema)]
pub struct KundGranskaReq {
    /// CSV-filens text. Den första raden ska vara rubriker.
    pub innehall: String,
    /// Fältets namn och kolumnens nummer från noll. Gissas från rubrikerna om det utelämnas.
    #[serde(default)]
    pub kolumner: Option<std::collections::BTreeMap<String, usize>>,
}

/// Visar hur en CSV-fil med kunder skulle importeras. Sparar inget. Importera med kommandot `importera_kunder`.
#[utoipa::path(post, path = "/api/v1/companies/{company_id}/customers/import/preview", request_body = KundGranskaReq, responses((status = 200)))]
async fn granska_kundimport_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Json(req): Json<KundGranskaReq>,
) -> ApiResult<Json<kundfil::Kundgranskning>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    Ok(Json(kundfil::granska(&state.db, ctx.id(), &req.innehall, req.kolumner).await?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/customers/{customer_id}", responses((status = 200), (status = 404)))]
async fn hamta_kund_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, customer_id)): Path<(i64, i64)>,
) -> ApiResult<Json<Kund>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let kund: Kund = sqlx::query_as("SELECT * FROM kund WHERE id = ? AND foretag_id = ?")
        .bind(customer_id)
        .bind(ctx.id())
        .fetch_optional(state.db.pool())
        .await
        .map_err(Fel::Databas)?
        .ok_or_else(|| Fel::saknas("Kunden finns inte"))?;
    Ok(Json(kund))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/invoices", responses((status = 200)))]
async fn lista_fakturor_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<StatusFilterQuery>,
) -> ApiResult<Json<Vec<Faktura>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let rows: Vec<Faktura> = match q.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some("utkast") => sqlx::query_as(
            "SELECT * FROM faktura WHERE foretag_id = ? AND nummer IS NULL ORDER BY id DESC",
        )
        .bind(ctx.id())
        .fetch_all(state.db.pool())
        .await
        .map_err(Fel::Databas)?,
        Some("utfardad") => sqlx::query_as(
            "SELECT * FROM faktura WHERE foretag_id = ? AND nummer IS NOT NULL ORDER BY nummer DESC, id DESC",
        )
        .bind(ctx.id())
        .fetch_all(state.db.pool())
        .await
        .map_err(Fel::Databas)?,
        Some(other) => {
            return Err(Fel::regel(format!(
                "Okänd fakturastatus '{other}'. Välj utkast eller utfardad."
            ))
            .into());
        }
        None => sqlx::query_as("SELECT * FROM faktura WHERE foretag_id = ? ORDER BY id DESC")
            .bind(ctx.id())
            .fetch_all(state.db.pool())
            .await
            .map_err(Fel::Databas)?,
    };
    Ok(Json(rows))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/invoices/{invoice_id}", responses((status = 200), (status = 404)))]
async fn hamta_faktura_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, invoice_id)): Path<(i64, i64)>,
) -> ApiResult<Json<FakturaDetalj>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let faktura: Faktura = sqlx::query_as("SELECT * FROM faktura WHERE id = ? AND foretag_id = ?")
        .bind(invoice_id)
        .bind(ctx.id())
        .fetch_optional(state.db.pool())
        .await
        .map_err(Fel::Databas)?
        .ok_or_else(|| Fel::saknas("Fakturan finns inte"))?;
    let rader: Vec<FakturaRad> =
        sqlx::query_as("SELECT * FROM fakturarad WHERE faktura_id = ? ORDER BY id")
            .bind(faktura.id)
            .fetch_all(state.db.pool())
            .await
            .map_err(Fel::Databas)?;
    let summor = faktura::fakturasummor(&rader);
    let rader = rader.into_iter().map(|rad| RadMedNetto { netto_ore: rad.netto(), rad }).collect();
    Ok(Json(FakturaDetalj { faktura, rader, summor }))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/documents", responses((status = 200)))]
async fn lista_dokument_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<SlagFilterQuery>,
) -> ApiResult<Json<Vec<Dokument>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let rows: Vec<Dokument> = if let Some(slag) = q.slag.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        sqlx::query_as(
            "SELECT * FROM dokument WHERE foretag_id = ? AND slag = ? ORDER BY id DESC",
        )
        .bind(ctx.id())
        .bind(slag)
        .fetch_all(state.db.pool())
        .await
        .map_err(Fel::Databas)?
    } else {
        sqlx::query_as("SELECT * FROM dokument WHERE foretag_id = ? ORDER BY id DESC")
            .bind(ctx.id())
            .fetch_all(state.db.pool())
            .await
            .map_err(Fel::Databas)?
    };
    Ok(Json(rows))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/documents/{document_id}", responses((status = 200), (status = 404)))]
async fn hamta_dokument_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, document_id)): Path<(i64, i64)>,
) -> ApiResult<Json<DokumentDetalj>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let dokument: Dokument =
        sqlx::query_as("SELECT * FROM dokument WHERE id = ? AND foretag_id = ?")
            .bind(document_id)
            .bind(ctx.id())
            .fetch_optional(state.db.pool())
            .await
            .map_err(Fel::Databas)?
            .ok_or_else(|| Fel::saknas("Dokumentet finns inte"))?;
    let rader: Vec<DokumentRad> =
        sqlx::query_as("SELECT * FROM dokumentrad WHERE dokument_id = ? ORDER BY id")
            .bind(dokument.id)
            .fetch_all(state.db.pool())
            .await
            .map_err(Fel::Databas)?;
    let som_faktura: Vec<FakturaRad> = rader.iter().map(DokumentRad::som_fakturarad).collect();
    let summor = faktura::fakturasummor(&som_faktura);
    let rader =
        rader.into_iter().zip(&som_faktura).map(|(rad, f)| DokumentradMedNetto { rad, netto_ore: f.netto() }).collect();
    Ok(Json(DokumentDetalj { dokument, rader, summor }))
}

/// En PDF som sparades när dokumentet skickades, till exempel i programmet det flyttades från. Den visas som den är.
fn originalet(state: &AppState, fil: &str, sha256: &str) -> ApiResult<Response> {
    let bytes = state.store.read_verified(fil, Some(sha256).filter(|s| !s.is_empty()))?;
    Ok(([(header::CONTENT_TYPE, "application/pdf")], bytes).into_response())
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/documents/{document_id}/pdf", responses((status = 200), (status = 404)))]
async fn dokument_pdf_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, document_id)): Path<(i64, i64)>,
) -> ApiResult<Response> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let dok: Dokument = sqlx::query_as("SELECT * FROM dokument WHERE id = ? AND foretag_id = ?")
        .bind(document_id)
        .bind(ctx.id())
        .fetch_optional(state.db.pool())
        .await
        .map_err(Fel::Databas)?
        .ok_or_else(|| Fel::saknas("Dokumentet finns inte"))?;
    if !dok.pdf.is_empty() {
        return originalet(&state, &dok.pdf, "");
    }
    let kund: Kund = sqlx::query_as("SELECT * FROM kund WHERE id = ?")
        .bind(dok.kund_id)
        .fetch_one(state.db.pool())
        .await
        .map_err(Fel::Databas)?;
    let rader: Vec<DokumentRad> =
        sqlx::query_as("SELECT * FROM dokumentrad WHERE dokument_id = ? ORDER BY id")
            .bind(dok.id)
            .fetch_all(state.db.pool())
            .await
            .map_err(Fel::Databas)?;
    let foretag = foretag::hamta_foretag(&state.db, ctx.id()).await?;
    let (foretag, kund) = faktura::uppgifter_vid_utfardandet(foretag, kund, dok.kopia.as_deref());
    let utseende = mall::utseende(&state.db, &state.store, ctx.id(), &dok.slag, dok.nummer, dok.kopia.as_deref()).await?;
    let bytes = pdf::dokument_pdf(&foretag, &kund, &dok, &rader, &utseende)?;
    Ok(([(header::CONTENT_TYPE, "application/pdf")], bytes).into_response())
}

#[derive(Debug, Serialize)]
struct ForslagSvar {
    #[serde(flatten)]
    forslag: Forslag,
    skapad_av: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    nyckel_namn: Option<String>,
}

async fn berika_forslag(pool: &sqlx::SqlitePool, rader: Vec<Forslag>) -> ApiResult<Vec<ForslagSvar>> {
    let mut ut = Vec::with_capacity(rader.len());
    for forslag in rader {
        let skapad_av: String = sqlx::query_scalar(
            "SELECT COALESCE(NULLIF(namn, ''), anvandarnamn) FROM anvandare WHERE id = ?",
        )
        .bind(forslag.skapad_av_id)
        .fetch_optional(pool)
        .await
        .map_err(Fel::Databas)?
        .unwrap_or_else(|| format!("Användare #{}", forslag.skapad_av_id));
        let nyckel_namn: Option<String> = match forslag.nyckel {
            Some(nid) => sqlx::query_scalar("SELECT namn FROM api_nyckel WHERE id = ?")
                .bind(nid)
                .fetch_optional(pool)
                .await
                .map_err(Fel::Databas)?,
            None => None,
        };
        ut.push(ForslagSvar { forslag, skapad_av, nyckel_namn });
    }
    Ok(ut)
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/proposals", responses((status = 200)))]
async fn lista_forslag_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<StatusFilterQuery>,
) -> ApiResult<Json<Vec<ForslagSvar>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let rows: Vec<Forslag> = if let Some(status) = q.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        sqlx::query_as(
            "SELECT * FROM forslag WHERE foretag_id = ? AND status = ? ORDER BY id DESC",
        )
        .bind(ctx.id())
        .bind(status)
        .fetch_all(state.db.pool())
        .await
        .map_err(Fel::Databas)?
    } else {
        sqlx::query_as("SELECT * FROM forslag WHERE foretag_id = ? ORDER BY id DESC")
            .bind(ctx.id())
            .fetch_all(state.db.pool())
            .await
            .map_err(Fel::Databas)?
    };
    Ok(Json(berika_forslag(state.db.pool(), rows).await?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/proposals/{proposal_id}", responses((status = 200), (status = 404)))]
async fn hamta_forslag_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, proposal_id)): Path<(i64, i64)>,
) -> ApiResult<Json<ForslagSvar>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let row: Forslag = sqlx::query_as("SELECT * FROM forslag WHERE id = ? AND foretag_id = ?")
        .bind(proposal_id)
        .bind(ctx.id())
        .fetch_optional(state.db.pool())
        .await
        .map_err(Fel::Databas)?
        .ok_or_else(|| Fel::saknas("Förslaget finns inte"))?;
    let mut alla = berika_forslag(state.db.pool(), vec![row]).await?;
    Ok(Json(alla.remove(0)))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/assets", responses((status = 200)))]
async fn lista_inventarier_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<Vec<Inventarie>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let rows: Vec<Inventarie> =
        sqlx::query_as("SELECT * FROM inventarie WHERE foretag_id = ? ORDER BY anskaffad DESC, id DESC")
            .bind(ctx.id())
            .fetch_all(state.db.pool())
            .await
            .map_err(Fel::Databas)?;
    Ok(Json(rows))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/assets/{asset_id}", responses((status = 200), (status = 404)))]
async fn hamta_inventarie_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, asset_id)): Path<(i64, i64)>,
) -> ApiResult<Json<Inventarie>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let row: Inventarie =
        sqlx::query_as("SELECT * FROM inventarie WHERE id = ? AND foretag_id = ?")
            .bind(asset_id)
            .bind(ctx.id())
            .fetch_optional(state.db.pool())
            .await
            .map_err(Fel::Databas)?
            .ok_or_else(|| Fel::saknas("Inventarien finns inte"))?;
    Ok(Json(row))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/partners", responses((status = 200)))]
async fn lista_delagare_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<Vec<Delagare>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let rows: Vec<Delagare> =
        sqlx::query_as("SELECT * FROM delagare WHERE foretag_id = ? ORDER BY plats, id")
            .bind(ctx.id())
            .fetch_all(state.db.pool())
            .await
            .map_err(Fel::Databas)?;
    Ok(Json(rows))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/partners/{partner_id}", responses((status = 200), (status = 404)))]
async fn hamta_delagare_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, partner_id)): Path<(i64, i64)>,
) -> ApiResult<Json<Delagare>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let row: Delagare = sqlx::query_as("SELECT * FROM delagare WHERE id = ? AND foretag_id = ?")
        .bind(partner_id)
        .bind(ctx.id())
        .fetch_optional(state.db.pool())
        .await
        .map_err(Fel::Databas)?
        .ok_or_else(|| Fel::saknas("Delägaren finns inte"))?;
    Ok(Json(row))
}

/// Varje delägares kapital under ett räkenskapsår. Plus är delägarens tillgodohavande.
#[utoipa::path(get, path = "/api/v1/companies/{company_id}/partners/capital", responses((status = 200)))]
async fn delagarkapital_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Json<grundbok_core::delagare::Kapital>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    Ok(Json(grundbok_core::delagare::kapital(&state.db, &ctx, &ar).await?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/bank/reconciliations", responses((status = 200)))]
async fn lista_avstamningar_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Json<Vec<Avstamning>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let rows: Vec<Avstamning> = if let Some(ar_id) = q.ar_id {
        sqlx::query_as(
            "SELECT * FROM avstamning WHERE foretag_id = ? AND ar_id = ? ORDER BY datum DESC, id DESC",
        )
        .bind(ctx.id())
        .bind(ar_id)
        .fetch_all(state.db.pool())
        .await
        .map_err(Fel::Databas)?
    } else {
        sqlx::query_as(
            "SELECT * FROM avstamning WHERE foretag_id = ? ORDER BY datum DESC, id DESC",
        )
        .bind(ctx.id())
        .fetch_all(state.db.pool())
        .await
        .map_err(Fel::Databas)?
    };
    Ok(Json(rows))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/bank/reconciliations/{reconciliation_id}", responses((status = 200), (status = 404)))]
async fn hamta_avstamning_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, reconciliation_id)): Path<(i64, i64)>,
) -> ApiResult<Json<Avstamning>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let row: Avstamning =
        sqlx::query_as("SELECT * FROM avstamning WHERE id = ? AND foretag_id = ?")
            .bind(reconciliation_id)
            .bind(ctx.id())
            .fetch_optional(state.db.pool())
            .await
            .map_err(Fel::Databas)?
            .ok_or_else(|| Fel::saknas("Avstämningen finns inte"))?;
    Ok(Json(row))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/audit-log", responses((status = 200)))]
async fn lista_andringar_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<AndringQuery>,
) -> ApiResult<Json<Vec<Andring>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let rows = state
        .db
        .lista_andringar(ctx.id(), q.slag.as_deref(), q.limit, q.offset)
        .await?;
    Ok(Json(rows))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/audit-log/{entry_id}", responses((status = 200), (status = 404)))]
async fn hamta_andring_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, entry_id)): Path<(i64, i64)>,
) -> ApiResult<Json<Andring>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    Ok(Json(state.db.hamta_andring(ctx.id(), entry_id).await?))
}

/// Händelseloggen: allt som har hänt i företaget, även det som nekades. Senaste först.
#[utoipa::path(get, path = "/api/v1/companies/{company_id}/event-log", responses((status = 200)))]
async fn lista_handelser_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<HandelseFilter>,
) -> ApiResult<Json<Vec<Handelse>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    Ok(Json(handelselogg::lista(&state.db, Some(ctx.id()), &q).await?))
}

/// En händelse med det den ändrade, och om den kan ångras.
#[utoipa::path(get, path = "/api/v1/companies/{company_id}/event-log/{event_id}", responses((status = 200), (status = 404)))]
async fn hamta_handelse_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, event_id)): Path<(i64, i64)>,
) -> ApiResult<Json<HandelseDetalj>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    Ok(Json(handelselogg::hamta(&state.db, &ctx, event_id).await?))
}

/// Händelser som inte hör till något företag, till exempel anrop med okänd nyckel. Kräver tjänstetoken.
#[utoipa::path(get, path = "/api/v1/event-log", responses((status = 200)))]
async fn lista_handelser_utan_foretag_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HandelseFilter>,
) -> ApiResult<Json<Vec<Handelse>>> {
    if !matches!(inloggad(&state, &headers).await?, Inloggad::Tjanst) {
        return Err(Fel::obehorig("Serverns händelselogg kräver tjänstetoken").into());
    }
    Ok(Json(handelselogg::lista(&state.db, None, &q).await?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/system-docs", responses((status = 200)))]
async fn lista_dokumentation_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<Vec<Dokumentation>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let rows: Vec<Dokumentation> =
        sqlx::query_as("SELECT * FROM dokumentation WHERE foretag_id = ? ORDER BY version DESC")
            .bind(ctx.id())
            .fetch_all(state.db.pool())
            .await
            .map_err(Fel::Databas)?;
    Ok(Json(rows))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/system-docs/{doc_id}", responses((status = 200), (status = 404)))]
async fn hamta_dokumentation_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, doc_id)): Path<(i64, i64)>,
) -> ApiResult<Json<Dokumentation>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let row: Dokumentation =
        sqlx::query_as("SELECT * FROM dokumentation WHERE id = ? AND foretag_id = ?")
            .bind(doc_id)
            .bind(ctx.id())
            .fetch_optional(state.db.pool())
            .await
            .map_err(Fel::Databas)?
            .ok_or_else(|| Fel::saknas("Systemdokumentationen finns inte"))?;
    Ok(Json(row))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/invoices/{invoice_id}/pdf", responses((status = 200)))]
async fn faktura_pdf_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, invoice_id)): Path<(i64, i64)>,
) -> ApiResult<Response> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let f: Faktura = sqlx::query_as("SELECT * FROM faktura WHERE id = ? AND foretag_id = ?")
        .bind(invoice_id)
        .bind(ctx.id())
        .fetch_optional(state.db.pool())
        .await
        .map_err(Fel::Databas)?
        .ok_or_else(|| Fel::saknas("Fakturan finns inte"))?;
    if !f.pdf.is_empty() {
        return originalet(&state, &f.pdf, &f.pdf_sha256);
    }
    let kund: Kund = sqlx::query_as("SELECT * FROM kund WHERE id = ?")
        .bind(f.kund_id)
        .fetch_one(state.db.pool())
        .await
        .map_err(Fel::Databas)?;
    let rader: Vec<FakturaRad> =
        sqlx::query_as("SELECT * FROM fakturarad WHERE faktura_id = ? ORDER BY id")
            .bind(f.id)
            .fetch_all(state.db.pool())
            .await
            .map_err(Fel::Databas)?;
    let foretag = foretag::hamta_foretag(&state.db, ctx.id()).await?;
    let (foretag, kund) = faktura::uppgifter_vid_utfardandet(foretag, kund, f.kopia.as_deref());
    let utseende = mall::utseende(&state.db, &state.store, ctx.id(), "faktura", f.nummer, f.kopia.as_deref()).await?;
    let bytes = pdf::faktura_pdf(&foretag, &kund, &f, &rader, &utseende)?;
    Ok(([(header::CONTENT_TYPE, "application/pdf")], bytes).into_response())
}

#[derive(Deserialize)]
struct PluginRepoReq {
    #[serde(default)]
    repo: String,
    #[serde(default)]
    bekrafta_tredjepart: bool,
}

#[derive(Deserialize)]
struct PluginTaBortQuery {
    #[serde(default)]
    ta_bort_data: bool,
}

#[derive(Serialize)]
struct PluginListaSvar {
    installerade: Vec<plugin::manifest::InstalleratPlugin>,
    kan_hantera_i_webb: bool,
    demo: bool,
}

fn plugin_data_dir(state: &AppState) -> std::path::PathBuf {
    let rot = state.store.root();
    if rot.file_name().is_some_and(|n| n == grundbok_core::demo::FILKATALOG) {
        if let Some(p) = rot.parent() {
            return p.to_path_buf();
        }
    }
    rot.to_path_buf()
}

async fn krav_skrivbordsadmin(state: &AppState, headers: &HeaderMap) -> ApiResult<std::path::PathBuf> {
    let data_dir = plugin_data_dir(state);
    if grundbok_core::demo::ar_demokatalog(&data_dir) {
        return Err(Fel::regel("Plugin är avstängda i demoläget").into());
    }
    if !state.avslut.gar() {
        return Err(Fel::obehorig(
            "På en server installeras och hanteras plugin bara i terminalen med grundbok-server plugin",
        )
        .into());
    }
    let anv_id = match inloggad(state, headers).await? {
        Inloggad::Session(actor) | Inloggad::Nyckel { actor, .. } => actor.user_id,
        Inloggad::Tjanst | Inloggad::Plugin { .. } => {
            return Err(Fel::obehorig("Plugin i skrivbordsprogrammet kräver en inloggad administratör").into());
        }
    };
    let (saknar_admin,): (bool,) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM foretag f \
                        WHERE NOT EXISTS (SELECT 1 FROM medlemskap m \
                                          WHERE m.foretag_id = f.id AND m.anvandare_id = ? AND m.admin = 1))",
    )
    .bind(anv_id)
    .fetch_one(state.db.pool())
    .await
    .map_err(Fel::Databas)?;
    if saknar_admin {
        return Err(Fel::obehorig(
            "Bara den som är administratör i alla företag i databasen får installera eller ändra plugin",
        )
        .into());
    }
    Ok(data_dir)
}

async fn lista_plugins_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<PluginListaSvar>> {
    let _ = inloggad(&state, &headers).await?;
    let data_dir = plugin_data_dir(&state);
    let demo = grundbok_core::demo::ar_demokatalog(&data_dir);
    let installerade = if demo {
        Vec::new()
    } else {
        plugin::installera::lista(&data_dir)?
    };
    Ok(Json(PluginListaSvar {
        installerade,
        kan_hantera_i_webb: !demo && state.avslut.gar(),
        demo,
    }))
}

async fn granska_plugin_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<PluginRepoReq>,
) -> ApiResult<Json<plugin::installera::InstallationsForhandsvisning>> {
    let _ = krav_skrivbordsadmin(&state, &headers).await?;
    let kalla = plugin::installera::GitHubKalla::default();
    Ok(Json(plugin::installera::granska_release(&kalla, &req.repo).await?))
}

async fn installera_plugin_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<PluginRepoReq>,
) -> ApiResult<Json<plugin::manifest::InstalleratPlugin>> {
    let data_dir = krav_skrivbordsadmin(&state, &headers).await?;
    let kalla = plugin::installera::GitHubKalla::default();
    Ok(Json(
        plugin::installera::installera(&data_dir, &kalla, &req.repo, req.bekrafta_tredjepart).await?,
    ))
}

async fn uppdatera_plugin_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(namn): Path<String>,
) -> ApiResult<Json<plugin::manifest::InstalleratPlugin>> {
    let data_dir = krav_skrivbordsadmin(&state, &headers).await?;
    let kalla = plugin::installera::GitHubKalla::default();
    let uppdaterat = plugin::installera::uppdatera(&data_dir, &kalla, &namn).await?;
    let aktiva = grundbok_core::modul::aktiva_pluginnamn(&state.db).await?;
    if aktiva.iter().any(|n| n == &namn) {
        // Startar om nya versionen; återgår automatiskt till den gamla med kopierad data om starten misslyckas.
        let _ = state.plugins.starta(&data_dir, &namn).await;
    }
    let aktuellt = plugin::installera::hamta_installerat(&data_dir, &namn).unwrap_or(uppdaterat);
    Ok(Json(aktuellt))
}

async fn ta_bort_plugin_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(namn): Path<String>,
    Query(q): Query<PluginTaBortQuery>,
) -> ApiResult<StatusCode> {
    let data_dir = krav_skrivbordsadmin(&state, &headers).await?;
    state.plugins.stoppa(&namn);
    plugin::installera::ta_bort(&data_dir, &namn, q.ta_bort_data)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
struct ForetagPluginPost {
    installerat: plugin::manifest::InstalleratPlugin,
    aktiv: bool,
    godkanda_ratter: Vec<String>,
    kraver_nytt_godkannande: bool,
    nya_ratter: Vec<String>,
    process: Option<plugin::korning::PluginTillstand>,
}

#[derive(Serialize)]
struct PluginSessionSvar {
    biljett: String,
    plugin: String,
    foretag_id: i64,
}

async fn lista_foretag_plugins_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<Vec<ForetagPluginPost>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let data_dir = plugin_data_dir(&state);
    if grundbok_core::demo::ar_demokatalog(&data_dir) {
        return Ok(Json(Vec::new()));
    }
    let installerade = plugin::installera::lista(&data_dir)?;
    let mut ut = Vec::with_capacity(installerade.len());
    for inst in installerade {
        let aktivt = grundbok_core::modul::hamta_aktivt_plugin(&state.db, ctx.id(), &inst.namn).await?;
        let (aktiv, godkanda_ratter, kraver_nytt, nya_ratter) = match aktivt {
            Some(m) => {
                let godk = m.godkanda_ratter();
                let nya: Vec<String> = inst
                    .ratter
                    .iter()
                    .filter(|r| !godk.iter().any(|g| g == *r))
                    .cloned()
                    .collect();
                let kraver = !nya.is_empty();
                (true, godk, kraver, nya)
            }
            None => (false, Vec::new(), false, Vec::new()),
        };
        let process = state.plugins.tillstand(&inst.namn);
        ut.push(ForetagPluginPost {
            installerat: inst,
            aktiv,
            godkanda_ratter,
            kraver_nytt_godkannande: kraver_nytt,
            nya_ratter,
            process,
        });
    }
    Ok(Json(ut))
}

async fn aktivera_plugin_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, namn)): Path<(i64, String)>,
) -> ApiResult<Json<serde_json::Value>> {
    let ctx = authenticate(&state, &headers, company_id, "admin").await?;
    let data_dir = plugin_data_dir(&state);
    if grundbok_core::demo::ar_demokatalog(&data_dir) {
        return Err(Fel::regel("Plugin är avstängda i demoläget").into());
    }
    let inst = plugin::installera::hamta_installerat(&data_dir, &namn)?;
    if !inst.former.is_empty() {
        let foretag = foretag::hamta_foretag(&state.db, ctx.id()).await?;
        if !inst.former.iter().any(|f| f == &foretag.form) {
            return Err(Fel::regel(format!(
                "Pluginet '{}' stöder inte bolagsformen '{}'",
                inst.titel, foretag.form
            ))
            .into());
        }
    }
    let cmd = Command::AktiveraPlugin {
        namn: inst.namn.clone(),
        version: inst.version.clone(),
        titel: inst.titel.clone(),
        ratter: inst.ratter.clone(),
    };
    let (_, resp) = dispatch_command(&state, &headers, company_id, cmd, false).await?;
    let process = match state.plugins.starta(&data_dir, &inst.namn).await {
        Ok(t) => Some(t),
        Err(_) => state.plugins.tillstand(&inst.namn),
    };
    Ok(Json(serde_json::json!({
        "modul": resp.result,
        "process": process,
    })))
}

async fn stang_av_plugin_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, namn)): Path<(i64, String)>,
) -> ApiResult<Json<serde_json::Value>> {
    let cmd = Command::StangAvPlugin { namn: namn.clone() };
    let (_, resp) = dispatch_command(&state, &headers, company_id, cmd, false).await?;
    let aktiva = grundbok_core::modul::aktiva_pluginnamn(&state.db).await?;
    if !aktiva.iter().any(|n| n == &namn) {
        state.plugins.stoppa(&namn);
    }
    Ok(Json(resp.result))
}

async fn skapa_plugin_session_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, namn)): Path<(i64, String)>,
) -> ApiResult<Json<PluginSessionSvar>> {
    let (user_id, kalla) = match inloggad(&state, &headers).await? {
        Inloggad::Session(actor) => {
            let ratter = webb::ratter(&state, company_id, actor.user_id)
                .await?
                .ok_or_else(|| Fel::obehorig("Du har inte tillgång till företaget"))?;
            krav_ratt(&ratter, "las")?;
            let sess_hash = webb::sessionsnyckel_hash(&headers)
                .ok_or_else(|| Fel::obehorig("Saknar giltig webbsession"))?;
            let (_, losen_hash) = state
                .sessioner
                .ar_giltig_hash(&sess_hash)
                .ok_or_else(|| Fel::obehorig("Sessionen har upphört"))?;
            (
                actor.user_id,
                plugin::korning::BiljettKalla::Session {
                    sessionsnyckel_hash: sess_hash,
                    losenord_hash: losen_hash,
                },
            )
        }
        Inloggad::Nyckel { foretag_id, actor, ratter } => {
            if foretag_id != company_id {
                return Err(Fel::obehorig("Nyckeln gäller inte för valt företag").into());
            }
            krav_ratt(&ratter, "las")?;
            let auth = headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.strip_prefix("Bearer "))
                .ok_or_else(|| Fel::obehorig("Saknar Bearer-token"))?;
            (
                actor.user_id,
                plugin::korning::BiljettKalla::Nyckel {
                    nyckel_hash: hash_token(auth),
                },
            )
        }
        Inloggad::Tjanst => {
            let actor = tjanst_actor(&state, &headers, true).await?;
            let ratter = webb::ratter(&state, company_id, actor.user_id)
                .await?
                .ok_or_else(|| Fel::obehorig("Användaren har inte tillgång till företaget"))?;
            krav_ratt(&ratter, "las")?;
            (
                actor.user_id,
                plugin::korning::BiljettKalla::Tjanst {
                    skapad: std::time::Instant::now(),
                },
            )
        }
        Inloggad::Plugin { .. } => {
            return Err(Fel::obehorig("Ett plugin kan inte skapa egna sessioner").into());
        }
    };

    let aktivt = grundbok_core::modul::hamta_aktivt_plugin(&state.db, company_id, &namn)
        .await?
        .ok_or_else(|| Fel::saknas(format!("Pluginet '{namn}' är inte aktiverat för företaget")))?;
    let data_dir = plugin_data_dir(&state);
    if let Ok(inst) = plugin::installera::hamta_installerat(&data_dir, &namn) {
        if grundbok_core::modul::kraver_nytt_godkannande(&aktivt.godkanda_ratter(), &inst.ratter) {
            return Err(Fel::obehorig(
                "Pluginet har uppdaterats och begär fler rättigheter som måste godkännas av en administratör",
            )
            .into());
        }
    }

    let biljett = state.plugins.skapa_biljett(&namn, company_id, user_id, kalla);
    Ok(Json(PluginSessionSvar {
        biljett,
        plugin: namn,
        foretag_id: company_id,
    }))
}

#[derive(Deserialize)]
struct KonteringsmallPreviewReq {
    #[serde(default)]
    mall_id: Option<i64>,
    #[serde(default)]
    fardig_kod: Option<String>,
    #[serde(default)]
    rader: Vec<grundbok_core::konteringsmall::MallRad>,
    #[serde(default)]
    total_ore: Option<i64>,
}

async fn lista_konteringsmallar_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<serde_json::Value>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let foretag = foretag::hamta_foretag(&state.db, ctx.id()).await?;
    let form = Bolagsform::parse(&foretag.form)?;
    let egna = grundbok_core::konteringsmall::lista(&state.db, ctx.id()).await?;
    let fardiga = grundbok_core::konteringsmall::fardiga_mallar(form, foretag.momsregistrerad);
    Ok(Json(serde_json::json!({ "egna": egna, "fardiga": fardiga })))
}

async fn forhandsvisa_konteringsmall_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Json(req): Json<KonteringsmallPreviewReq>,
) -> ApiResult<Json<grundbok_core::konteringsmall::MallForhandsvisning>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let (text, motpart, rader) = if let Some(id) = req.mall_id {
        let m = grundbok_core::konteringsmall::hamta(&state.db, ctx.id(), id).await?;
        (m.text, m.motpart, m.rader)
    } else if let Some(kod) = req.fardig_kod.as_deref() {
        let foretag = foretag::hamta_foretag(&state.db, ctx.id()).await?;
        let form = Bolagsform::parse(&foretag.form)?;
        let m = grundbok_core::konteringsmall::fardiga_mallar(form, foretag.momsregistrerad)
            .into_iter()
            .find(|f| f.kod == kod)
            .ok_or_else(|| Fel::saknas("Den färdiga konteringsmallen finns inte"))?;
        (m.text, m.motpart, m.rader)
    } else {
        (String::new(), String::new(), req.rader)
    };
    let beraknade = grundbok_core::konteringsmall::berakna_rader(&state.db, ctx.id(), &rader, req.total_ore).await?;
    Ok(Json(grundbok_core::konteringsmall::MallForhandsvisning {
        text,
        motpart,
        rader: beraknade,
    }))
}

#[derive(Deserialize)]
struct SieAvkodaReq {
    #[serde(default)]
    base64: String,
}

async fn granska_sie4_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Json(req): Json<SieAvkodaReq>,
) -> ApiResult<Json<serde_json::Value>> {
    let ctx = authenticate(&state, &headers, company_id, "skriv").await?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(req.base64.trim())
        .map_err(|_| Fel::regel("Ogiltig base64-kodad SIE-fil"))?;
    let innehall = grundbok_core::sie::avkoda_sie_bytes(&bytes);
    let granskning = grundbok_core::sie::granska_import(&state.db, &ctx, &innehall).await?;
    Ok(Json(serde_json::json!({
        "innehall": innehall,
        "granskning": granskning,
    })))
}

#[utoipa::path(post, path = "/api/v1/companies/{company_id}/webhooks", request_body = SkapaWebhookReq, responses((status = 201)))]
async fn skapa_webhook_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Json(req): Json<SkapaWebhookReq>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let cmd = Command::RegistreraWebhook {
        url: req.url,
        handelser: req.handelser,
        hemlighet: req.hemlighet,
    };
    let (status, resp) = dispatch_command(&state, &headers, company_id, cmd, false).await?;
    Ok((status, Json(resp.result)))
}

fn server_public_url(headers: &HeaderMap) -> String {
    if let Ok(url) = std::env::var("GRUNDBOK_PUBLIC_URL") {
        let trimmed = url.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| matches!(*s, "http" | "https"))
        .unwrap_or("http");
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(h) = host {
        format!("{proto}://{h}")
    } else {
        "http://127.0.0.1:8100".to_string()
    }
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/ai/discover", responses((status = 200)))]
async fn ai_discover_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<serde_json::Value>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let base_url = server_public_url(&headers);
    let ov = ai_providers::oversikt_for_foretag(&state.db, &base_url, ctx.id()).await?;
    Ok(Json(serde_json::to_value(ov).map_err(Fel::Json)?))
}

#[derive(Debug, Deserialize)]
struct AiProbeReq {
    #[serde(default)]
    leverantor: String,
    #[serde(default)]
    bas_url: Option<String>,
    #[serde(default)]
    api_nyckel: Option<String>,
}

async fn ai_probe_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Json(req): Json<AiProbeReq>,
) -> ApiResult<Json<ai_providers::ProbeSvar>> {
    let ctx = authenticate(&state, &headers, company_id, "admin").await?;
    let res = ai_providers::proba_leverantor(
        &state.db,
        ctx.id(),
        &req.leverantor,
        req.bas_url.as_deref(),
        req.api_nyckel.as_deref(),
    )
    .await?;
    Ok(Json(res))
}

async fn lista_bankregler_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<Vec<grundbok_core::bank::Regel>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    Ok(Json(grundbok_core::bank::lista_regler(&state.db, ctx.id()).await?))
}

async fn bank_forslag_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<Vec<grundbok_core::bankforslag::BankradForslag>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    Ok(Json(grundbok_core::bankforslag::foresla(&state.db, ctx.id()).await?))
}

async fn bankkop_utan_kvitto_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<Vec<grundbok_core::bankforslag::KopUtanKvitto>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    Ok(Json(grundbok_core::bankforslag::saknar_kvitto(&state.db, ctx.id()).await?))
}

async fn insattningar_utan_underlag_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<Vec<grundbok_core::bankforslag::KopUtanKvitto>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    Ok(Json(grundbok_core::bankforslag::insattningar_utan_underlag(&state.db, ctx.id()).await?))
}

async fn egna_uttag_utan_kop_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<Vec<grundbok_core::bankforslag::KopUtanKvitto>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    Ok(Json(grundbok_core::bankforslag::egna_uttag_utan_kop(&state.db, ctx.id()).await?))
}

async fn aterkommande_bankrader_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<Vec<grundbok_core::bankforslag::Aterkommande>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    Ok(Json(grundbok_core::bankforslag::aterkommande(&state.db, ctx.id()).await?))
}

async fn bankkop_for_kvitto_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, receipt_id)): Path<(i64, i64)>,
) -> ApiResult<Json<Vec<grundbok_core::bankforslag::KopUtanKvitto>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    Ok(Json(grundbok_core::bankforslag::kop_for_kvitto(&state.db, ctx.id(), receipt_id).await?))
}

async fn lista_momsperioder_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<Vec<grundbok_core::moms::Momsperiod>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    Ok(Json(grundbok_core::moms::lista(&state.db, ctx.id()).await?))
}

async fn momsperiod_eskd_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, period_id)): Path<(i64, i64)>,
) -> ApiResult<Response> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let period: grundbok_core::moms::Momsperiod = sqlx::query_as(
        "SELECT * FROM momsperiod WHERE id = ? AND foretag_id = ? AND aterkallad = 0",
    )
    .bind(period_id)
    .bind(ctx.id())
    .fetch_optional(state.db.pool())
    .await
    .map_err(Fel::Databas)?
    .ok_or_else(|| Fel::saknas("Redovisad momsperiod finns inte"))?;
    let foretag = foretag::hamta_foretag(&state.db, ctx.id()).await?;
    let xml = grundbok_core::moms::skapa_eskd_xml(&foretag.orgnr, &period)?;
    let filnamn = format!("momsdeklaration-{}-{}.xml", period.start, period.slut);
    Ok((
        [
            (header::CONTENT_TYPE, "application/xml; charset=ISO-8859-1".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{filnamn}\""),
            ),
        ],
        xml,
    )
        .into_response())
}

async fn giltiga_momsperioder_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Json<Vec<grundbok_core::moms::MomsperiodVal>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    Ok(Json(
        grundbok_core::moms::perioder_for_ar(&state.db, ctx.id(), &ar).await?,
    ))
}

#[derive(Debug, Deserialize)]
pub struct BankStatusQuery {
    pub status: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct BankImportReq {
    /// `"csv"` eller `"klistrad"` (standard `"klistrad"`).
    #[serde(default = "default_klistrad")]
    pub format: String,
    #[serde(default = "default_bank_filnamn")]
    pub filnamn: String,
    #[serde(default = "default_bankkonto")]
    pub konto: u16,
    pub innehall: String,
    #[serde(default = "default_semicolon")]
    pub delimiter: String,
    #[serde(default)]
    pub datum_col: usize,
    #[serde(default = "default_text_col")]
    pub text_col: usize,
    #[serde(default = "default_belopp_col")]
    pub belopp_col: usize,
    pub saldo_col: Option<usize>,
    #[serde(default)]
    pub referens_col: Option<usize>,
    /// Raden med rubrikerna i en CSV-fil. Rader till och med den hoppas över.
    #[serde(default = "default_rubrikrad")]
    pub rubrikrad: usize,
    /// Radnumren från förhandsgranskningen som ska importeras. Utan den importeras alla.
    pub valda: Option<Vec<usize>>,
    /// Kom ihåg kolumnerna till nästa fil med samma rubriker.
    #[serde(default)]
    pub spara_kolumner: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct BankGranskaReq {
    /// `"csv"` eller `"klistrad"` (standard `"klistrad"`).
    #[serde(default = "default_klistrad")]
    pub format: String,
    #[serde(default = "default_bankkonto")]
    pub konto: u16,
    pub innehall: String,
    /// Gissas om den utelämnas.
    pub delimiter: Option<String>,
    /// Gissas om den utelämnas. Noll om filen saknar rubriker.
    pub rubrikrad: Option<usize>,
    /// Numret på varje kolumn från noll. Utan dem används det sparade valet, annars gissas de.
    #[schema(value_type = Option<Object>)]
    pub kolumner: Option<Kolumner>,
}

fn avgransaren(s: &str) -> ApiResult<u8> {
    match s.as_bytes() {
        [b @ (b';' | b',' | b'\t' | b'|')] => Ok(*b),
        _ => Err(Fel::regel("Avgränsaren ska vara semikolon, komma, tabb eller |").into()),
    }
}

fn default_rubrikrad() -> usize {
    1
}
fn default_klistrad() -> String {
    "klistrad".to_string()
}
fn default_bank_filnamn() -> String {
    "bankimport.txt".to_string()
}
fn default_bankkonto() -> u16 {
    1930
}
fn default_semicolon() -> String {
    ";".to_string()
}
fn default_text_col() -> usize {
    1
}
fn default_belopp_col() -> usize {
    2
}

async fn importera_bank_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<DryRunQuery>,
    Json(req): Json<BankImportReq>,
) -> ApiResult<Json<serde_json::Value>> {
    let min_ratt = if q.dry_run { "las" } else { "skriv" };
    let ctx = authenticate(&state, &headers, company_id, min_ratt).await?;

    let kolumner = Kolumner {
        datum: req.datum_col,
        text: req.text_col,
        belopp: req.belopp_col,
        saldo: req.saldo_col,
        referens: req.referens_col,
    };
    let valda = req.valda.as_deref();
    let mut avgransare = b';';
    let mut raw_xlsx: Option<Vec<u8>> = None;
    let (markerade, inklistrad) = match req.format.as_str() {
        "csv" => {
            bankfil::kontrollera_textinnehall(&req.innehall)?;
            avgransare = avgransaren(&req.delimiter)?;
            (bankfil::las_csv(&req.innehall, avgransare, kolumner, req.rubrikrad).valj(valda)?, false)
        }
        "xlsx" => {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(req.innehall.trim())
                .map_err(|_| Fel::regel("Ogiltig base64-data för Excel-fil"))?;
            let val = bankfil::las_xlsx(&bytes, kolumner, req.rubrikrad)?.valj(valda)?;
            raw_xlsx = Some(bytes);
            (val, false)
        }
        "klistrad" if valda.is_some() => {
            bankfil::kontrollera_textinnehall(&req.innehall)?;
            (bankfil::las_klistrad(&req.innehall).valj(valda)?, true)
        }
        "klistrad" => {
            bankfil::kontrollera_textinnehall(&req.innehall)?;
            let rader = grundbok_core::bank::tolka_klistrad(&req.innehall)?;
            (rader.into_iter().map(|r| (r, true)).collect(), true)
        }
        other => {
            return Err(ApiError(Fel::regel(format!(
                "Okänt bankformat '{other}'. Använd 'csv', 'xlsx' eller 'klistrad'."
            ))));
        }
    };
    let rader: Vec<_> = markerade.iter().filter(|(_, vald)| *vald).map(|(r, _)| r).collect();

    if q.dry_run {
        return Ok(Json(serde_json::json!({
            "dry_run": true,
            "antal": rader.len(),
            "rader": rader,
        })));
    }

    let utan_kommando = ctx.clone();
    let ctx = ctx.for_kommando("importera_bank");
    let raw_bytes: &[u8] = raw_xlsx.as_deref().unwrap_or(req.innehall.as_bytes());
    let svar = grundbok_core::bank::spara_valda_bankrader(
        &state.db,
        &state.store,
        &ctx,
        &req.filnamn,
        req.konto,
        raw_bytes,
        &markerade,
        inklistrad,
    )
    .await;
    let (imp_id, nya, dubbletter) = med_logg(&state, Some(ctx.id()), &ctx.actor, "importera_bank", svar).await?;
    if req.spara_kolumner && !inklistrad {
        // Raderna är redan sparade, så importen ska inte se ut att ha misslyckats
        let spara_res = if let Some(bytes) = raw_xlsx.as_deref() {
            bankfil::spara_kolumnval_xlsx(&state.db, &utan_kommando, bytes, Some(req.rubrikrad), kolumner).await
        } else {
            let fil = Granskning {
                innehall: &req.innehall,
                konto: req.konto,
                avgransare: Some(avgransare),
                rubrikrad: Some(req.rubrikrad),
                kolumner: None,
            };
            bankfil::spara_kolumnval(&state.db, &utan_kommando, &fil, kolumner).await
        };
        if let Err(e) = spara_res {
            tracing::warn!("Kolumnvalet kunde inte sparas: {e}");
        }
    }

    let val = serde_json::json!({
        "dry_run": false,
        "import_id": imp_id,
        "nya": nya,
        "dubbletter": dubbletter,
        "rader": rader,
    });
    let data = serde_json::json!({
        "import_id": imp_id,
        "konto": req.konto,
        "nya": nya,
        "dubbletter": dubbletter,
    });
    sand_handelse(&state, &ctx, ctx.handelse_id(), data).await;

    Ok(Json(val))
}

/// Visar hur en bankfil eller inklistrad text skulle importeras. Sparar inget.
#[utoipa::path(post, path = "/api/v1/companies/{company_id}/bank/import/preview", request_body = BankGranskaReq, responses((status = 200)))]
async fn granska_bankimport_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Json(req): Json<BankGranskaReq>,
) -> ApiResult<Json<bankfil::Forhandsgranskning>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let svar = match req.format.as_str() {
        "csv" => {
            let avgransare = req.delimiter.as_deref().map(avgransaren).transpose()?;
            let fil = Granskning {
                innehall: &req.innehall,
                konto: req.konto,
                avgransare,
                rubrikrad: req.rubrikrad,
                kolumner: req.kolumner,
            };
            bankfil::granska_csv(&state.db, &ctx, &fil).await?
        }
        "xlsx" => {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(req.innehall.trim())
                .map_err(|_| Fel::regel("Ogiltig base64-data för Excel-fil"))?;
            bankfil::granska_xlsx(&state.db, &ctx, req.konto, &bytes, req.rubrikrad, req.kolumner).await?
        }
        "klistrad" => bankfil::granska_klistrad(&state.db, &ctx, req.konto, &req.innehall).await?,
        annat => return Err(Fel::regel(format!("Okänt bankformat '{annat}'. Använd 'csv', 'xlsx' eller 'klistrad'.")).into()),
    };
    Ok(Json(svar))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/bank/imports", responses((status = 200)))]
async fn lista_bankimporter_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<Vec<grundbok_core::bank::Bankimport>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    Ok(Json(grundbok_core::bank::lista_importer(&state.db, ctx.id()).await?))
}

async fn lista_bankrader_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<BankStatusQuery>,
) -> ApiResult<Json<Vec<grundbok_core::bank::Banktransaktion>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    Ok(Json(
        grundbok_core::bank::lista_bankrader(&state.db, ctx.id(), q.status.as_deref()).await?,
    ))
}

async fn arsavslut_hinder_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let hinder = grundbok_core::bokslut::arsavslut_hinder(&state.db, ctx.id(), ar.id).await?;
    let varningar = grundbok_core::bokslut::arsavslut_varningar(&state.db, ctx.id(), ar.id).await?;
    Ok(Json(serde_json::json!({
        "ar_id": ar.id,
        "kan_stangas": hinder.is_empty(),
        "hinder": hinder,
        "varningar": varningar,
    })))
}

/// Realtidsström (Server-Sent Events) för ett företag.
/// När APP1 bokför en verifikation eller kör ett kommando får APP2 händelsen direkt här.
/// Stöder `Last-Event-ID` för återupptagning och skickar en `resync`-händelse om klienten hamnat efter.
async fn events_sse_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Sse<impl tokio_stream::Stream<Item = std::result::Result<Event, Infallible>>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let fid = ctx.id();
    // Prenumerera först så att inga händelser tappas mellan replay och live-ström.
    let rx = state.events.subscribe();

    let mut initial: Vec<std::result::Result<Event, Infallible>> = Vec::new();
    let mut skickade: HashSet<i64> = HashSet::new();

    if let Some(last_id) =
        headers.get("last-event-id").and_then(|v| v.to_str().ok()).and_then(|s| s.trim().parse::<i64>().ok())
    {
        match handelselogg::efter(&state.db, fid, last_id, events::MAX_MISSADE).await? {
            Some(missade) => {
                for h in missade {
                    skickade.insert(h.id);
                    initial.push(Ok(sse_handelse(&LiveEvent::ur_loggen(fid, h))));
                }
            }
            None => {
                let data = serde_json::json!({
                    "reason": "history_truncated",
                    "message": "Last-Event-ID är okänt eller för gammalt; läs om aktuell status."
                });
                initial.push(Ok(Event::default().event("resync").data(data.to_string())));
            }
        }
    }

    let live = BroadcastStream::new(rx).filter_map(move |msg| match msg {
        Ok(ev) if ev.foretag_id == fid && !skickade.contains(&ev.seq) => Some(Ok(sse_handelse(&ev))),
        Err(tokio_stream::wrappers::errors::BroadcastStreamRecvError::Lagged(skipped)) => {
            let data = serde_json::json!({
                "reason": "lagged",
                "skipped": skipped,
                "message": "Klienten hamnade efter i händelseströmmen och bör läsa om aktuell status."
            });
            Some(Ok(Event::default().event("resync").data(data.to_string())))
        }
        _ => None,
    });

    let stream = tokio_stream::iter(initial).chain(live);
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)).text("ping")))
}

fn sse_handelse(ev: &LiveEvent) -> Event {
    let json = serde_json::to_string(ev).unwrap_or_default();
    Event::default().id(ev.seq.to_string()).event(&ev.event).data(json)
}

/// Bygger hela Axum-routern med säkerhetsmiddleware och storleksgränser.
pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(webb::startsida))
        .route("/webb/{fil}", get(webb::webbfil))
        .route("/health", get(health))
        .route("/openapi.json", get(openapi_json))
        .route("/docs", get(docs_html))
        .route("/api/v1/commands", get(lista_kommandon_ep))
        .route("/api/v1/companies/{company_id}/commands", post(kor_kommando_ep))
        .route("/api/v1/companies/{company_id}/events", get(events_sse_ep))
        .route("/api/v1/auth/users", post(skapa_anvandare_ep))
        .route(
            "/api/v1/auth/session",
            get(webb::hamta_session_ep).post(webb::logga_in_ep).delete(webb::logga_ut_ep),
        )
        .route("/api/v1/auth/setup", post(webb::forsta_start_ep))
        .route("/api/v1/auth/upgrade-notice/dismiss", post(webb::kvittera_uppgradering_ep))
        .route("/api/v1/auth/password", post(losenord::byt_losenord_ep))
        .route("/api/v1/auth/recovery", post(losenord::begar_kod_ep))
        .route("/api/v1/auth/recovery/password", post(losenord::aterstall_losenord_ep))
        .route("/api/v1/app/quit", post(webb::avsluta_ep))
        .route("/api/v1/companies", post(skapa_foretag_ep))
        .route("/api/v1/companies/{company_id}", get(hamta_foretag_ep))
        .route("/api/v1/companies/{company_id}/accounts", get(lista_konton_ep))
        .route("/api/v1/companies/{company_id}/bank/accounts", get(lista_bankkonton_ep))
        .route("/api/v1/companies/{company_id}/template", get(hamta_mall_ep))
        .route("/api/v1/companies/{company_id}/template/images", post(ladda_upp_mallbild_ep))
        .route("/api/v1/companies/{company_id}/template/preview/pdf", post(forhandsvisa_mall_ep))
        .route("/api/v1/companies/{company_id}/fiscal-years", get(lista_ar_ep))
        .route(
            "/api/v1/companies/{company_id}/vouchers",
            get(lista_verifikationer_ep).post(bokfor_ep),
        )
        .route("/api/v1/companies/{company_id}/voucher-templates", get(lista_konteringsmallar_ep))
        .route("/api/v1/companies/{company_id}/voucher-templates/preview", post(forhandsvisa_konteringsmall_ep))
        .route(
            "/api/v1/companies/{company_id}/vouchers/{voucher_id}",
            get(hamta_verifikation_ep),
        )
        .route(
            "/api/v1/companies/{company_id}/vouchers/{voucher_id}/correct",
            post(ratta_ep),
        )
        .route(
            "/api/v1/companies/{company_id}/vouchers/{voucher_id}/attachments",
            get(verifikation_bilagor_ep),
        )
        .route(
            "/api/v1/companies/{company_id}/receipts",
            get(lista_underlag_ep).post(upload_receipt_ep),
        )
        .route(
            "/api/v1/companies/{company_id}/receipts/{receipt_id}/download",
            get(ladda_ner_underlag_ep),
        )
        .route("/api/v1/companies/{company_id}/reports/income-statement", get(resultat_ep))
        .route("/api/v1/companies/{company_id}/reports/income-statement/pdf", get(resultat_pdf_ep))
        .route("/api/v1/companies/{company_id}/reports/balance-sheet", get(balans_ep))
        .route("/api/v1/companies/{company_id}/reports/balance-sheet/pdf", get(balans_pdf_ep))
        .route("/api/v1/companies/{company_id}/reports/general-ledger", get(huvudbok_ep))
        .route("/api/v1/companies/{company_id}/reports/general-ledger/pdf", get(huvudbok_pdf_ep))
        .route("/api/v1/companies/{company_id}/reports/journal", get(grundbok_ep))
        .route("/api/v1/companies/{company_id}/reports/journal/pdf", get(grundbok_pdf_ep))
        .route("/api/v1/companies/{company_id}/reports/vat", get(moms_ep))
        .route("/api/v1/companies/{company_id}/vat-periods", get(lista_momsperioder_ep))
        .route("/api/v1/companies/{company_id}/vat-periods/{period_id}/eskd", get(momsperiod_eskd_ep))
        .route("/api/v1/companies/{company_id}/vat-periods/available", get(giltiga_momsperioder_ep))
        .route("/api/v1/companies/{company_id}/reports/sie4", get(sie4_ep))
        .route("/api/v1/companies/{company_id}/reports/sie4/preview", post(granska_sie4_ep))
        .route("/api/v1/companies/{company_id}/bank/rules", get(lista_bankregler_ep))
        .route("/api/v1/companies/{company_id}/bank/suggestions", get(bank_forslag_ep))
        .route("/api/v1/companies/{company_id}/bank/missing-receipts", get(bankkop_utan_kvitto_ep))
        .route("/api/v1/companies/{company_id}/bank/missing-deposit-docs", get(insattningar_utan_underlag_ep))
        .route("/api/v1/companies/{company_id}/bank/unmatched-withdrawals", get(egna_uttag_utan_kop_ep))
        .route("/api/v1/companies/{company_id}/bank/recurring", get(aterkommande_bankrader_ep))
        .route("/api/v1/companies/{company_id}/receipts/{receipt_id}/bank-matches", get(bankkop_for_kvitto_ep))
        .route("/api/v1/companies/{company_id}/bank/import", post(importera_bank_ep))
        .route("/api/v1/companies/{company_id}/bank/import/preview", post(granska_bankimport_ep))
        .route("/api/v1/companies/{company_id}/bank/imports", get(lista_bankimporter_ep))
        .route("/api/v1/companies/{company_id}/bank/transactions", get(lista_bankrader_ep))
        .route(
            "/api/v1/companies/{company_id}/bank/reconciliations",
            get(lista_avstamningar_ep),
        )
        .route(
            "/api/v1/companies/{company_id}/bank/reconciliations/{reconciliation_id}",
            get(hamta_avstamning_ep),
        )
        .route(
            "/api/v1/companies/{company_id}/proposals",
            get(lista_forslag_ep).post(skapa_forslag_ep),
        )
        .route(
            "/api/v1/companies/{company_id}/proposals/{proposal_id}",
            get(hamta_forslag_ep),
        )
        .route(
            "/api/v1/companies/{company_id}/proposals/{proposal_id}/approve",
            post(godkann_forslag_ep),
        )
        .route("/api/v1/companies/{company_id}/api-keys", get(nycklar::lista_ep).post(nycklar::skapa_ep))
        .route("/api/v1/companies/{company_id}/api-keys/{key_id}", delete(nycklar::aterkalla_ep))
        .route("/api/v1/companies/{company_id}/members", get(medlemmar::lista_ep).post(medlemmar::lagg_till_ep))
        .route("/api/v1/companies/{company_id}/members/{user_id}", put(medlemmar::andra_ep).delete(medlemmar::ta_bort_ep))
        .route("/api/v1/companies/{company_id}/customers", get(lista_kunder_ep))
        .route("/api/v1/companies/{company_id}/customers/export", get(exportera_kunder_ep))
        .route("/api/v1/companies/{company_id}/customers/import/preview", post(granska_kundimport_ep))
        .route("/api/v1/companies/{company_id}/customers/{customer_id}", get(hamta_kund_ep))
        .route("/api/v1/companies/{company_id}/invoices", get(lista_fakturor_ep))
        .route("/api/v1/companies/{company_id}/invoices/{invoice_id}", get(hamta_faktura_ep))
        .route("/api/v1/companies/{company_id}/documents", get(lista_dokument_ep))
        .route("/api/v1/companies/{company_id}/documents/{document_id}", get(hamta_dokument_ep))
        .route("/api/v1/companies/{company_id}/documents/{document_id}/pdf", get(dokument_pdf_ep))
        .route("/api/v1/companies/{company_id}/assets", get(lista_inventarier_ep))
        .route("/api/v1/companies/{company_id}/assets/{asset_id}", get(hamta_inventarie_ep))
        .route("/api/v1/companies/{company_id}/partners", get(lista_delagare_ep))
        .route("/api/v1/companies/{company_id}/partners/capital", get(delagarkapital_ep))
        .route("/api/v1/companies/{company_id}/partners/{partner_id}", get(hamta_delagare_ep))
        .route("/api/v1/event-log", get(lista_handelser_utan_foretag_ep))
        .route("/api/v1/companies/{company_id}/event-log", get(lista_handelser_ep))
        .route("/api/v1/companies/{company_id}/event-log/{event_id}", get(hamta_handelse_ep))
        .route("/api/v1/companies/{company_id}/audit-log", get(lista_andringar_ep))
        .route("/api/v1/companies/{company_id}/audit-log/{entry_id}", get(hamta_andring_ep))
        .route("/api/v1/companies/{company_id}/system-docs", get(lista_dokumentation_ep))
        .route("/api/v1/companies/{company_id}/system-docs/{doc_id}", get(hamta_dokumentation_ep))
        .route("/api/v1/companies/{company_id}/package", get(export_package_ep))
        .route("/api/v1/companies/{company_id}/files/check", get(kontrollera_filer_ep))
        .route("/api/v1/companies/{company_id}/checks", get(kontroll_ep))
        .route("/api/v1/companies/{company_id}/overview", get(oversikt_ep))
        .route("/api/v1/companies/{company_id}/closing/k1", get(k1_ep))
        .route("/api/v1/companies/{company_id}/closing/k1/pdf", get(k1_pdf_ep))
        .route("/api/v1/companies/{company_id}/closing/hb-arsbokslut/pdf", get(hb_arsbokslut_pdf_ep))
        .route("/api/v1/companies/{company_id}/closing/checks", get(arsavslut_hinder_ep))
        .route("/api/v1/companies/{company_id}/closing/k2", get(k2_ep))
        .route("/api/v1/companies/{company_id}/closing/k2/pdf", get(k2_pdf_ep))
        .route("/api/v1/companies/{company_id}/closing/k2/ixbrl", post(k2_ixbrl_ep))
        .route("/api/v1/companies/{company_id}/closing/accruals", get(periodisering_ep))
        .route("/api/v1/companies/{company_id}/closing/allocation-funds", get(periodiseringsfonder_ep))
        .route("/api/v1/companies/{company_id}/closing/review", get(genomgang_ep))
        .route("/api/v1/companies/{company_id}/closing/meeting-minutes/pdf", get(stammoprotokoll_pdf_ep))
        .route("/api/v1/companies/{company_id}/closing/statements", get(lista_arsbokslut_ep))
        .route(
            "/api/v1/companies/{company_id}/closing/statements/{statement_id}",
            get(hamta_arsbokslut_ep),
        )
        .route(
            "/api/v1/companies/{company_id}/closing/statements/{statement_id}/pdf",
            get(sparat_arsbokslut_pdf_ep),
        )
        .route("/api/v1/companies/{company_id}/closing/ink2", get(ink2_ep))
        .route("/api/v1/companies/{company_id}/closing/ink2/form", get(ink2_blankett_ep))
        .route("/api/v1/companies/{company_id}/closing/ink4", get(ink4_ep))
        .route("/api/v1/companies/{company_id}/closing/sru", get(sru_ep))
        .route("/api/v1/companies/{company_id}/closing/sru/{file}", get(sru_fil_ep))
        .route("/api/v1/companies/{company_id}/ab/owner-debt", get(ab_agarskuld_ep))
        .route("/api/v1/companies/{company_id}/depreciation", get(avskrivning_ep))
        .route("/api/v1/companies/{company_id}/ledger/reconcile", get(reskontra_avstamning_ep))
        .route("/api/v1/companies/{company_id}/ledger/{kind}", get(reskontra_ep))
        .route("/api/v1/companies/{company_id}/payroll", get(egen_lon_oversikt_ep))
        .route("/api/v1/companies/{company_id}/payroll/{payout_id}/pdf", get(egen_lon_pdf_ep))
        .route("/api/v1/companies/{company_id}/invoices/{invoice_id}/pdf", get(faktura_pdf_ep))
        .route("/api/v1/plugins", get(lista_plugins_ep))
        .route("/api/v1/plugins/preview", post(granska_plugin_ep))
        .route("/api/v1/plugins/install", post(installera_plugin_ep))
        .route("/api/v1/plugins/{namn}/update", post(uppdatera_plugin_ep))
        .route("/api/v1/plugins/{namn}", delete(ta_bort_plugin_ep))
        .route("/api/v1/companies/{company_id}/plugins", get(lista_foretag_plugins_ep))
        .route("/api/v1/companies/{company_id}/plugins/{namn}/activate", post(aktivera_plugin_ep))
        .route("/api/v1/companies/{company_id}/plugins/{namn}/deactivate", post(stang_av_plugin_ep))
        .route("/api/v1/companies/{company_id}/plugins/{namn}/session", post(skapa_plugin_session_ep))
        .route("/plugin/{namn}/{biljett}", axum::routing::any(plugin::proxy::proxy_rot_ep))
        .route("/plugin/{namn}/{biljett}/{*rest}", axum::routing::any(plugin::proxy::proxy_sokvag_ep))
        .route("/api/v1/companies/{company_id}/webhooks", post(skapa_webhook_ep))
        .route(
            "/api/v1/companies/{company_id}/modules",
            get(lista_moduler_ep).post(registrera_modul_ep),
        )
        .route("/api/v1/companies/{company_id}/ai/discover", get(ai_discover_ep))
        .route("/api/v1/companies/{company_id}/ai/probe", post(ai_probe_ep))
        .layer(DefaultBodyLimit::max(26 * 1024 * 1024))
        .layer(middleware::from_fn(webb::sessionsskydd))
        .layer(middleware::from_fn_with_state(state.clone(), local_origin_guard))
        .layer(middleware::from_fn_with_state(state.clone(), logga_nekade))
        .layer(middleware::from_fn(logg::logga_anrop))
        .with_state(state)
}
