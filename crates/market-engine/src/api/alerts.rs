// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! `/v1/alerts/*` and `/v1/script-alerts`: the Python service's alert
//! routes (`api/routers/alerts.py` and the alert half of
//! `api/routers/script_jobs.py`) with its models, status codes and
//! messages. Every route requires a bearer token.

use super::{V1, auth::Authenticated, error::V1Error, scripts::host as scripts_host};
use crate::{
    alerts::{self, host, jobs},
    scripts::models::parse_body,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{FromRef, Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use serde_json::{Map, Value, json};
use std::sync::Arc;

/// Returns the alert routes for a router whose state yields the v1 services.
pub fn routes<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Arc<V1>: FromRef<S>,
{
    Router::new()
        .route("/v1/alerts/subscriptions", get(list_subscriptions))
        .route(
            "/v1/alerts/subscriptions/{subscription_id}",
            put(put_subscription).delete(delete_subscription),
        )
        .route(
            "/v1/alerts/subscriptions/{subscription_id}/test",
            post(test_subscription),
        )
        .route("/v1/alerts/deliveries/{delivery_id}", get(get_delivery))
        .route("/v1/script-alerts", get(list_jobs).post(create_job))
        .route(
            "/v1/script-alerts/{job_id}",
            put(update_job).delete(delete_job),
        )
}

/// `GET /v1/alerts/subscriptions` (`AlertSubscriptionList`).
pub async fn list_subscriptions(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
) -> Result<Json<Value>, V1Error> {
    Ok(Json(alerts::list(host(&v1)?, &principal).await?))
}

/// `PUT /v1/alerts/subscriptions/{subscription_id}`: creates or replaces a
/// subscription (`AlertSubscription`).
pub async fn put_subscription(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(subscription_id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, V1Error> {
    let body: Map<String, Value> = parse_body(&body)?;
    let host = host(&v1)?;
    Ok(Json(
        alerts::upsert(host, &principal, &subscription_id, &body).await?,
    ))
}

/// `DELETE /v1/alerts/subscriptions/{subscription_id}`: 204.
pub async fn delete_subscription(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(subscription_id): Path<String>,
) -> Result<StatusCode, V1Error> {
    alerts::delete(host(&v1)?, &principal, &subscription_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /v1/alerts/subscriptions/{subscription_id}/test`: 202 with the
/// queued test delivery (`AlertDelivery`).
pub async fn test_subscription(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(subscription_id): Path<String>,
) -> Result<Response, V1Error> {
    let delivery = alerts::test(host(&v1)?, &principal, &subscription_id).await?;
    Ok((StatusCode::ACCEPTED, Json(delivery)).into_response())
}

/// `GET /v1/alerts/deliveries/{delivery_id}` (`AlertDelivery`).
pub async fn get_delivery(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(delivery_id): Path<String>,
) -> Result<Json<Value>, V1Error> {
    Ok(Json(
        alerts::delivery(host(&v1)?, &principal, &delivery_id).await?,
    ))
}

/// `GET /v1/script-alerts`: the caller's alert jobs, newest first.
pub async fn list_jobs(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
) -> Result<Json<Value>, V1Error> {
    let found = jobs::list(scripts_host(&v1)?, &principal).await?;
    Ok(Json(json!(found)))
}

/// `POST /v1/script-alerts`: 201 with the new job (`AlertJob`).
pub async fn create_job(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    body: Bytes,
) -> Result<Response, V1Error> {
    let job = jobs::save(&v1, scripts_host(&v1)?, &principal, &body, None).await?;
    Ok((StatusCode::CREATED, Json(json!(job))).into_response())
}

/// `PUT /v1/script-alerts/{job_id}`: replaces a job (`AlertJob`).
pub async fn update_job(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(job_id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, V1Error> {
    let job = jobs::save(&v1, scripts_host(&v1)?, &principal, &body, Some(&job_id)).await?;
    Ok(Json(json!(job)))
}

/// `DELETE /v1/script-alerts/{job_id}`: 204; its signals stay.
pub async fn delete_job(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(job_id): Path<String>,
) -> Result<StatusCode, V1Error> {
    jobs::delete(&v1, scripts_host(&v1)?, &principal, &job_id).await?;
    Ok(StatusCode::NO_CONTENT)
}
