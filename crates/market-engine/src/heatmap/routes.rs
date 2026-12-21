// SPDX-License-Identifier: MIT
//! `/v1/heatmap`: the Python service's authenticated stock, ETF and crypto
//! heatmap routes (`api/routers/heatmap.py`) with their status codes,
//! messages and query validation. Every route requires a bearer token;
//! entitlement-protected boards belong to the token's tenant.

use super::{
    catalog::MAX_LIMIT,
    models::{HeatmapType, snapshot_json},
    service::{HeatmapService, ServiceError},
};
use crate::api::{V1, auth::Authenticated, error::V1Error};
use axum::{
    Json, Router,
    extract::{FromRef, Query, State},
    routing::get,
};
use serde_json::Value;
use std::sync::Arc;

/// FastAPI's message of a `type` outside the family enum.
const TYPE_ERROR: &str = "Input should be 'stocks', 'etfs' or 'crypto'";
/// FastAPI's message of an over-long `dataset`.
const DATASET_LENGTH_ERROR: &str = "String should have at most 40 characters";
/// FastAPI's message of a `dataset` outside the id pattern.
const DATASET_PATTERN_ERROR: &str = "String should match pattern '^[a-z0-9_]+$'";

/// Returns the heatmap routes for a router whose state yields the v1
/// services.
pub fn routes<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Arc<V1>: FromRef<S>,
{
    Router::new()
        .route("/v1/heatmap", get(snapshot))
        .route("/v1/heatmap/catalog", get(catalog))
}

/// Returns the heatmap service, or a 422 `UNSUPPORTED` when none is
/// configured.
fn host(v1: &V1) -> Result<&Arc<HeatmapService>, V1Error> {
    v1.heatmap
        .as_ref()
        .ok_or_else(|| V1Error::unsupported("the heatmap service is not configured"))
}

/// Returns the last raw value of query parameter `name`.
fn text(pairs: &[(String, String)], name: &str) -> Option<String> {
    pairs
        .iter()
        .rev()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.clone())
}

/// `GET /v1/heatmap` (`HeatmapSnapshot`): loads one data set within a
/// short time budget. Slow sources keep loading in the background; the
/// response then carries the cached or partial data with `pending` set.
pub async fn snapshot(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<Value>, V1Error> {
    let service = host(&v1)?;
    let mut field_errors: Vec<(String, String)> = Vec::new();
    let kind = match text(&pairs, "type").as_deref() {
        None => HeatmapType::Stocks,
        Some("stocks") => HeatmapType::Stocks,
        Some("etfs") => HeatmapType::Etfs,
        Some("crypto") => HeatmapType::Crypto,
        Some(_) => {
            field_errors.push(("query.type".to_owned(), TYPE_ERROR.to_owned()));
            HeatmapType::Stocks
        }
    };
    let dataset = text(&pairs, "dataset");
    if let Some(value) = &dataset {
        if value.chars().count() > 40 {
            field_errors.push(("query.dataset".to_owned(), DATASET_LENGTH_ERROR.to_owned()));
        } else if value.is_empty()
            || !value
                .chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
        {
            field_errors.push(("query.dataset".to_owned(), DATASET_PATTERN_ERROR.to_owned()));
        }
    }
    let limit = match text(&pairs, "limit") {
        None => None,
        Some(raw) => match raw.trim().parse::<i64>() {
            Err(_) => {
                field_errors.push((
                    "query.limit".to_owned(),
                    "Input should be a valid integer, unable to parse string as an integer"
                        .to_owned(),
                ));
                None
            }
            Ok(value) if value < 1 => {
                field_errors.push((
                    "query.limit".to_owned(),
                    "Input should be greater than or equal to 1".to_owned(),
                ));
                None
            }
            Ok(value) if value > MAX_LIMIT => {
                field_errors.push((
                    "query.limit".to_owned(),
                    format!("Input should be less than or equal to {MAX_LIMIT}"),
                ));
                None
            }
            Ok(value) => Some(value),
        },
    };
    if !field_errors.is_empty() {
        let mut error = V1Error::validation("The request is invalid.");
        for (field, message) in field_errors {
            error = error.with_field(field, message);
        }
        return Err(error);
    }
    match service
        .snapshot(
            kind,
            dataset.as_deref(),
            limit,
            Some(principal.tenant_id.as_str()),
        )
        .await
    {
        Ok(snapshot) => Ok(Json(snapshot_json(&snapshot))),
        Err(ServiceError::Validation(message)) => Err(V1Error::validation(message)),
        Err(ServiceError::Forbidden(message)) => Err(V1Error::forbidden(message)),
    }
}

/// `GET /v1/heatmap/catalog` (`HeatmapCatalog`): lists every data set with
/// its availability.
pub async fn catalog(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
) -> Result<Json<Value>, V1Error> {
    let catalog = host(&v1)?.catalog(Some(principal.tenant_id.as_str()));
    Ok(Json(serde_json::to_value(&catalog).unwrap_or(Value::Null)))
}
