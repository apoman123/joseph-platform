// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! `/v1/scripts/*`: the catalog and runs of built-in and plugin scripts,
//! with the Python service's routes, models, status codes and messages
//! (`api/routers/scripts.py`). Every route requires a bearer token.

use super::{
    V1,
    auth::Authenticated,
    error::{Params, V1Error},
};
use crate::scripts::{
    ScriptsHost,
    catalog::is_json,
    models::{ScriptBatchRun, ScriptRun, parse_body, valid_script_ref},
    scans,
};
use axum::{
    Json,
    body::Bytes,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::sync::Arc;

/// Script roles of the Python `ScriptKind`.
const KINDS: [&str; 5] = ["indicator", "strategy", "library", "filter", "alert"];

/// Returns the scripts host, or 422 `UNSUPPORTED` without a Python worker.
pub fn host(v1: &V1) -> Result<&Arc<ScriptsHost>, V1Error> {
    v1.scripts.as_ref().ok_or_else(|| {
        V1Error::unsupported("scripts need the Python script worker; set JOSEPH_RUST_PYTHON_WORKER")
    })
}

/// Answers JSON `text` assembled from stored parts.
fn raw_json(text: String) -> Response {
    debug_assert!(is_json(&text));
    ([(header::CONTENT_TYPE, "application/json")], text).into_response()
}

/// `GET /v1/scripts/catalog`: the catalog scripts of `kind` (or all) and
/// the plugin entry points that failed to load (`CatalogList`).
pub async fn catalog(
    State(v1): State<Arc<V1>>,
    Authenticated(_): Authenticated,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Response, V1Error> {
    let params = Params::new(pairs);
    let kind = params.text("kind");
    if let Some(kind) = &kind
        && !KINDS.contains(&kind.as_str())
    {
        return Err(V1Error::validation("The request is invalid.").with_field(
            "query.kind",
            "Input should be 'indicator', 'strategy', 'library', 'filter' or 'alert'",
        ));
    }
    Ok(raw_json(host(&v1)?.catalog.list_json(kind.as_deref())))
}

/// `GET /v1/scripts/catalog/{script_id}`: one catalog script with its
/// public source (`CatalogScript`).
pub async fn catalog_script(
    State(v1): State<Arc<V1>>,
    Authenticated(_): Authenticated,
    Path(script_id): Path<String>,
) -> Result<Response, V1Error> {
    let entry = host(&v1)?
        .catalog
        .scripts
        .iter()
        .find(|entry| entry.script_id == script_id)
        .ok_or_else(|| V1Error::not_found(format!("script {script_id} is not installed")))?;
    Ok(raw_json(entry.detail.clone()))
}

/// `POST /v1/scripts/{script_id}/run`: runs an indicator or simulates a
/// strategy (`ScriptRun` → `ScriptResult`).
pub async fn run(
    State(v1): State<Arc<V1>>,
    Authenticated(_): Authenticated,
    Path(script_id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, V1Error> {
    let request: ScriptRun = parse_body(&body)?;
    let tf = request.check()?;
    let result = host(&v1)?.run(&v1, &script_id, &request, tf, None).await?;
    Ok(Json(json!(result)))
}

/// `POST /v1/scripts/run-batch`: several studies over one fetch of the same
/// candles (`ScriptBatchRun` → `ScriptBatchResult`).
pub async fn run_batch(
    State(v1): State<Arc<V1>>,
    Authenticated(_): Authenticated,
    body: Bytes,
) -> Result<Json<Value>, V1Error> {
    let request: ScriptBatchRun = parse_body(&body)?;
    let tf = request.check()?;
    debug_assert!(
        request
            .runs
            .iter()
            .all(|item| valid_script_ref(&item.script_id))
    );
    let results = host(&v1)?.run_batch(&v1, &request, tf).await?;
    Ok(Json(json!({"results": results})))
}

/// `POST /v1/script-scans`: scans a market with the request's filters
/// (202 `ScanJob`, pending).
pub async fn scan(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    body: Bytes,
) -> Result<Response, V1Error> {
    let job = scans::submit(&v1, &principal, None, &body).await?;
    Ok((StatusCode::ACCEPTED, Json(json!(job))).into_response())
}

/// `POST /v1/scripts/{script_id}/scan`: scans with a path filter plus the
/// request's conditions (202 `ScanJob`).
pub async fn scan_with(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(script_id): Path<String>,
    body: Bytes,
) -> Result<Response, V1Error> {
    let job = scans::submit(&v1, &principal, Some(&script_id), &body).await?;
    Ok((StatusCode::ACCEPTED, Json(json!(job))).into_response())
}

/// `GET /v1/script-scans/{job_id}`: the scan's progress (`ScanJob`).
pub async fn scan_progress(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(job_id): Path<String>,
) -> Result<Json<Value>, V1Error> {
    let job = scans::get(host(&v1)?, &principal, &job_id).await?;
    Ok(Json(json!(job)))
}

/// `POST /v1/script-scans/{job_id}/cancel`: cancels a running scan.
pub async fn scan_cancel(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(job_id): Path<String>,
) -> Result<Json<Value>, V1Error> {
    let job = scans::cancel(host(&v1)?, &principal, &job_id).await?;
    Ok(Json(json!(job)))
}
