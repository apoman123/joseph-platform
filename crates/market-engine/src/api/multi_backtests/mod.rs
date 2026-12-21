// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The tenant's multi-instrument backtest runs
//! (`/v1/backtests/multi`): the Python service's
//! `api/routers/multi_backtests.py` with its bodies, status codes and
//! messages. A long batch runs as a background job on the script-jobs
//! pattern: the launch answers 202 with the new run id, polling exposes
//! its status, and the finished run keeps every instrument's outcome,
//! the aggregate report and the single-run ids the completed runs were
//! kept under. A failing instrument stays an error entry of the batch,
//! never an HTTP failure. Every route needs a bearer token and runs
//! belong to the token's tenant.
//!
//! Mount this router before the single-run router, so `/multi` is not
//! read as a run id (the static segment already wins the match).

use super::{V1, auth::Authenticated, error::V1Error};
use crate::scripts::models::{
    check_inputs_size, parse_body, parse_tf, valid_instrument_id, valid_script_ref,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{FromRef, Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::sync::Arc;

pub mod service;
pub mod store;

pub use service::{IdSource, MAX_RUNNING, MultiRuns, new_multi_run_id, sequential_id_source};
pub use store::{ABANDONED, Completion, MultiRunRow, MultiRunStore, SqlMultiRuns};

/// Default bars per instrument run (Python `MultiRunRequest.limit`).
fn default_limit() -> u64 {
    500
}

/// Default initial simulated cash (Python `MultiRunRequest.initial_equity`).
fn default_equity() -> f64 {
    10_000.0
}

/// Default account currency (Python `MultiRunRequest.account_currency`).
fn default_currency() -> String {
    "USD".to_owned()
}

/// Returns the multi-backtest routes for a router whose state yields
/// the v1 services.
pub fn routes<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Arc<V1>: FromRef<S>,
{
    Router::new()
        .route(
            "/v1/backtests/multi",
            get(list_multi_runs).post(launch_multi_run),
        )
        .route(
            "/v1/backtests/multi/{run_id}",
            get(get_multi_run).delete(delete_multi_run),
        )
        .route(
            "/v1/backtests/multi/{run_id}/cancel",
            post(cancel_multi_run),
        )
}

/// Returns the multi-run application, or the 501 of a database-less
/// service.
fn multi_runs(v1: &V1) -> Result<&Arc<MultiRuns>, V1Error> {
    v1.multi_runs.as_ref().ok_or_else(|| {
        V1Error::unsupported("multi backtests need a database; set JOSEPH_RUST_DATABASE_URL")
    })
}

/// `GET /v1/backtests/multi` (`MultiRunList`), newest first.
pub async fn list_multi_runs(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
) -> Result<Json<Value>, V1Error> {
    Ok(Json(multi_runs(&v1)?.list_runs(&principal).await?))
}

/// `POST /v1/backtests/multi`: 202 with the pending `MultiRunLaunch`.
pub async fn launch_multi_run(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    body: Bytes,
) -> Result<Response, V1Error> {
    let request: MultiRunRequest = parse_body(&body)?;
    request.check()?;
    let launched = multi_runs(&v1)?.submit(&v1, &principal, &request).await?;
    Ok((StatusCode::ACCEPTED, Json(launched)).into_response())
}

/// `GET /v1/backtests/multi/{run_id}` (`MultiRun`).
pub async fn get_multi_run(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(run_id): Path<String>,
) -> Result<Json<Value>, V1Error> {
    Ok(Json(multi_runs(&v1)?.get(&principal, &run_id).await?))
}

/// `DELETE /v1/backtests/multi/{run_id}`: 204, or 404 when the tenant
/// has no such run.
pub async fn delete_multi_run(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(run_id): Path<String>,
) -> Result<StatusCode, V1Error> {
    multi_runs(&v1)?.delete(&principal, &run_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /v1/backtests/multi/{run_id}/cancel`: the cancelled, or
/// already finished, `MultiRun`.
pub async fn cancel_multi_run(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(run_id): Path<String>,
) -> Result<Json<Value>, V1Error> {
    Ok(Json(multi_runs(&v1)?.cancel(&principal, &run_id).await?))
}

/// One multi-run request (Python `multi_models.MultiRunRequest`): the
/// selection is the union of explicit ids, preset-group expansions and
/// watchlist expansions, de-duplicated in that order; at least one
/// source must be non-empty. Per-instrument runs reuse the single-run
/// settings unchanged.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MultiRunRequest {
    /// Tenant slug, `builtin:<id>` or `plugin:<entry>:<id>`.
    pub script_id: String,
    /// Pinned script version, or latest when omitted.
    #[serde(default)]
    pub version: Option<u64>,
    /// Chart timeframe of every instrument run.
    pub tf: String,
    /// Maximum closed bars per instrument run.
    #[serde(default = "default_limit")]
    pub limit: u64,
    /// Inclusive UTC epoch millisecond window start.
    #[serde(default)]
    pub from_ms: Option<u64>,
    /// Exclusive UTC epoch millisecond window end.
    #[serde(default)]
    pub to_ms: Option<u64>,
    /// JSON input values overriding the version's defaults.
    #[serde(default)]
    pub inputs: Map<String, Value>,
    /// Positive initial simulated cash per instrument.
    #[serde(default = "default_equity")]
    pub initial_equity: f64,
    /// Commission in basis points per simulated fill.
    #[serde(default)]
    pub commission_bps: f64,
    /// Adverse slippage in basis points per fill.
    #[serde(default)]
    pub slippage_bps: f64,
    /// A strategy's `strategy()` properties to replace for every
    /// instrument run; null keeps the script's values.
    #[serde(default)]
    pub strategy_properties: Option<Map<String, Value>>,
    /// Explicitly selected instrument ids.
    #[serde(default)]
    pub instrument_ids: Vec<String>,
    /// Preset group ids to expand through the resolver.
    #[serde(default)]
    pub group_ids: Vec<String>,
    /// Optional membership cap handed to every group resolver call.
    #[serde(default)]
    pub group_top_n: Option<u64>,
    /// Watchlist ids to expand through the resolver.
    #[serde(default)]
    pub watchlist_ids: Vec<String>,
    /// Currency code every equity curve is pooled in.
    #[serde(default = "default_currency")]
    pub account_currency: String,
    /// Annualised risk-free rate; zero disables the adjustment.
    #[serde(default)]
    pub rf: f64,
}

impl MultiRunRequest {
    /// Applies the Python model's bounds; returns the parsed timeframe.
    ///
    /// # Errors
    ///
    /// Returns the 422 `VALIDATION_FAILED` of the first broken field,
    /// the missing-selection refusal or an unknown timeframe.
    pub fn check(&self) -> Result<joseph_contracts::Timeframe, V1Error> {
        let mut fields: Vec<(String, &'static str)> = Vec::new();
        if !valid_script_ref(&self.script_id) {
            fields.push(("body.script_id".into(), "String should match pattern"));
        }
        if self.version == Some(0) {
            fields.push((
                "body.version".into(),
                "Input should be greater than or equal to 1",
            ));
        }
        if !(2..=5_000).contains(&self.limit) {
            fields.push(("body.limit".into(), "Input should be between 2 and 5000"));
        }
        if !(self.initial_equity.is_finite()
            && self.initial_equity > 0.0
            && self.initial_equity <= 1e12)
        {
            fields.push(("body.initial_equity".into(), "Input should be in (0, 1e12]"));
        }
        for (field, value) in [
            ("body.commission_bps", self.commission_bps),
            ("body.slippage_bps", self.slippage_bps),
        ] {
            if !(value.is_finite() && (0.0..=1_000.0).contains(&value)) {
                fields.push((field.into(), "Input should be between 0 and 1000"));
            }
        }
        for (index, id) in self.instrument_ids.iter().enumerate() {
            if !valid_instrument_id(id) {
                fields.push((
                    format!("body.instrument_ids[{index}]"),
                    "String should match pattern",
                ));
            }
        }
        if self.group_top_n == Some(0) {
            fields.push((
                "body.group_top_n".into(),
                "Input should be greater than or equal to 1",
            ));
        }
        let currency = self.account_currency.chars().count();
        if currency < 1 {
            fields.push((
                "body.account_currency".into(),
                "String should have at least 1 character",
            ));
        } else if currency > 16 {
            fields.push((
                "body.account_currency".into(),
                "String should have at most 16 characters",
            ));
        }
        if !self.rf.is_finite() {
            fields.push(("body.rf".into(), "Input should be a valid number"));
        }
        if let Some((field, message)) = fields.first() {
            return Err(
                V1Error::validation("The request is invalid.").with_field(field.clone(), *message)
            );
        }
        check_inputs_size(&self.inputs)?;
        if let Some(properties) = &self.strategy_properties {
            check_inputs_size(properties)?;
        }
        if self.instrument_ids.is_empty()
            && self.group_ids.is_empty()
            && self.watchlist_ids.is_empty()
        {
            return Err(V1Error::validation("The request is invalid.").with_field(
                "body",
                "Value error, a multi-run selects at least one instrument, group or watchlist",
            ));
        }
        parse_tf(&self.tf, "body.tf")
    }
}

/// The launch answer (Python `multi_runs.MultiRunLaunch`).
#[derive(Serialize)]
pub struct LaunchBody {
    /// The new multi-run id to poll.
    pub run_id: String,
    /// The resolved script id.
    pub script_id: String,
    /// The pinned script version, 0 for catalog scripts.
    pub version: i64,
    /// Always `pending` at launch.
    pub status: &'static str,
    /// Launch time, UTC epoch milliseconds.
    pub created_at_ms: i64,
}

/// One history list row (Python `multi_runs.MultiRunItem`).
#[derive(Serialize)]
struct ItemBody {
    /// ``mrun_`` and 16 hexadecimal digits.
    run_id: String,
    /// The script every instrument ran.
    script_id: String,
    /// Pinned script version, 0 for catalog scripts.
    version: i32,
    /// Language the script runs in.
    language: String,
    /// The chart timeframe of the runs.
    timeframe: String,
    /// Requested window start, or null.
    from_ms: Option<i64>,
    /// Requested window end, or null.
    to_ms: Option<i64>,
    /// pending, running, complete, failed or cancelled.
    status: String,
    /// Instruments the selection resolved to; 0 before the resolution.
    instruments: usize,
    /// Instruments whose run completed.
    completed: usize,
    /// Instruments captured as errors.
    failed: usize,
    /// Launch time, UTC epoch milliseconds.
    created_at_ms: i64,
    /// Time of the last status change.
    updated_at_ms: i64,
    /// Job-level failure reason, otherwise null.
    error: Option<String>,
}

/// One persisted multi-run with its full record (Python
/// `multi_runs.MultiRun`).
#[derive(Serialize)]
struct DetailBody {
    /// ``mrun_`` and 16 hexadecimal digits.
    run_id: String,
    /// The script every instrument ran.
    script_id: String,
    /// Pinned script version, 0 for catalog scripts.
    version: i32,
    /// Language the script runs in.
    language: String,
    /// The chart timeframe of the runs.
    timeframe: String,
    /// Requested window start, or null.
    from_ms: Option<i64>,
    /// Requested window end, or null.
    to_ms: Option<i64>,
    /// pending, running, complete, failed or cancelled.
    status: String,
    /// Launch time, UTC epoch milliseconds.
    created_at_ms: i64,
    /// Time of the last status change.
    updated_at_ms: i64,
    /// Job-level failure reason, otherwise null.
    error: Option<String>,
    /// The per-instrument run settings.
    settings: Value,
    /// The script input values the runs used.
    inputs: Value,
    /// The selection as asked.
    selection: Value,
    /// How the selection expanded; null before the runs resolved it.
    resolution: Option<Value>,
    /// The aggregate's annualisation convention; null when no
    /// instrument completed.
    periods_per_year: Option<f64>,
    /// One entry per selected instrument, in run order.
    outcomes: Value,
    /// The aggregate report bundle; null when no instrument completed.
    aggregate: Option<Value>,
    /// Pooling and convention warnings of the run.
    warnings: Value,
}

/// The stored per-instrument settings (Python `MultiRunStore.create`'s
/// settings dict).
#[derive(Serialize)]
struct SettingsBody {
    /// Maximum closed bars per instrument run.
    limit: u64,
    /// Initial simulated cash per instrument.
    initial_equity: f64,
    /// Commission in basis points per simulated fill.
    commission_bps: f64,
    /// Adverse slippage in basis points per fill.
    slippage_bps: f64,
    /// Currency code every equity curve is pooled in.
    account_currency: String,
    /// Annualised risk-free rate.
    rf: f64,
    /// The strategy properties every run used, when the request
    /// carried them.
    #[serde(skip_serializing_if = "Option::is_none")]
    strategy_properties: Option<Map<String, Value>>,
}

/// The settings a kept single-run records (Python `runs.BacktestRuns.save`):
/// the per-instrument run settings without the pooling conventions.
#[derive(Serialize)]
struct KeptSettingsBody {
    /// Maximum closed bars per instrument run.
    limit: u64,
    /// Initial simulated cash per instrument.
    initial_equity: f64,
    /// Commission in basis points per simulated fill.
    commission_bps: f64,
    /// Adverse slippage in basis points per fill.
    slippage_bps: f64,
    /// The strategy properties every run used, when the request
    /// carried them.
    #[serde(skip_serializing_if = "Option::is_none")]
    strategy_properties: Option<Map<String, Value>>,
}

impl KeptSettingsBody {
    /// Builds the kept settings of `request`.
    fn of(request: &MultiRunRequest) -> Self {
        Self {
            limit: request.limit,
            initial_equity: request.initial_equity,
            commission_bps: request.commission_bps,
            slippage_bps: request.slippage_bps,
            strategy_properties: request.strategy_properties.clone(),
        }
    }
}

impl SettingsBody {
    /// Builds the stored settings of `request`.
    fn of(request: &MultiRunRequest) -> Self {
        Self {
            limit: request.limit,
            initial_equity: request.initial_equity,
            commission_bps: request.commission_bps,
            slippage_bps: request.slippage_bps,
            account_currency: request.account_currency.clone(),
            rf: request.rf,
            strategy_properties: request.strategy_properties.clone(),
        }
    }
}

/// The stored selection (Python `multi_runs.MultiRunSelection`).
#[derive(Serialize)]
struct SelectionBody {
    /// Explicitly selected instrument ids.
    instrument_ids: Vec<String>,
    /// Group ids the run expands.
    group_ids: Vec<String>,
    /// Membership cap handed to every group, or null.
    group_top_n: Option<u64>,
    /// Watchlist ids the run expands.
    watchlist_ids: Vec<String>,
}

impl SelectionBody {
    /// Builds the stored selection of `request`.
    fn of(request: &MultiRunRequest) -> Self {
        Self {
            instrument_ids: request.instrument_ids.clone(),
            group_ids: request.group_ids.clone(),
            group_top_n: request.group_top_n,
            watchlist_ids: request.watchlist_ids.clone(),
        }
    }
}

/// One instrument's slot: its kept run, its result or its failure
/// (Python `multi_runs.MultiRunOutcomeItem`).
#[derive(Serialize)]
pub struct OutcomeItemBody {
    /// The instrument the run targeted.
    pub instrument_id: String,
    /// The single-run id the completed run was kept under; null when
    /// the instrument failed.
    pub run_id: Option<String>,
    /// Its Strategy Report contract; null when it failed.
    pub result: Option<Value>,
    /// Why it failed; null when it succeeded.
    pub error: Option<String>,
}

/// One preset group's resolved membership (Python
/// `multi_models.GroupExpansion`).
#[derive(Serialize)]
pub struct GroupExpansionBody {
    /// The group the resolver expanded.
    pub group_id: String,
    /// The membership cap the resolver was handed, or null.
    pub top_n: Option<u64>,
    /// Resolved member ids, resolver order.
    pub instrument_ids: Vec<String>,
    /// When the expansion resolved, epoch milliseconds.
    pub resolved_at_ms: i64,
}

/// One watchlist's resolved membership (Python
/// `multi_models.WatchlistExpansion`).
#[derive(Serialize)]
pub struct WatchlistExpansionBody {
    /// The list the resolver expanded.
    pub watchlist_id: String,
    /// Resolved member ids, list order.
    pub instrument_ids: Vec<String>,
    /// When the expansion resolved, epoch milliseconds.
    pub resolved_at_ms: i64,
}

/// How a multi-run's selection expanded into instruments (Python
/// `multi_models.MultiResolution`).
#[derive(Serialize)]
pub struct ResolutionBody {
    /// The explicit selection, as requested.
    pub instrument_ids: Vec<String>,
    /// Preset-group expansions, in request order.
    pub groups: Vec<GroupExpansionBody>,
    /// Watchlist expansions, in request order.
    pub watchlists: Vec<WatchlistExpansionBody>,
    /// The final de-duplicated instrument list the runs used.
    pub selected: Vec<String>,
}

/// The bundle's echoed run header (Python `multi_models.MultiMeta`).
#[derive(Serialize)]
pub struct MetaBody {
    /// The script every instrument ran.
    pub script_id: String,
    /// The chart timeframe of the runs.
    pub tf: String,
    /// The aggregate window start, epoch milliseconds.
    pub from_ms: i64,
    /// The aggregate window end, epoch milliseconds.
    pub to_ms: i64,
    /// The currency equity was pooled in.
    pub account_currency: String,
    /// The annualisation convention in force.
    pub periods_per_year: f64,
    /// The annualised risk-free rate supplied.
    pub rf: f64,
    /// Instruments the aggregate pooled.
    pub instruments: usize,
}

/// Returns the 404 for a multi-run the tenant does not have (Python
/// `multi_runs._unknown`).
fn unknown(run_id: &str) -> V1Error {
    V1Error::not_found(format!("unknown multi backtest run {run_id}"))
}

/// Maps a store failure to the v1 500 response.
fn store_error(err: joseph_market_store::StoreError) -> V1Error {
    eprintln!("multi-run store failed: {err}");
    V1Error::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL",
        "An unexpected error occurred.",
        false,
    )
}

/// Maps an internal impossibility to the v1 500 response.
fn internal(err: impl std::fmt::Display) -> V1Error {
    eprintln!("multi-run serialization failed: {err}");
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
        eprintln!("corrupt multi-run column {name}: {err}");
        V1Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "An unexpected error occurred.",
            false,
        )
    })
}

/// Builds a history list item from a stored row (Python
/// `multi_runs._item`).
fn item(row: &MultiRunRow) -> Result<Value, V1Error> {
    let outcomes: Vec<Value> = match &row.outcomes_json {
        Some(text) => column("outcomes_json", text)?
            .as_array()
            .cloned()
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let instruments = match &row.resolution_json {
        Some(text) => column("resolution_json", text)?
            .get("selected")
            .and_then(Value::as_array)
            .map_or(0, Vec::len),
        None => 0,
    };
    let completed = outcomes
        .iter()
        .filter(|item| item.get("error").is_none_or(Value::is_null))
        .count();
    let failed = outcomes.len() - completed;
    serde_json::to_value(ItemBody {
        run_id: row.run_id.clone(),
        script_id: row.script_id.clone(),
        version: row.version,
        language: row.language.clone(),
        timeframe: row.timeframe.clone(),
        from_ms: row.from_ms,
        to_ms: row.to_ms,
        status: row.status.clone(),
        instruments,
        completed,
        failed,
        created_at_ms: row.created_at_ms,
        updated_at_ms: row.updated_at_ms,
        error: row.error.clone(),
    })
    .map_err(internal)
}

/// Builds the full multi-run from a stored row (Python
/// `multi_runs._detail`).
fn detail(row: &MultiRunRow) -> Result<Value, V1Error> {
    let outcomes = match &row.outcomes_json {
        Some(text) => column("outcomes_json", text)?,
        None => json!([]),
    };
    let resolution = match &row.resolution_json {
        Some(text) => Some(column("resolution_json", text)?),
        None => None,
    };
    let aggregate = match &row.aggregate_json {
        Some(text) => Some(column("aggregate_json", text)?),
        None => None,
    };
    serde_json::to_value(DetailBody {
        run_id: row.run_id.clone(),
        script_id: row.script_id.clone(),
        version: row.version,
        language: row.language.clone(),
        timeframe: row.timeframe.clone(),
        from_ms: row.from_ms,
        to_ms: row.to_ms,
        status: row.status.clone(),
        created_at_ms: row.created_at_ms,
        updated_at_ms: row.updated_at_ms,
        error: row.error.clone(),
        settings: column("settings_json", &row.settings_json)?,
        inputs: column("inputs_json", &row.inputs_json)?,
        selection: column("selection_json", &row.selection_json)?,
        resolution,
        periods_per_year: row.periods_per_year,
        outcomes,
        aggregate,
        warnings: column("warnings_json", &row.warnings_json)?,
    })
    .map_err(internal)
}
