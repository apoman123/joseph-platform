// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The screener routes: the Python service's `api/routers/screening.py`
//! with its bodies, status codes and messages. Every route requires a
//! bearer token: screens (`/v1/screens`), preset lists and column sources
//! (`/v1/screener/...`) and saved setups (`/v1/screener-setups`).

use super::{V1, auth::Authenticated, error::Params, error::V1Error};
use crate::{
    screening::{
        jobs::{self, screener},
        models::ScreenerSetupInput,
    },
    scripts::models::parse_body,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{FromRef, Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::sync::Arc;

/// Returns the screener routes for a router whose state yields the v1
/// services.
pub fn routes<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Arc<V1>: FromRef<S>,
{
    Router::new()
        .route("/v1/screens", post(run_screen))
        .route("/v1/screens/{job_id}", get(read_screen))
        .route("/v1/screens/{job_id}/cancel", post(cancel_screen))
        .route("/v1/screens/{job_id}/retry", post(retry_screen))
        .route("/v1/screener/presets", get(presets))
        .route("/v1/screener/outputs", get(outputs))
        .route("/v1/screener-setups", get(list_setups).post(create_setup))
        .route(
            "/v1/screener-setups/{setup_id}",
            get(read_setup).put(replace_setup).delete(delete_setup),
        )
}

/// `POST /v1/screens`: starts a screen (202 `ScreenJob`, pending).
pub async fn run_screen(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    body: Bytes,
) -> Result<Response, V1Error> {
    let job = jobs::submit(&v1, &principal, &body).await?;
    Ok((StatusCode::ACCEPTED, Json(json!(job))).into_response())
}

/// `GET /v1/screens/{job_id}` (`ScreenJob`).
pub async fn read_screen(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(job_id): Path<String>,
) -> Result<Json<Value>, V1Error> {
    Ok(Json(json!(
        jobs::get(screener(&v1)?, &principal, &job_id).await?
    )))
}

/// `POST /v1/screens/{job_id}/cancel` (`ScreenJob`).
pub async fn cancel_screen(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(job_id): Path<String>,
) -> Result<Json<Value>, V1Error> {
    Ok(Json(json!(
        jobs::cancel(screener(&v1)?, &principal, &job_id).await?
    )))
}

/// `POST /v1/screens/{job_id}/retry`: 202 with the running job, or the
/// job unchanged when nothing failed.
pub async fn retry_screen(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(job_id): Path<String>,
) -> Result<Response, V1Error> {
    let job = jobs::retry(&v1, &principal, &job_id).await?;
    Ok((StatusCode::ACCEPTED, Json(json!(job))).into_response())
}

/// `GET /v1/screener/presets` (`ScreenPresetList`).
pub async fn presets(State(v1): State<Arc<V1>>, Authenticated(_): Authenticated) -> Json<Value> {
    Json(json!({"presets": jobs::enabled_presets(&v1)}))
}

/// `GET /v1/screener/outputs?script_id=...&version=...`
/// (`ScreenSourceOutputs`).
pub async fn outputs(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<Value>, V1Error> {
    let mut params = Params::new(pairs);
    let script_id = params.required("script_id");
    let version = params.integer("version", Some(1), None);
    params.finish()?;
    let host = crate::api::scripts::host(&v1)?;
    Ok(Json(
        jobs::outputs(host, &principal, &script_id.unwrap_or_default(), version).await?,
    ))
}

/// `GET /v1/screener-setups` (`ScreenerSetupList`).
pub async fn list_setups(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
) -> Result<Json<Value>, V1Error> {
    Ok(Json(screener(&v1)?.list_setups(&principal).await?))
}

/// `POST /v1/screener-setups`: 201 with the new `ScreenerSetup`.
pub async fn create_setup(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    body: Bytes,
) -> Result<Response, V1Error> {
    let request: ScreenerSetupInput = parse_body(&body)?;
    let created = screener(&v1)?.create_setup(&principal, &request).await?;
    Ok((StatusCode::CREATED, Json(json!(created))).into_response())
}

/// `GET /v1/screener-setups/{setup_id}` (`ScreenerSetup`).
pub async fn read_setup(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(setup_id): Path<String>,
) -> Result<Json<Value>, V1Error> {
    Ok(Json(json!(
        screener(&v1)?.setup(&principal, &setup_id).await?
    )))
}

/// `PUT /v1/screener-setups/{setup_id}` (`ScreenerSetup`).
pub async fn replace_setup(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(setup_id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, V1Error> {
    let request: ScreenerSetupInput = parse_body(&body)?;
    Ok(Json(json!(
        screener(&v1)?
            .replace_setup(&principal, &setup_id, &request)
            .await?
    )))
}

/// `DELETE /v1/screener-setups/{setup_id}`: 204.
pub async fn delete_setup(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(setup_id): Path<String>,
) -> Result<StatusCode, V1Error> {
    screener(&v1)?.delete_setup(&principal, &setup_id).await?;
    Ok(StatusCode::NO_CONTENT)
}
