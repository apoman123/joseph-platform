// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The backtest history routes: the Python service's
//! `api/routers/backtests.py` with its bodies, status codes and messages.
//! Every route requires a bearer token; runs belong to the token's tenant.

use super::{V1, auth::Authenticated, error::V1Error};
use axum::{
    Json, Router,
    extract::{FromRef, Path, State},
    http::StatusCode,
    routing::get,
};
use joseph_market_store::BacktestRunRow;
use serde_json::{Value, json};
use std::sync::Arc;

/// Returns the backtest history routes for a router whose state yields
/// the v1 services.
pub fn routes<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Arc<V1>: FromRef<S>,
{
    Router::new()
        .route("/v1/backtests", get(list_runs))
        .route("/v1/backtests/{run_id}", get(read_run).delete(delete_run))
}

/// `GET /v1/backtests` (`BacktestRunList`), newest first.
pub async fn list_runs(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
) -> Result<Json<Value>, V1Error> {
    let store = history(&v1)?;
    let rows = store
        .runs(&principal.tenant_id)
        .await
        .map_err(store_error)?;
    Ok(Json(json!({
        "runs": rows.iter().map(item).collect::<Result<Vec<_>, _>>()?,
    })))
}

/// `GET /v1/backtests/{run_id}` (`BacktestRun`).
pub async fn read_run(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(run_id): Path<String>,
) -> Result<Json<Value>, V1Error> {
    let store = history(&v1)?;
    let row = store
        .run(&principal.tenant_id, &run_id)
        .await
        .map_err(store_error)?
        .ok_or_else(|| unknown(&run_id))?;
    Ok(Json(full(&row)?))
}

/// `DELETE /v1/backtests/{run_id}`: 204, or 404 when the tenant has no
/// such run.
pub async fn delete_run(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(run_id): Path<String>,
) -> Result<StatusCode, V1Error> {
    let store = history(&v1)?;
    let existed = store
        .delete_run(&principal.tenant_id, &run_id)
        .await
        .map_err(store_error)?;
    if !existed {
        return Err(unknown(&run_id));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Returns the run history store, or the 501 of a database-less service.
fn history(v1: &V1) -> Result<&Arc<dyn joseph_market_store::BacktestRunStore>, V1Error> {
    v1.runs.as_ref().ok_or_else(|| {
        V1Error::unsupported("backtest run history needs a database; set JOSEPH_RUST_DATABASE_URL")
    })
}

/// Returns the 404 for a run the tenant does not have.
fn unknown(run_id: &str) -> V1Error {
    V1Error::not_found(format!("unknown backtest run {run_id}"))
}

/// Maps a store failure to the v1 500 response.
fn store_error(err: joseph_market_store::StoreError) -> V1Error {
    eprintln!("backtest run store failed: {err}");
    V1Error::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL",
        "An unexpected error occurred.",
        false,
    )
}

/// Parses a stored JSON column, or reports the corrupt row.
fn column(name: &str, text: &str) -> Result<Value, V1Error> {
    serde_json::from_str(text).map_err(|err| {
        eprintln!("corrupt backtest run column {name}: {err}");
        V1Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "An unexpected error occurred.",
            false,
        )
    })
}

/// Builds the list row of `row` (`BacktestRunItem`).
fn item(row: &BacktestRunRow) -> Result<Value, V1Error> {
    Ok(json!({
        "run_id": row.run_id,
        "script_id": row.script_id,
        "version": row.version,
        "language": row.language,
        "instrument_id": row.instrument_id,
        "timeframe": row.timeframe,
        "from_ms": row.from_ms,
        "to_ms": row.to_ms,
        "created_at_ms": row.created_at_ms,
        "summary": column("summary_json", &row.summary_json)?,
    }))
}

/// Builds the stored run of `row` (`BacktestRun`).
fn full(row: &BacktestRunRow) -> Result<Value, V1Error> {
    let mut body = item(row)?.as_object().expect("item is an object").clone();
    body.insert(
        "settings".into(),
        column("settings_json", &row.settings_json)?,
    );
    body.insert("inputs".into(), column("inputs_json", &row.inputs_json)?);
    body.insert("report".into(), column("report_json", &row.report_json)?);
    Ok(Value::Object(body))
}
