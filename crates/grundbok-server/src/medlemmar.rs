//! Vilka användare som har tillgång till ett företag. Allt kräver `admin`.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use grundbok_core::medlemmar::{self, Medlem, NyMedlem, Roll};
use grundbok_core::Fel;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{authenticate, ApiResult, AppState};

#[derive(Serialize)]
pub struct MedlemSvar {
    #[serde(flatten)]
    medlem: Medlem,
    /// Den som gör anropet.
    du: bool,
    /// Bara för en ny användare, och bara i det här svaret.
    #[serde(skip_serializing_if = "Option::is_none")]
    losenord: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct NyMedlemReq {
    pub anvandarnamn: String,
    /// `las`, `forslag`, `skriv` eller `admin`.
    pub roll: String,
    /// Skapa användaren. Annars måste den redan finnas.
    #[serde(default)]
    pub ny: bool,
    #[serde(default)]
    pub namn: String,
}

#[derive(Deserialize, ToSchema)]
pub struct RollReq {
    /// `las`, `forslag`, `skriv` eller `admin`.
    pub roll: String,
}

pub(crate) fn rollen(s: String) -> Result<Roll, Fel> {
    serde_json::from_value(s.into()).map_err(|_| Fel::regel("roll ska vara las, forslag, skriv eller admin"))
}

#[utoipa::path(get, path = "/api/v1/companies/{company_id}/members", responses((status = 200)))]
pub(crate) async fn lista_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
) -> ApiResult<Json<Vec<MedlemSvar>>> {
    let ctx = authenticate(&state, &headers, company_id, "admin").await?;
    let alla = medlemmar::lista(&state.db, ctx.id()).await?;
    Ok(Json(
        alla.into_iter()
            .map(|medlem| MedlemSvar { du: medlem.anvandare_id == ctx.actor.user_id, medlem, losenord: None })
            .collect(),
    ))
}

/// Ger en användare tillgång till företaget, och skapar den om `ny` är satt.
#[utoipa::path(post, path = "/api/v1/companies/{company_id}/members", request_body = NyMedlemReq, responses((status = 201), (status = 409)))]
pub(crate) async fn lagg_till_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(company_id): Path<i64>,
    Json(req): Json<NyMedlemReq>,
) -> ApiResult<(StatusCode, Json<MedlemSvar>)> {
    let ctx = authenticate(&state, &headers, company_id, "admin").await?;
    let ny = NyMedlem { anvandarnamn: req.anvandarnamn, roll: rollen(req.roll)?, ny: req.ny, namn: req.namn };
    let (medlem, losenord) = medlemmar::lagg_till(&state.db, &ctx, &ny).await?;
    Ok((StatusCode::CREATED, Json(MedlemSvar { medlem, du: false, losenord })))
}

#[utoipa::path(put, path = "/api/v1/companies/{company_id}/members/{user_id}", request_body = RollReq, responses((status = 200), (status = 404)))]
pub(crate) async fn andra_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, user_id)): Path<(i64, i64)>,
    Json(req): Json<RollReq>,
) -> ApiResult<Json<MedlemSvar>> {
    let ctx = authenticate(&state, &headers, company_id, "admin").await?;
    let medlem = medlemmar::andra(&state.db, &ctx, user_id, rollen(req.roll)?).await?;
    Ok(Json(MedlemSvar { du: user_id == ctx.actor.user_id, medlem, losenord: None }))
}

/// Tar bort användarens tillgång till företaget. Användaren finns kvar.
#[utoipa::path(delete, path = "/api/v1/companies/{company_id}/members/{user_id}", responses((status = 204), (status = 404)))]
pub(crate) async fn ta_bort_ep(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((company_id, user_id)): Path<(i64, i64)>,
) -> ApiResult<StatusCode> {
    let ctx = authenticate(&state, &headers, company_id, "admin").await?;
    medlemmar::ta_bort(&state.db, &ctx, user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}
