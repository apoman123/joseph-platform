// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! `/v1/scripts/*`: tenant scripts (versions, validation, imports), the
//! catalog of built-in, plugin and Wasm scripts, runs, batches and the NDJSON
//! batch stream, with the Python service's routes, models, status codes and
//! messages (`api/routers/scripts.py`). Every route requires a bearer token.

use super::{
    V1,
    auth::Authenticated,
    error::{Params, V1Error},
};
use crate::scripts::{
    ScriptsHost, batch_stream,
    catalog::is_json,
    models::{ScriptBatchRun, ScriptRun, parse_body, valid_script_ref},
    scans, tenant,
};
use axum::{
    Json,
    body::{Body, Bytes},
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::{convert::Infallible, sync::Arc};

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

/// Reads the `limit` (1 to 100, default 100) and `offset` (default 0) of a
/// script listing from `pairs`.
fn window(pairs: Vec<(String, String)>) -> Result<(u64, u64), V1Error> {
    let mut params = Params::new(pairs);
    let limit = params.integer("limit", Some(1), Some(100)).unwrap_or(100);
    let offset = params.integer("offset", Some(0), None).unwrap_or(0);
    params.finish()?;
    Ok((limit as u64, offset as u64))
}

/// Returns the Python `ScriptList` JSON of stored version `rows` read with
/// `limit` from `offset`. `rust_enabled` reports the build sandbox next to
/// the Docker runner: tenant Rust source runs through the Wasm paths, so
/// the Terminal shows it as runnable without the Docker runtime.
fn script_list(host: &ScriptsHost, rows: &[String], limit: u64, offset: u64) -> Response {
    let next = if rows.len() as u64 == limit {
        (offset + limit).to_string()
    } else {
        "null".to_owned()
    };
    raw_json(format!(
        "{{\"scripts\":[{}],\"runtime_enabled\":{},\"rust_enabled\":{},\"next_offset\":{next}}}",
        rows.join(","),
        host.docker.enabled(),
        host.rust.enabled()
    ))
}

/// `GET /v1/scripts`: the caller's visible scripts (`ScriptList`).
pub async fn list(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Response, V1Error> {
    let (limit, offset) = window(pairs)?;
    let host = host(&v1)?;
    let rows = tenant::list(host, &principal.tenant_id, None, limit, offset).await?;
    Ok(script_list(host, &rows, limit, offset))
}

/// `POST /v1/scripts`: creates a script at version one (201
/// `ScriptVersion`).
pub async fn create(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    body: Bytes,
) -> Result<Response, V1Error> {
    let saved = tenant::save(host(&v1)?, &principal, &body, None).await?;
    Ok((StatusCode::CREATED, raw_json(saved)).into_response())
}

/// `POST /v1/scripts/import`: saves the scripts among selected files
/// (`ScriptImportResult`).
pub async fn import(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    body: Bytes,
) -> Result<Json<Value>, V1Error> {
    Ok(Json(tenant::import(host(&v1)?, &principal, &body).await?))
}

/// `POST /v1/scripts/validate`: checks source and pins without running.
pub async fn validate(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    body: Bytes,
) -> Result<Json<Value>, V1Error> {
    Ok(Json(tenant::validate(host(&v1)?, &principal, &body).await?))
}

/// `GET /v1/scripts/{script_id}`: the latest visible version.
pub async fn get_script(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(script_id): Path<String>,
) -> Result<Response, V1Error> {
    let script = tenant::get(host(&v1)?, &principal.tenant_id, &script_id, None).await?;
    Ok(raw_json(script.text))
}

/// `GET /v1/scripts/{script_id}/versions`: the version history, newest
/// first (`ScriptList`).
pub async fn versions(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(script_id): Path<String>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Response, V1Error> {
    let (limit, offset) = window(pairs)?;
    let host = host(&v1)?;
    let rows = tenant::list(host, &principal.tenant_id, Some(&script_id), limit, offset).await?;
    Ok(script_list(host, &rows, limit, offset))
}

/// `GET /v1/scripts/{script_id}/versions/{version}`: one pinned version,
/// archived or not.
pub async fn get_version(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path((script_id, version)): Path<(String, String)>,
) -> Result<Response, V1Error> {
    let invalid = |message: &str| {
        V1Error::validation("The request is invalid.").with_field("path.version", message)
    };
    let version: i64 = version.trim().parse().map_err(|_| {
        invalid("Input should be a valid integer, unable to parse string as an integer")
    })?;
    if version < 1 {
        return Err(invalid("Input should be greater than or equal to 1"));
    }
    let script = tenant::get(host(&v1)?, &principal.tenant_id, &script_id, Some(version)).await?;
    Ok(raw_json(script.text))
}

/// `POST /v1/scripts/{script_id}/versions`: appends a version when its
/// `expected_version` still matches (201 `ScriptVersion`).
pub async fn save_version(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(script_id): Path<String>,
    body: Bytes,
) -> Result<Response, V1Error> {
    let saved = tenant::save(host(&v1)?, &principal, &body, Some(&script_id)).await?;
    Ok((StatusCode::CREATED, raw_json(saved)).into_response())
}

/// `DELETE /v1/scripts/{script_id}`: archives the script (204); pinned
/// versions stay importable.
pub async fn archive(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(script_id): Path<String>,
) -> Result<StatusCode, V1Error> {
    tenant::archive(host(&v1)?, &principal, &script_id).await?;
    Ok(StatusCode::NO_CONTENT)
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
    Authenticated(principal): Authenticated,
    Path(script_id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, V1Error> {
    let request: ScriptRun = parse_body(&body)?;
    let tf = request.check()?;
    let result = host(&v1)?
        .run(&v1, &principal.tenant_id, &script_id, &request, tf, None)
        .await?;
    Ok(Json(json!(result)))
}

/// `POST /v1/scripts/run-batch`: several studies over one fetch of the same
/// candles (`ScriptBatchRun` → `ScriptBatchResult`).
pub async fn run_batch(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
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
    let results = host(&v1)?
        .run_batch(&v1, &principal.tenant_id, &request, tf)
        .await?;
    Ok(Json(json!({"results": results})))
}

/// `POST /v1/scripts/run-batch/stream`: the studies of a batch as an
/// NDJSON stream (`application/x-ndjson`, not cached), one
/// `ScriptBatchFrame` (`index`, `entry`) per line in completion order. A
/// failure to fetch the shared candles is an ordinary error response; a
/// study's failure stays in its frame.
pub async fn stream_batch(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    body: Bytes,
) -> Result<Response, V1Error> {
    let request: ScriptBatchRun = parse_body(&body)?;
    let tf = request.check()?;
    let host = host(&v1)?.clone();
    let source = host.fetch_batch(&v1, &request, tf).await?;
    let frames = batch_stream(
        v1.clone(),
        host,
        principal.tenant_id.clone(),
        request,
        tf,
        source,
    )
    .map(|(index, entry)| {
        let line = format!("{}\n", json!({"index": index, "entry": entry}));
        Ok::<_, Infallible>(Bytes::from(line))
    });
    Ok((
        [
            (header::CONTENT_TYPE, "application/x-ndjson"),
            (header::CACHE_CONTROL, "no-store"),
            (header::HeaderName::from_static("x-accel-buffering"), "no"),
        ],
        Body::from_stream(frames),
    )
        .into_response())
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
