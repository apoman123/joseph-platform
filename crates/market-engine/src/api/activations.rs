// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! `/v1/strategy-activations` and `/v1/signals`: the Python service's
//! routes (`api/routers/strategy_activations.py`, `api/routers/signals.py`)
//! with its models, status codes and messages. Every route requires a
//! bearer token, checked before the body is read.

use super::{
    V1,
    auth::Authenticated,
    error::{Params, V1Error},
    scripts::host,
};
use crate::scripts::activations::{self, internal, store};
use axum::{
    Json,
    body::Bytes,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use joseph_market_store::{SignalFilter, SignalStore};
use serde_json::{Value, json};
use std::sync::Arc;

/// `GET /v1/strategy-activations`: the caller's activations, newest first
/// (`StrategyActivationList`).
pub async fn list(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
) -> Result<Json<Value>, V1Error> {
    let host = host(&v1)?;
    let found = activations::list(host, &principal).await?;
    Ok(Json(json!({
        "activations": found,
        "runtime_enabled": host.docker.enabled(),
        "forwarding_enabled": activations::forwarding(host),
    })))
}

/// `POST /v1/strategy-activations`: activates a strategy (201
/// `StrategyActivation`); AUTO_LIVE is refused with 409
/// `TRADE_MODE_DISABLED`.
pub async fn create(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    body: Bytes,
) -> Result<Response, V1Error> {
    let host = host(&v1)?;
    let activation = activations::create(&v1, host, &principal, &body).await?;
    Ok((StatusCode::CREATED, Json(json!(activation))).into_response())
}

/// `GET /v1/strategy-activations/{activation_id}`.
pub async fn get(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(id): Path<String>,
) -> Result<Json<Value>, V1Error> {
    let activation = activations::get(host(&v1)?, &principal, &id).await?;
    Ok(Json(json!(activation)))
}

/// `POST /v1/strategy-activations/{activation_id}/pause`.
pub async fn pause(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(id): Path<String>,
) -> Result<Json<Value>, V1Error> {
    let activation = activations::set_state(&v1, host(&v1)?, &principal, &id, "PAUSED").await?;
    Ok(Json(json!(activation)))
}

/// `POST /v1/strategy-activations/{activation_id}/resume`: bars closed while
/// paused never signal.
pub async fn resume(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(id): Path<String>,
) -> Result<Json<Value>, V1Error> {
    let activation = activations::set_state(&v1, host(&v1)?, &principal, &id, "ACTIVE").await?;
    Ok(Json(json!(activation)))
}

/// `DELETE /v1/strategy-activations/{activation_id}`: 204; signals stay.
pub async fn delete(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(id): Path<String>,
) -> Result<StatusCode, V1Error> {
    activations::delete(host(&v1)?, &principal, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /v1/signals`: the caller's signals, newest bar close first
/// (`SignalList`; `next_cursor` is always null).
pub async fn signals(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<Value>, V1Error> {
    let mut params = Params::new(pairs);
    let from_ms = params.integer("from_ms", Some(0), None);
    let to_ms = params.integer("to_ms", Some(0), None);
    let limit = params.integer("limit", Some(1), Some(500)).unwrap_or(100);
    let strategy_id = params.text("strategy_id");
    let instrument_id = params.text("instrument_id");
    let kinds = params
        .text("kind")
        .unwrap_or_default()
        .split(',')
        .filter(|kind| !kind.is_empty())
        .map(str::to_owned)
        .collect();
    params.finish()?;
    if let (Some(from), Some(to)) = (from_ms, to_ms)
        && from >= to
    {
        return Err(V1Error::validation("from_ms must be < to_ms"));
    }
    let host = host(&v1)?;
    let filter = SignalFilter {
        strategy_id,
        kinds,
        instrument_id,
        from_ms: from_ms.map(|value| value as u64),
        to_ms: to_ms.map(|value| value as u64),
        limit: limit as u64,
    };
    let rows = store(host)?
        .query(&principal.tenant_id, &filter)
        .await
        .map_err(internal)?;
    let found: Vec<Value> = rows.into_iter().map(|row| row.body).collect();
    Ok(Json(json!({"signals": found, "next_cursor": null})))
}
