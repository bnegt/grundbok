//! Grundbok HTTP-API-tjänst (Axum + OpenAPI 3.1 + säkerhetshärdning).

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Multipart, Path, Query, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::NaiveDate;
use grundbok_core::ab;
use grundbok_core::arsbokslut;
use grundbok_core::auth::hash_token;
use grundbok_core::faktura::{Faktura, FakturaRad, Kund};
use grundbok_core::foretag::{self, Foretag, Konto, NyttForetag, Rakenskapsar};
use grundbok_core::forslag::{self, Forslag};
use grundbok_core::ink2;
use grundbok_core::ink4;
use grundbok_core::inventarier;
use grundbok_core::modul::{self, ModulRegistry};
use grundbok_core::oversikt;
use grundbok_core::paket;
use grundbok_core::pdf;
use grundbok_core::planenlig;
use grundbok_core::rapporter::{self, BalansRapport, ResultatRapport};
use grundbok_core::reskontra;
use grundbok_core::sie;
use grundbok_core::tjanst::{self, NyRad, NyVerifikation, Verifikation};
use grundbok_core::underlag;
use grundbok_core::webhooks;
use grundbok_core::{Actor, Bolagsform, Db, Fel, FileStore, ForetagCtx, Metod, Ore};
use serde::{Deserialize, Serialize};
use utoipa::{OpenApi, ToSchema};

/// Delat serverläge.
#[derive(Clone)]
pub struct AppState {
    pub db: Db,
    pub store: FileStore,
    pub moduler: ModulRegistry,
    /// Lokal start-token (används i `--local` eller som tjänstetoken för betrodda klienter).
    pub service_token_hash: String,
    pub local_mode: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FelSvar {
    pub fel: String,
}

pub struct ApiError(pub Fel);

impl From<Fel> for ApiError {
    fn from(f: Fel) -> Self {
        Self(f)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match &self.0 {
            Fel::Regel(_) => StatusCode::BAD_REQUEST,
            Fel::Obehorig(_) => StatusCode::UNAUTHORIZED,
            Fel::Saknas(_) => StatusCode::NOT_FOUND,
            Fel::Konflikt(_) => StatusCode::CONFLICT,
            Fel::Databas(_) | Fel::Io(_) | Fel::Json(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (status, Json(FelSvar { fel: self.0.to_string() })).into_response()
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
}

fn default_kalla() -> String {
    "manuell".to_string()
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
        skapa_anvandare_ep,
        skapa_foretag_ep,
        hamta_foretag_ep,
        lista_konton_ep,
        lista_ar_ep,
        lista_verifikationer_ep,
        bokfor_ep,
        ratta_ep,
        resultat_ep,
        balans_ep,
        moms_ep,
        sie4_ep,
        skapa_forslag_ep,
        godkann_forslag_ep,
        oversikt_ep,
        k1_ep,
        ink2_ep,
        ink4_ep,
        ab_agarskuld_ep,
        avskrivning_ep,
        reskontra_ep,
        reskontra_avstamning_ep,
        faktura_pdf_ep,
        skapa_webhook_ep,
        lista_moduler_ep,
        registrera_modul_ep,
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
    ))
)]
pub struct ApiDoc;

/// Middleware: Skyddar lokal tjänst (`127.0.0.1`) mot cross-origin / DNS-rebinding från webbläsare.
async fn local_origin_guard(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    if state.local_mode {
        if let Some(origin) = req.headers().get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
            let ok = origin.starts_with("http://127.0.0.1")
                || origin.starts_with("http://localhost")
                || origin.starts_with("tauri://")
                || origin == "null";
            if !ok {
                return (
                    StatusCode::FORBIDDEN,
                    Json(FelSvar {
                        fel: "Otillåten Origin mot lokal Grundbok-tjänst".to_string(),
                    }),
                )
                    .into_response();
            }
        }
    }
    next.run(req).await
}

/// Kontrollerar Bearer-token (tjänstetoken eller API-nyckel i databasen) och bygger `ForetagCtx`.
async fn authenticate(
    state: &AppState,
    headers: &HeaderMap,
    company_id: i64,
    kravd_ratt: &str,
) -> ApiResult<ForetagCtx> {
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .ok_or_else(|| Fel::obehorig("Saknar Authorization: Bearer-token"))?;
    let token_hash = hash_token(auth);

    // 1. Tjänstetoken / lokal start-token
    if token_hash == state.service_token_hash {
        let actor_id: i64 = headers
            .get("x-actor-id")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse().ok())
            .unwrap_or(1);
        let actor_name = headers
            .get("x-actor-name")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("system")
            .to_string();
        return Ok(ForetagCtx::new(
            company_id,
            Actor::new(actor_id, actor_name, "service"),
        ));
    }

    // 2. API-nyckel i databasen
    let row: Option<(i64, i64, String, String)> = sqlx::query_as(
        "SELECT k.foretag_id, k.anvandare_id, u.anvandarnamn, k.ratter \
         FROM api_nyckel k JOIN anvandare u ON u.id = k.anvandare_id \
         WHERE k.nyckel_hash = ? AND k.aktiv = 1",
    )
    .bind(&token_hash)
    .fetch_optional(state.db.pool())
    .await
    .map_err(Fel::Databas)?;

    let Some((fid, uid, uname, ratter_json)) = row else {
        return Err(Fel::obehorig("Ogiltig API-nyckel eller token").into());
    };
    if fid != company_id {
        return Err(Fel::obehorig("Nyckeln gäller inte för valt företag").into());
    }
    let ratter: Vec<String> = serde_json::from_str(&ratter_json).unwrap_or_default();
    if !ratter.iter().any(|r| r == kravd_ratt || r == "admin") {
        return Err(Fel::obehorig(format!("Saknar behörighet: {kravd_ratt}")).into());
    }
    Ok(ForetagCtx::new(company_id, Actor::new(uid, uname, "api")))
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
    Json(req): Json<SkapaAnvandareReq>,
) -> ApiResult<(StatusCode, Json<IdSvar>)> {
    let id = foretag::skapa_anvandare(&state.db, &req.anvandarnamn, &req.namn, &req.epost, &req.losenord).await?;
    Ok((StatusCode::CREATED, Json(IdSvar { id })))
}

#[utoipa::path(post, path = "/api/v1/companies", request_body = SkapaForetagReq, responses((status = 201)))]
async fn skapa_foretag_ep(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SkapaForetagReq>,
) -> ApiResult<(StatusCode, Json<Foretag>)> {
    let f = foretag::skapa_foretag(
        &state.db,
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
    .await?;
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

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/vouchers", responses((status = 200)))]
async fn lista_verifikationer_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Json<Vec<Verifikation>>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let vers: Vec<Verifikation> = sqlx::query_as(
        "SELECT * FROM verifikation WHERE ar_id = ? ORDER BY serie, nummer DESC",
    )
    .bind(ar.id)
    .fetch_all(state.db.pool())
    .await
    .map_err(Fel::Databas)?;
    Ok(Json(vers))
}

#[utoipa::path(post, path = "/api/v1/companies/{company_id}/vouchers", request_body = BokforReq, responses((status = 201), (status = 200)))]
async fn bokfor_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<DryRunQuery>,
    Json(req): Json<BokforReq>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let krav = if q.dry_run { "las" } else { "skriv" };
    let ctx = authenticate(&state, &headers, company_id, krav).await?;

    // Idempotency-Key (Princip #4): om nyckeln redan använts returneras det tidigare svaret
    let idem_key = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    if !q.dry_run {
        if let Some(ref key) = idem_key {
            let existing: Option<(i64, String)> = sqlx::query_as(
                "SELECT statuskod, svar_json FROM idempotency_post WHERE foretag_id = ? AND nyckel = ?",
            )
            .bind(ctx.id())
            .bind(key)
            .fetch_optional(state.db.pool())
            .await
            .map_err(Fel::Databas)?;
            if let Some((code, body)) = existing {
                let status = StatusCode::from_u16(code as u16).unwrap_or(StatusCode::OK);
                let val: serde_json::Value = serde_json::from_str(&body).map_err(Fel::Json)?;
                return Ok((status, Json(val)));
            }
        }
    }

    let datum = NaiveDate::parse_from_str(&req.datum, "%Y-%m-%d")
        .map_err(|_| Fel::regel("Ogiltigt datum (ange ÅÅÅÅ-MM-DD)"))?;
    let indata = NyVerifikation {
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
        rattar_id: None,
        i_last_period: false,
    };

    if q.dry_run {
        let prov = tjanst::provkor(&state.db, &ctx, &indata).await?;
        return Ok((StatusCode::OK, Json(serde_json::to_value(prov).map_err(Fel::Json)?)));
    }

    let ver = tjanst::bokfor(&state.db, &ctx, &indata).await?;
    let val = serde_json::to_value(&ver).map_err(Fel::Json)?;

    if let Some(ref key) = idem_key {
        sqlx::query(
            "INSERT OR IGNORE INTO idempotency_post (foretag_id, nyckel, metod, sokvag, request_hash, statuskod, svar_json) \
             VALUES (?, ?, 'POST', '/vouchers', '', 201, ?)",
        )
        .bind(ctx.id())
        .bind(key)
        .bind(val.to_string())
        .execute(state.db.pool())
        .await
        .map_err(Fel::Databas)?;
    }

    Ok((StatusCode::CREATED, Json(val)))
}

#[utoipa::path(post, path = "/api/v1/companies/{company_id}/vouchers/{voucher_id}/correct", request_body = RattaReq, responses((status = 201)))]
async fn ratta_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, voucher_id)): Path<(i64, i64)>,
    Json(req): Json<RattaReq>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let ctx = authenticate(&state, &headers, company_id, "skriv").await?;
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
    let (vandning, ny) = tjanst::ratta(&state.db, &ctx, voucher_id, datum, nya_rader, req.text).await?;
    Ok((
        StatusCode::CREATED,
        Json(serde_json::json!({ "vandning": vandning, "ny": ny })),
    ))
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
        let u = underlag::spara(&state.db, &state.store, &ctx, &filnamn, &mime, &bytes).await?;
        return Ok((
            StatusCode::CREATED,
            Json(serde_json::to_value(u).map_err(Fel::Json)?),
        ));
    }
    Err(Fel::regel("Ingen fil skickades med").into())
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/reports/income-statement", responses((status = 200)))]
async fn resultat_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Json<ResultatRapport>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    Ok(Json(rapporter::resultatrapport(&state.db, &ar).await?))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/reports/balance-sheet", responses((status = 200)))]
async fn balans_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Json<BalansRapport>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    Ok(Json(rapporter::balansrapport(&state.db, &ar).await?))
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
    Query(q): Query<ArQuery>,
) -> ApiResult<Response> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let text = sie::exportera(&state.db, &ctx, &ar).await?;
    Ok(([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], text).into_response())
}

#[utoipa::path(post, path = "/api/v1/companies/{company_id}/proposals", request_body = ForslagReq, responses((status = 201)))]
async fn skapa_forslag_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Json(req): Json<ForslagReq>,
) -> ApiResult<(StatusCode, Json<Forslag>)> {
    let ctx = authenticate(&state, &headers, company_id, "forslag").await?;
    let datum = NaiveDate::parse_from_str(&req.verifikation.datum, "%Y-%m-%d")
        .map_err(|_| Fel::regel("Ogiltigt datum"))?;
    let indata = NyVerifikation {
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
        rattar_id: None,
        i_last_period: false,
    };
    let f = forslag::foresla_ny_verifikation(&state.db, &ctx, &indata, &req.motivering).await?;
    Ok((StatusCode::CREATED, Json(f)))
}

#[utoipa::path(post, path = "/api/v1/companies/{company_id}/proposals/{proposal_id}/approve", request_body = GodkannReq, responses((status = 200)))]
async fn godkann_forslag_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, proposal_id)): Path<(i64, i64)>,
    Json(req): Json<GodkannReq>,
) -> ApiResult<Json<serde_json::Value>> {
    let ctx = authenticate(&state, &headers, company_id, "skriv").await?;
    let ver = forslag::godkann(&state.db, &ctx, proposal_id, &req.svar).await?;
    Ok(Json(serde_json::to_value(ver).map_err(Fel::Json)?))
}

async fn export_package_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Response> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let zip = paket::exportera_paket(&state.db, &state.store, &ctx).await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/zip"),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"grundbok-paket.zip\""),
        ],
        zip,
    )
        .into_response())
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
    let ctx = authenticate(&state, &headers, company_id, "admin").await?;
    let m = modul::registrera_extern(&state.db, &ctx, &req.namn, &req.version, &req.beskrivning, &req.bas_url).await?;
    Ok((StatusCode::CREATED, Json(serde_json::to_value(m).map_err(Fel::Json)?)))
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

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/depreciation", responses((status = 200)))]
async fn avskrivning_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Query(q): Query<ArQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let ctx = authenticate(&state, &headers, company_id, "las").await?;
    let ar = resolve_ar(&state.db, ctx.id(), q.ar_id).await?;
    let f = foretag::hamta_foretag(&state.db, ctx.id()).await?;
    if f.bolagsform().juridisk() {
        let p = planenlig::berakna(&state.db, &ar).await?;
        Ok(Json(serde_json::to_value(p).map_err(Fel::Json)?))
    } else {
        let ef = inventarier::berakna(&state.db, &ar, 12).await?;
        Ok(Json(serde_json::to_value(ef).map_err(Fel::Json)?))
    }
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
        None => chrono::Utc::now().date_naive(),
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
        None => chrono::Utc::now().date_naive(),
    };
    let a = reskontra::avstamning(&state.db, ctx.id(), dag).await?;
    Ok(Json(serde_json::to_value(a).map_err(Fel::Json)?))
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
    let bytes = pdf::faktura_pdf(&foretag, &kund, &f, &rader)?;
    Ok(([(header::CONTENT_TYPE, "application/pdf")], bytes).into_response())
}

#[utoipa::path(post, path = "/api/v1/companies/{company_id}/webhooks", request_body = SkapaWebhookReq, responses((status = 201)))]
async fn skapa_webhook_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Json(req): Json<SkapaWebhookReq>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let ctx = authenticate(&state, &headers, company_id, "admin").await?;
    let wh = webhooks::skapa(&state.db, &ctx, &req.url, &req.handelser, &req.hemlighet).await?;
    Ok((StatusCode::CREATED, Json(serde_json::to_value(wh).map_err(Fel::Json)?)))
}

/// Bygger hela Axum-routern med säkerhetsmiddleware och storleksgränser.
pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/openapi.json", get(openapi_json))
        .route("/docs", get(docs_html))
        .route("/api/v1/auth/users", post(skapa_anvandare_ep))
        .route("/api/v1/companies", post(skapa_foretag_ep))
        .route("/api/v1/companies/{company_id}", get(hamta_foretag_ep))
        .route("/api/v1/companies/{company_id}/accounts", get(lista_konton_ep))
        .route("/api/v1/companies/{company_id}/fiscal-years", get(lista_ar_ep))
        .route(
            "/api/v1/companies/{company_id}/vouchers",
            get(lista_verifikationer_ep).post(bokfor_ep),
        )
        .route(
            "/api/v1/companies/{company_id}/vouchers/{voucher_id}/correct",
            post(ratta_ep),
        )
        .route("/api/v1/companies/{company_id}/receipts", post(upload_receipt_ep))
        .route("/api/v1/companies/{company_id}/reports/income-statement", get(resultat_ep))
        .route("/api/v1/companies/{company_id}/reports/balance-sheet", get(balans_ep))
        .route("/api/v1/companies/{company_id}/reports/vat", get(moms_ep))
        .route("/api/v1/companies/{company_id}/reports/sie4", get(sie4_ep))
        .route("/api/v1/companies/{company_id}/proposals", post(skapa_forslag_ep))
        .route(
            "/api/v1/companies/{company_id}/proposals/{proposal_id}/approve",
            post(godkann_forslag_ep),
        )
        .route("/api/v1/companies/{company_id}/package", get(export_package_ep))
        .route("/api/v1/companies/{company_id}/overview", get(oversikt_ep))
        .route("/api/v1/companies/{company_id}/closing/k1", get(k1_ep))
        .route("/api/v1/companies/{company_id}/closing/ink2", get(ink2_ep))
        .route("/api/v1/companies/{company_id}/closing/ink4", get(ink4_ep))
        .route("/api/v1/companies/{company_id}/ab/owner-debt", get(ab_agarskuld_ep))
        .route("/api/v1/companies/{company_id}/depreciation", get(avskrivning_ep))
        .route("/api/v1/companies/{company_id}/ledger/reconcile", get(reskontra_avstamning_ep))
        .route("/api/v1/companies/{company_id}/ledger/{kind}", get(reskontra_ep))
        .route("/api/v1/companies/{company_id}/invoices/{invoice_id}/pdf", get(faktura_pdf_ep))
        .route("/api/v1/companies/{company_id}/webhooks", post(skapa_webhook_ep))
        .route(
            "/api/v1/companies/{company_id}/modules",
            get(lista_moduler_ep).post(registrera_modul_ep),
        )
        .layer(DefaultBodyLimit::max(26 * 1024 * 1024))
        .layer(middleware::from_fn_with_state(state.clone(), local_origin_guard))
        .with_state(state)
}
