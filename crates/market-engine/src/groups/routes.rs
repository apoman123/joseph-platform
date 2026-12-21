// SPDX-License-Identifier: MIT
//! `/v1/instrument-groups`: the Python service's instrument-group routes
//! (`api/routers/instrument_groups.py`) with their bodies, status codes
//! and messages. Every route requires a bearer token; user groups belong
//! to the token's tenant and user.

use crate::{
    api::{
        V1,
        auth::Authenticated,
        error::{Params, V1Error},
    },
    groups::{
        models::{MAX_INSTRUMENTS, UserGroupInput},
        service::Groups,
    },
    scripts::models::parse_body,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{FromRef, Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::{Value, json};
use std::sync::Arc;

/// Returns the instrument-group routes for a router whose state yields
/// the v1 services.
pub fn routes<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Arc<V1>: FromRef<S>,
{
    Router::new()
        .route("/v1/instrument-groups", get(list).post(create))
        .route(
            "/v1/instrument-groups/{group_id}",
            get(read).put(replace).delete(delete),
        )
        .route("/v1/instrument-groups/{group_id}/instruments", get(resolve))
}

/// Returns the groups application, or 422 `UNSUPPORTED` without a
/// database.
fn host(v1: &V1) -> Result<&Arc<Groups>, V1Error> {
    v1.groups.as_ref().ok_or_else(|| {
        V1Error::unsupported("instrument groups need a database; set JOSEPH_RUST_DATABASE_URL")
    })
}

/// `GET /v1/instrument-groups` (`InstrumentGroupList`).
pub async fn list(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
) -> Result<Json<Value>, V1Error> {
    Ok(Json(host(&v1)?.catalogue(&principal).await?))
}

/// `POST /v1/instrument-groups`: 201 with the new `UserGroup`.
pub async fn create(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    body: Bytes,
) -> Result<Response, V1Error> {
    let request: UserGroupInput = parse_body(&body)?;
    let created = host(&v1)?.create(&principal, &request).await?;
    Ok((StatusCode::CREATED, Json(json!(created))).into_response())
}

/// `GET /v1/instrument-groups/{group_id}` (`UserGroup`).
pub async fn read(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(group_id): Path<String>,
) -> Result<Json<Value>, V1Error> {
    Ok(Json(json!(host(&v1)?.get(&principal, &group_id).await?)))
}

/// `PUT /v1/instrument-groups/{group_id}`: renames a group or replaces
/// its membership source (`UserGroup`).
pub async fn replace(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(group_id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, V1Error> {
    let request: UserGroupInput = parse_body(&body)?;
    Ok(Json(json!(
        host(&v1)?.replace(&principal, &group_id, &request).await?
    )))
}

/// `DELETE /v1/instrument-groups/{group_id}`: 204.
pub async fn delete(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(group_id): Path<String>,
) -> Result<StatusCode, V1Error> {
    host(&v1)?.delete(&principal, &group_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /v1/instrument-groups/{group_id}/instruments`: resolves one
/// preset or user group, optionally overriding a top-N preset's default
/// N with the bounded `top_n` query parameter (`ResolvedGroup`).
pub async fn resolve(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(group_id): Path<String>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<Value>, V1Error> {
    let mut params = Params::new(pairs);
    let top_n = params.integer("top_n", Some(1), Some(MAX_INSTRUMENTS as i64));
    params.finish()?;
    Ok(Json(json!(
        host(&v1)?
            .resolve(&group_id, top_n, Some(&principal))
            .await?
    )))
}
