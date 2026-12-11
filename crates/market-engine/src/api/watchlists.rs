// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! `/v1/watchlists`: the Python service's watchlist routes
//! (`api/routers/watchlists.py`) with its bodies, status codes and
//! messages. Every route requires a bearer token; lists belong to the
//! token's tenant and user.

use super::{V1, auth::Authenticated, error::Params, error::V1Error};
use crate::{
    scripts::models::parse_body,
    watchlists::{ItemInput, WatchlistInput, Watchlists},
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

/// Returns the watchlist routes for a router whose state yields the v1
/// services.
pub fn routes<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Arc<V1>: FromRef<S>,
{
    Router::new()
        .route("/v1/watchlists", get(list).post(create))
        .route(
            "/v1/watchlists/{watchlist_id}",
            get(read).put(replace).delete(delete),
        )
        .route(
            "/v1/watchlists/{watchlist_id}/items",
            post(add_item).delete(remove_item),
        )
}

/// Returns the watchlist application, or 422 `UNSUPPORTED` without a
/// database.
fn host(v1: &V1) -> Result<&Arc<Watchlists>, V1Error> {
    v1.watchlists.as_ref().ok_or_else(|| {
        V1Error::unsupported("watchlists need a database; set JOSEPH_RUST_DATABASE_URL")
    })
}

/// `GET /v1/watchlists` (`WatchlistList`).
pub async fn list(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
) -> Result<Json<Value>, V1Error> {
    Ok(Json(host(&v1)?.list(&principal).await?))
}

/// `POST /v1/watchlists`: 201 with the new `Watchlist`.
pub async fn create(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    body: Bytes,
) -> Result<Response, V1Error> {
    let request: WatchlistInput = parse_body(&body)?;
    let created = host(&v1)?.create(&principal, &request).await?;
    Ok((StatusCode::CREATED, Json(json!(created))).into_response())
}

/// `GET /v1/watchlists/{watchlist_id}` (`Watchlist`).
pub async fn read(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(watchlist_id): Path<String>,
) -> Result<Json<Value>, V1Error> {
    Ok(Json(json!(
        host(&v1)?.get(&principal, &watchlist_id).await?
    )))
}

/// `PUT /v1/watchlists/{watchlist_id}`: renames a list or replaces its
/// sections (`Watchlist`).
pub async fn replace(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(watchlist_id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, V1Error> {
    let request: WatchlistInput = parse_body(&body)?;
    Ok(Json(json!(
        host(&v1)?
            .replace(&principal, &watchlist_id, &request)
            .await?
    )))
}

/// `DELETE /v1/watchlists/{watchlist_id}`: 204.
pub async fn delete(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(watchlist_id): Path<String>,
) -> Result<StatusCode, V1Error> {
    host(&v1)?.delete(&principal, &watchlist_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /v1/watchlists/{watchlist_id}/items`: appends an instrument
/// (`Watchlist`).
pub async fn add_item(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(watchlist_id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, V1Error> {
    let request: ItemInput = parse_body(&body)?;
    Ok(Json(json!(
        host(&v1)?
            .add_item(&principal, &watchlist_id, &request)
            .await?
    )))
}

/// `DELETE /v1/watchlists/{watchlist_id}/items?instrument_id=...`: removes
/// an instrument (`Watchlist`).
pub async fn remove_item(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(watchlist_id): Path<String>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<Value>, V1Error> {
    let mut params = Params::new(pairs);
    let instrument_id = params.required("instrument_id");
    params.finish()?;
    Ok(Json(json!(
        host(&v1)?
            .remove_item(
                &principal,
                &watchlist_id,
                &instrument_id.unwrap_or_default()
            )
            .await?
    )))
}
