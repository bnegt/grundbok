//! API-nycklar för andra program. Allt kräver `admin`.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use grundbok_core::foretag::{self, ApiNyckel};
use grundbok_core::Fel;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::medlemmar::rollen;
use crate::{authenticate, ApiResult, AppState};

#[derive(Deserialize, ToSchema)]
pub struct NyNyckelReq {
    /// Vad nyckeln ska användas till.
    pub namn: String,
    /// `las`, `forslag`, `skriv` eller `admin`.
    pub roll: String,
}

#[derive(Serialize)]
pub struct NyNyckelSvar {
    pub id: i64,
    /// Visas bara här.
    pub nyckel: String,
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/api-keys", responses((status = 200)))]
pub(crate) async fn lista_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<Vec<ApiNyckel>>> {
    let ctx = authenticate(&state, &headers, company_id, "admin").await?;
    Ok(Json(foretag::lista_api_nycklar(&state.db, ctx.id()).await?))
}

/// Skapar en nyckel som handlar som den som gör anropet.
#[utoipa::path(post, path = "/api/v1/companies/{company_id}/api-keys", request_body = NyNyckelReq, responses((status = 201)))]
pub(crate) async fn skapa_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Json(req): Json<NyNyckelReq>,
) -> ApiResult<(StatusCode, Json<NyNyckelSvar>)> {
    let ctx = authenticate(&state, &headers, company_id, "admin").await?;
    if req.namn.trim().is_empty() {
        return Err(Fel::regel("Ange vad nyckeln ska användas till").into());
    }
    let ratter: Vec<String> = rollen(req.roll)?.ratter().into_iter().map(String::from).collect();
    let (id, nyckel) = foretag::skapa_api_nyckel(&state.db, &ctx, &req.namn, &ratter).await?;
    Ok((StatusCode::CREATED, Json(NyNyckelSvar { id, nyckel })))
}

#[utoipa::path(delete, path = "/api/v1/companies/{company_id}/api-keys/{key_id}", responses((status = 204), (status = 404)))]
pub(crate) async fn aterkalla_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, key_id)): Path<(i64, i64)>,
) -> ApiResult<StatusCode> {
    let ctx = authenticate(&state, &headers, company_id, "admin").await?;
    foretag::aterkalla_api_nyckel(&state.db, &ctx, key_id).await?;
    Ok(StatusCode::NO_CONTENT)
}
