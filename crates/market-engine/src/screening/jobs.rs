// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Screen jobs, preset lists and column sources: a port of the Python
//! Market service's `joseph/screening/service.py`.
//!
//! A screen is stored as a `screen` row of the scan job table. Its task
//! selects the universe, then evaluates instruments in batches of
//! [`BATCH`], storing the job after each batch with a compare-and-swap on
//! the text it read, so a cancellation is never overwritten.

use super::{
    Screener,
    models::{
        ScreenColumn, ScreenColumnPin, ScreenFailure, ScreenInput, ScreenJob, ScreenPreset,
        ScreenRow, ScreenUniverse, UniverseKind, check_screen,
    },
};
use crate::{
    api::{V1, auth::Principal, error::V1Error, instruments::Listing, orderbook_contract},
    scripts::{
        ScriptsHost, bar_record,
        catalog::check_inputs,
        history, language_of,
        models::{ScriptResult, ScriptRun, check_inputs_size, parse_body, parse_tf},
        pine, require_write,
    },
};
use joseph_contracts::{CandleBatch, Instrument, Timeframe};
use joseph_market_core::screener::{
    FIXED_COLUMNS, Rule, Series, alert_series, fixed_series, passes, plot_series,
};
use joseph_market_store::{BodyRow, BodyStore, BodyTable, SqlStore};
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, OnceLock},
};

/// Job tag of a screen in the scan job table.
pub const TAG: &str = "screen";
/// Instruments evaluated, then stored, together.
pub const BATCH: usize = 25;
/// Daily bars read for the fixed columns (a year back and more).
pub const DAILY_BARS: u64 = 400;
/// Order-book levels per side a Filter column's snapshot carries.
const BOOK_DEPTH: usize = 100;
/// Snapshot age at which a Filter column's snapshot is stale.
const STALE_MS: u64 = 60_000;
/// Error of a screen a stopped process left unfinished.
pub const RESTARTED: &str = "server restarted before this screen completed; submit it again";
/// Reason of a listed instrument the service does not know.
const UNKNOWN_INSTRUMENT: &str = "unknown instrument";
/// The preset lists, shared with the Python service.
const PRESETS: &str =
    include_str!("../../../../joseph-market-engine/src/joseph/screening/presets.json");

/// Returns every preset list, in file order.
pub fn presets() -> &'static [ScreenPreset] {
    static PARSED: OnceLock<Vec<ScreenPreset>> = OnceLock::new();
    PARSED.get_or_init(|| serde_json::from_str(PRESETS).expect("presets.json is valid"))
}

/// Returns the preset lists of the venues `v1` enables (Python `presets`).
pub fn enabled_presets(v1: &V1) -> Vec<ScreenPreset> {
    presets()
        .iter()
        .filter(|preset| v1.venue_enabled(preset.venue))
        .cloned()
        .collect()
}

/// Returns the screener, or 422 `UNSUPPORTED` without a database.
pub fn screener(v1: &V1) -> Result<&Arc<Screener>, V1Error> {
    v1.screener.as_ref().ok_or_else(|| {
        V1Error::unsupported("the screener needs a database; set JOSEPH_RUST_DATABASE_URL")
    })
}

/// Maps a store failure to a 500 `INTERNAL` error.
fn internal(err: impl std::fmt::Display) -> V1Error {
    crate::scripts::activations::internal(err)
}

/// Returns the first `limit` characters of `text`.
fn clip(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// Returns `err` with `prefix: ` before its message, keeping its code.
fn prefixed(prefix: &str, err: &V1Error) -> V1Error {
    V1Error::new(
        err.status(),
        err.code(),
        format!("{prefix}: {}", err.message()),
        false,
    )
}

/// Returns the stored row of `job` for `tenant_id`.
fn job_row(tenant_id: &str, job: &ScreenJob) -> BodyRow {
    BodyRow {
        tenant_id: tenant_id.to_owned(),
        id: job.job_id.clone(),
        tag: TAG.into(),
        body: serde_json::to_string(job).unwrap_or_default(),
    }
}

/// Returns the 422 of a library picked for a column.
fn library(script_id: &str) -> V1Error {
    V1Error::validation(format!(
        "{script_id} is a library; pick an indicator, filter, alert or strategy"
    ))
}

/// Describes what a script offers a value column (Python `outputs`):
/// its inputs, defaults, plots, Pine Screener plots and alert conditions.
pub async fn outputs(
    host: &ScriptsHost,
    principal: &Principal,
    script_id: &str,
    version: Option<i64>,
) -> Result<Value, V1Error> {
    let entry = host
        .resolve(&principal.tenant_id, script_id, version)
        .await?;
    if entry.kind == "library" {
        return Err(library(&entry.script_id));
    }
    let mut plots = Vec::new();
    let mut screener_plots = Vec::new();
    let mut conditions = Vec::new();
    let inputs = match &entry.source {
        crate::scripts::Source::Catalog(catalog) => Value::Object(catalog.inputs.clone()),
        crate::scripts::Source::Tenant(version) => {
            if pine::is_pine(&entry) {
                let report = pine::report(host, &principal.tenant_id, &version.body).await?;
                if report["valid"] != true {
                    return Err(V1Error::validation(clip(
                        report["message"].as_str().unwrap_or("invalid Pine source"),
                        1000,
                    )));
                }
                plots = report["series_plots"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                screener_plots = report["screener_plots"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                conditions = report["declaration"]["alertconditions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|row| row["title"].clone())
                    .collect();
            }
            match &version.body["inputs"] {
                Value::Object(inputs) => Value::Object(inputs.clone()),
                _ => json!({}),
            }
        }
    };
    Ok(json!({
        "script_id": entry.script_id,
        "version": entry.version,
        "title": entry.name,
        "kind": entry.kind,
        "language": language_of(&entry),
        "inputs": inputs,
        "defaults": entry.defaults,
        "plots": plots,
        "screener_plots": screener_plots,
        "alertconditions": conditions,
    }))
}

/// Resolves and checks the value column `column` at `index` (Python
/// `_pin`).
async fn pin(
    host: &ScriptsHost,
    principal: &Principal,
    index: usize,
    column: &ScreenColumn,
) -> Result<ScreenColumnPin, V1Error> {
    let entry = host
        .resolve(&principal.tenant_id, &column.script_id, column.version)
        .await?;
    if entry.kind == "library" {
        return Err(library(&entry.script_id));
    }
    if !host.runnable(&entry) {
        return Err(V1Error::unsupported(
            "running a tenant Python script requires the enabled Docker runtime; built-in \
             scripts run without it",
        ));
    }
    if let Some(catalog) = entry.entry() {
        check_inputs(catalog, &column.inputs)?;
    }
    if entry.kind == "filter" && (column.plot.is_some() || column.alertcondition.is_some()) {
        return Err(V1Error::validation(format!(
            "columns[{index}] reads a Filter script, whose value is its decision"
        )));
    }
    let mut inputs = entry.defaults.clone();
    inputs.extend(column.inputs.clone());
    Ok(ScreenColumnPin {
        column_id: column.column_id.clone(),
        script_id: entry.script_id.clone(),
        version: entry.version,
        source_hash: entry.source_hash.clone(),
        title: if column.title.is_empty() {
            entry.name.clone()
        } else {
            column.title.clone()
        },
        kind: entry.kind.clone(),
        language: language_of(&entry).into(),
        tf: column.tf.clone(),
        plot: column.plot.clone(),
        alertcondition: column.alertcondition.clone(),
        inputs,
        plots: Vec::new(),
    })
}

/// Checks that `universe` exists for `principal` (Python
/// `_check_universe`).
async fn check_universe(
    v1: &V1,
    principal: &Principal,
    universe: &ScreenUniverse,
) -> Result<(), V1Error> {
    match universe.kind {
        UniverseKind::Watchlist => {
            watchlist_ids(v1, principal, universe).await?;
        }
        UniverseKind::Preset => {
            let wanted = universe.preset_id.as_deref().unwrap_or_default();
            if !enabled_presets(v1)
                .iter()
                .any(|preset| preset.preset_id == wanted)
            {
                return Err(V1Error::not_found(format!("unknown preset {wanted}")));
            }
        }
        UniverseKind::Venue => {
            if let Some(venue) = universe.venue {
                v1.check_venue(venue)?;
            }
        }
    }
    Ok(())
}

/// Returns the instruments of the watchlist universe `universe`, in list
/// order.
async fn watchlist_ids(
    v1: &V1,
    principal: &Principal,
    universe: &ScreenUniverse,
) -> Result<Vec<String>, V1Error> {
    let watchlists = v1.watchlists.as_ref().ok_or_else(|| {
        V1Error::unsupported("watchlists need a database; set JOSEPH_RUST_DATABASE_URL")
    })?;
    let list = watchlists
        .get(
            principal,
            universe.watchlist_id.as_deref().unwrap_or_default(),
        )
        .await?;
    Ok(list.instrument_ids().cloned().collect())
}

/// Frees a screen's task slot when its task ends, panics or is aborted.
struct Slot {
    /// The screener holding the task map.
    screener: Arc<Screener>,
    /// Job id.
    job_id: String,
}

impl Drop for Slot {
    /// Removes the slot.
    fn drop(&mut self) {
        self.screener.tasks.lock().remove(&self.job_id);
    }
}

/// Checks a screen of `principal` from `body`, pins its columns and
/// starts it (Python `submit`); returns the pending job.
pub async fn submit(
    v1: &Arc<V1>,
    principal: &Principal,
    body: &[u8],
) -> Result<ScreenJob, V1Error> {
    let request: ScreenInput = parse_body(body)?;
    for column in &request.columns {
        parse_tf(&column.tf, "body.columns.tf")?;
        check_inputs_size(&column.inputs)?;
    }
    let host = crate::api::scripts::host(v1)?;
    let screener = screener(v1)?.clone();
    require_write(principal)?;
    check_screen(&request)?;
    let mut pins = Vec::with_capacity(request.columns.len());
    for (index, column) in request.columns.iter().enumerate() {
        pins.push(pin(host, principal, index, column).await?);
    }
    check_universe(v1, principal, &request.universe).await?;
    let job_id = (screener.new_job_id)();
    screener.tasks.reserve(&job_id)?;
    let slot = Slot {
        screener: screener.clone(),
        job_id: job_id.clone(),
    };
    let job = ScreenJob {
        job_id,
        status: "pending".into(),
        created_at_ms: screener.now_ms(),
        request,
        columns: pins,
        total: 0,
        scanned: 0,
        universe_count: 0,
        excluded: 0,
        rows: Vec::new(),
        unavailable: Vec::new(),
        errors: Vec::new(),
        error: None,
    };
    screener
        .store
        .insert_body(BodyTable::ScriptJobs, &job_row(&principal.tenant_id, &job))
        .await
        .map_err(internal)?;
    start(v1, &screener, principal, job.clone(), None, slot);
    Ok(job)
}

/// Starts the background task of `job`; `retried` names the instruments
/// to evaluate again, or None for the whole universe.
fn start(
    v1: &Arc<V1>,
    screener: &Arc<Screener>,
    principal: &Principal,
    job: ScreenJob,
    retried: Option<Vec<String>>,
    slot: Slot,
) {
    let job_id = job.job_id.clone();
    let task = tokio::spawn({
        let v1 = v1.clone();
        let principal = principal.clone();
        async move {
            let _slot = slot;
            run(&v1, &principal, job, retried).await;
        }
    });
    // The slot is gone when the task already ended.
    if let Some(handle) = screener.tasks.lock().get_mut(&job_id) {
        *handle = Some(task.abort_handle());
    }
}

/// Reads screen `job_id` of `tenant_id` and its exact stored text.
async fn read(
    screener: &Screener,
    tenant_id: &str,
    job_id: &str,
) -> Result<(ScreenJob, String), V1Error> {
    let row = screener
        .store
        .body(BodyTable::ScriptJobs, tenant_id, job_id)
        .await
        .map_err(internal)?
        .filter(|row| row.tag == TAG)
        .ok_or_else(|| V1Error::not_found(format!("unknown screen {job_id}")))?;
    let job = serde_json::from_str(&row.body).map_err(internal)?;
    Ok((job, row.body))
}

/// Returns screen `job_id` of `principal`.
pub async fn get(
    screener: &Screener,
    principal: &Principal,
    job_id: &str,
) -> Result<ScreenJob, V1Error> {
    Ok(read(screener, &principal.tenant_id, job_id).await?.0)
}

/// Stores `job` over `previous`; false when the row changed (cancelled).
async fn replace(
    screener: &Screener,
    tenant_id: &str,
    job: &ScreenJob,
    previous: &ScreenJob,
) -> bool {
    let previous = serde_json::to_string(previous).unwrap_or_default();
    screener
        .store
        .replace_body(BodyTable::ScriptJobs, &job_row(tenant_id, job), &previous)
        .await
        .unwrap_or(false)
}

/// Cancels screen `job_id` of `principal`, keeping what it found (Python
/// `cancel`).
pub async fn cancel(
    screener: &Screener,
    principal: &Principal,
    job_id: &str,
) -> Result<ScreenJob, V1Error> {
    require_write(principal)?;
    read(screener, &principal.tenant_id, job_id).await?;
    // Stop the task first, so it cannot write progress over the cancellation.
    let task = screener.tasks.lock().remove(job_id);
    if let Some(Some(task)) = task {
        task.abort();
    }
    loop {
        let (mut job, text) = read(screener, &principal.tenant_id, job_id).await?;
        if !matches!(job.status.as_str(), "pending" | "running") {
            return Ok(job);
        }
        job.status = "cancelled".into();
        if screener
            .store
            .replace_body(
                BodyTable::ScriptJobs,
                &job_row(&principal.tenant_id, &job),
                &text,
            )
            .await
            .map_err(internal)?
        {
            return Ok(job);
        }
    }
}

/// Evaluates a finished screen's unavailable and failed instruments again
/// (Python `retry`); returns the running job, or the job unchanged when
/// nothing failed.
pub async fn retry(
    v1: &Arc<V1>,
    principal: &Principal,
    job_id: &str,
) -> Result<ScreenJob, V1Error> {
    let screener = screener(v1)?.clone();
    crate::api::scripts::host(v1)?;
    require_write(principal)?;
    let (mut job, text) = read(&screener, &principal.tenant_id, job_id).await?;
    if matches!(job.status.as_str(), "pending" | "running") {
        return Err(V1Error::conflict(format!(
            "screen {job_id} is still running"
        )));
    }
    let failed: Vec<String> = job
        .unavailable
        .iter()
        .chain(&job.errors)
        .map(|failure| failure.instrument_id.clone())
        .collect();
    if failed.is_empty() {
        return Ok(job);
    }
    screener.tasks.reserve(job_id)?;
    let slot = Slot {
        screener: screener.clone(),
        job_id: job_id.to_owned(),
    };
    job.unavailable.clear();
    job.errors.clear();
    job.scanned -= failed.len() as i64;
    job.status = "running".into();
    job.error = None;
    if !screener
        .store
        .replace_body(
            BodyTable::ScriptJobs,
            &job_row(&principal.tenant_id, &job),
            &text,
        )
        .await
        .map_err(internal)?
    {
        return Err(V1Error::conflict(format!(
            "screen {job_id} changed meanwhile; reload it"
        )));
    }
    start(v1, &screener, principal, job.clone(), Some(failed), slot);
    Ok(job)
}

/// An instrument of a universe: its id and listing, None when unknown.
type Item = (String, Option<Listing>);

/// Looks the listed instrument `ids` up (Python `_listed`).
async fn listed(v1: &V1, ids: &[String]) -> Vec<Item> {
    let mut venues: HashMap<joseph_contracts::Venue, Vec<Listing>> = HashMap::new();
    let mut found = Vec::with_capacity(ids.len());
    for id in ids {
        let Ok(instrument) = id.parse::<Instrument>() else {
            found.push((id.clone(), None));
            continue;
        };
        let venue = instrument.venue();
        if !v1.venue_enabled(venue) {
            found.push((id.clone(), None));
            continue;
        }
        let rows = match venues.entry(venue) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => entry.insert(
                v1.instruments
                    .listings(Some(venue))
                    .await
                    .unwrap_or_default(),
            ),
        };
        let row = rows
            .iter()
            .find(|row| row.instrument == instrument)
            .cloned();
        found.push((id.clone(), row));
    }
    found
}

/// Selects a screen's instruments in evaluation order (Python
/// `_universe`): at most `max_symbols`, and the universe's size.
async fn universe(
    v1: &V1,
    principal: &Principal,
    request: &ScreenInput,
) -> Result<(Vec<Item>, usize), V1Error> {
    let bound = usize::try_from(request.max_symbols).unwrap_or(usize::MAX);
    let universe = &request.universe;
    let ids: Vec<String> = match universe.kind {
        UniverseKind::Venue => {
            let mut rows: Vec<Listing> = v1
                .instruments
                .listings(universe.venue)
                .await?
                .into_iter()
                .filter(|row| v1.venue_enabled(row.instrument.venue()))
                .filter(|row| {
                    universe
                        .market_type
                        .is_none_or(|market| row.instrument.market_type() == market)
                })
                .collect();
            let needle = universe.query.trim().to_lowercase();
            if !needle.is_empty() {
                rows.retain(|row| {
                    [
                        row.instrument.to_string(),
                        row.name.clone().unwrap_or_default(),
                        row.local_name.clone().unwrap_or_default(),
                    ]
                    .join(" ")
                    .to_lowercase()
                    .contains(&needle)
                });
            }
            rows.sort_by_key(|row| row.instrument.to_string());
            if request.order_by == super::models::OrderBy::Turnover {
                let mut keyed = Vec::with_capacity(rows.len());
                for row in rows {
                    let turnover = v1
                        .snapshots
                        .snapshot(&row.instrument)
                        .await
                        .ok()
                        .and_then(|snapshot| snapshot.turnover_24h_quote);
                    keyed.push((turnover, row));
                }
                keyed.sort_by_key(|(turnover, _)| {
                    std::cmp::Reverse(turnover.unwrap_or(rust_decimal::Decimal::NEGATIVE_ONE))
                });
                rows = keyed.into_iter().map(|(_, row)| row).collect();
            }
            let count = rows.len();
            rows.truncate(bound);
            return Ok((
                rows.into_iter()
                    .map(|row| (row.instrument.to_string(), Some(row)))
                    .collect(),
                count,
            ));
        }
        UniverseKind::Watchlist => watchlist_ids(v1, principal, universe).await?,
        UniverseKind::Preset => presets()
            .iter()
            .find(|preset| Some(&preset.preset_id) == universe.preset_id.as_ref())
            .map(|preset| preset.instrument_ids.clone())
            .unwrap_or_default(),
    };
    let count = ids.len();
    let bounded: Vec<String> = ids.into_iter().take(bound).collect();
    Ok((listed(v1, &bounded).await, count))
}

/// Runs a screen to its end (Python `_run`): selects the universe (or
/// takes the `retried` instruments) and evaluates it in batches.
async fn run(v1: &V1, principal: &Principal, mut job: ScreenJob, retried: Option<Vec<String>>) {
    let (Some(host), Some(screener)) = (v1.scripts.as_ref(), v1.screener.as_ref()) else {
        return;
    };
    let tenant_id = principal.tenant_id.as_str();
    let mut previous = job.clone();
    let outcome: Result<(), V1Error> = async {
        let items = match &retried {
            None => {
                let (items, count) = universe(v1, principal, &job.request).await?;
                job.universe_count = count as i64;
                job.total = items.len() as i64;
                job.status = "running".into();
                if !replace(screener, tenant_id, &job, &previous).await {
                    return Ok(());
                }
                items
            }
            Some(ids) => listed(v1, ids).await,
        };
        for group in items.chunks(BATCH) {
            previous = job.clone();
            let evaluated = futures_util::future::join_all(
                group
                    .iter()
                    .map(|(key, row)| evaluate(v1, host, principal, &job, key, row.as_ref())),
            )
            .await;
            for (outcome, found) in evaluated {
                for (pin, plots) in job.columns.iter_mut().zip(found) {
                    if pin.plots.is_empty()
                        && let Some(plots) = plots
                    {
                        pin.plots = plots;
                    }
                }
                record(&mut job, outcome);
            }
            job.scanned += group.len() as i64;
            if !replace(screener, tenant_id, &job, &previous).await {
                return Ok(());
            }
        }
        previous = job.clone();
        job.status = "complete".into();
        replace(screener, tenant_id, &job, &previous).await;
        Ok(())
    }
    .await;
    if let Err(err) = outcome
        && let Ok((persisted, _)) = read(screener, tenant_id, &job.job_id).await
        && !matches!(persisted.status.as_str(), "cancelled" | "complete")
    {
        job.status = "failed".into();
        job.error = Some(clip(err.message(), 400));
        replace(screener, tenant_id, &job, &persisted).await;
    }
}

/// What evaluating one instrument gave.
enum Outcome {
    /// It passed every filter, with its latest values.
    Row(String, Map<String, Value>),
    /// A filter left it out.
    Excluded,
    /// Data it needs is missing, and why.
    Unavailable(String, String),
    /// A column's script failed, and why.
    Error(String, String),
}

/// Adds `outcome` to `job` (Python `_record`).
fn record(job: &mut ScreenJob, outcome: Outcome) {
    match outcome {
        Outcome::Row(instrument_id, values) => job.rows.push(ScreenRow {
            instrument_id,
            values,
        }),
        Outcome::Excluded => job.excluded += 1,
        Outcome::Unavailable(instrument_id, error) => job.unavailable.push(ScreenFailure {
            instrument_id,
            error,
        }),
        Outcome::Error(instrument_id, error) => job.errors.push(ScreenFailure {
            instrument_id,
            error,
        }),
    }
}

/// Measures one instrument's columns and applies the filters (Python
/// `_evaluate`); returns the outcome and, per column, the plot names its
/// script gave.
async fn evaluate(
    v1: &V1,
    host: &ScriptsHost,
    principal: &Principal,
    job: &ScreenJob,
    key: &str,
    row: Option<&Listing>,
) -> (Outcome, Vec<Option<Vec<String>>>) {
    let mut found = vec![None; job.columns.len()];
    let Some(row) = row else {
        return (
            Outcome::Unavailable(key.to_owned(), UNKNOWN_INSTRUMENT.into()),
            found,
        );
    };
    let series = match columns(v1, host, principal, job, row, &mut found).await {
        Ok(series) => series,
        Err(err) => {
            let message = clip(err.message(), 400);
            let outcome = if err.code() == "MISSING_DATA" {
                Outcome::Unavailable(key.to_owned(), message)
            } else {
                Outcome::Error(key.to_owned(), message)
            };
            return (outcome, found);
        }
    };
    let mut values = Map::new();
    let ids = FIXED_COLUMNS
        .iter()
        .copied()
        .chain(job.columns.iter().map(|pin| pin.column_id.as_str()));
    for column in ids {
        let latest = series.get(column).and_then(Series::latest);
        values.insert(column.to_owned(), latest.map_or(Value::Null, |v| json!(v)));
    }
    for filter in &job.request.filters {
        let rule = Rule {
            op: filter.op.name(),
            value: filter.value,
            value2: filter.value2,
            within: usize::try_from(filter.within).unwrap_or(1),
            closed: filter.closed,
        };
        let right = filter
            .against
            .as_ref()
            .and_then(|against| series.get(against));
        if !passes(&rule, series.get(&filter.column), right) {
            return (Outcome::Excluded, found);
        }
    }
    (Outcome::Row(key.to_owned(), values), found)
}

/// Returns timeframe `tf` of a pinned column.
fn timeframe(tf: &str) -> Result<Timeframe, V1Error> {
    parse_tf(tf, "tf")
}

/// Measures every column of instrument `row` (Python `_columns`), noting
/// in `found` the plot names each column's script gave.
async fn columns(
    v1: &V1,
    host: &ScriptsHost,
    principal: &Principal,
    job: &ScreenJob,
    row: &Listing,
    found: &mut [Option<Vec<String>>],
) -> Result<HashMap<String, Series>, V1Error> {
    let key = row.instrument.to_string();
    let daily = history(v1, &key, timeframe("1d")?, None, None, DAILY_BARS).await?;
    let records: Vec<Value> = daily.candles.iter().map(bar_record).collect();
    if records.is_empty() {
        return Err(V1Error::missing_data("no daily bars"));
    }
    let mut series: HashMap<String, Series> = fixed_series(&records)
        .into_iter()
        .map(|(column, values)| (column.to_owned(), values))
        .collect();
    let mut batches: HashMap<String, CandleBatch> = HashMap::new();
    let mut results: HashMap<String, ScriptResult> = HashMap::new();
    let mut decisions: HashMap<String, Series> = HashMap::new();
    for (index, pin) in job.columns.iter().enumerate() {
        let measured: Result<(), V1Error> = async {
            if !batches.contains_key(&pin.tf) {
                let batch = history(
                    v1,
                    &key,
                    timeframe(&pin.tf)?,
                    None,
                    None,
                    u64::try_from(job.request.history_bars).unwrap_or(300),
                )
                .await?;
                batches.insert(pin.tf.clone(), batch);
            }
            let batch = &batches[&pin.tf];
            let group =
                serde_json::to_string(&json!([pin.script_id, pin.version, pin.inputs, pin.tf]))
                    .unwrap_or_default();
            if pin.kind == "filter" {
                if !decisions.contains_key(&group) {
                    let decision = decide(v1, host, principal, pin, row, batch).await?;
                    decisions.insert(group.clone(), decision);
                }
                series.insert(pin.column_id.clone(), decisions[&group].clone());
                return Ok(());
            }
            if !results.contains_key(&group) {
                let result = run_column(v1, host, principal, pin, &key, batch).await?;
                results.insert(group.clone(), result);
            }
            let result = &results[&group];
            if !result.plots.is_empty() {
                found[index] = Some(result.plots.iter().map(|plot| plot.name.clone()).collect());
            }
            series.insert(pin.column_id.clone(), column_series(pin, result, batch)?);
            Ok(())
        }
        .await;
        measured.map_err(|err| prefixed(&pin.title, &err))?;
    }
    Ok(series)
}

/// Returns whether column `pin` reads the forming bar (indicators and
/// alert scripts).
fn provisional(pin: &ScreenColumnPin) -> bool {
    matches!(pin.kind.as_str(), "indicator" | "alert")
}

/// Runs a column's script on an instrument's `batch` like `POST
/// /v1/scripts/{id}/run` (Python `_run_column`).
async fn run_column(
    v1: &V1,
    host: &ScriptsHost,
    principal: &Principal,
    pin: &ScreenColumnPin,
    instrument_id: &str,
    batch: &CandleBatch,
) -> Result<ScriptResult, V1Error> {
    let provisional = provisional(pin);
    let request: ScriptRun = serde_json::from_value(json!({
        "version": (pin.version != 0).then_some(pin.version),
        "instrument_id": instrument_id,
        "tf": pin.tf,
        "limit": batch.candles.len().max(2),
        "include_open": provisional,
        "inputs": pin.inputs,
    }))
    .map_err(internal)?;
    host.run_with(
        v1,
        &principal.tenant_id,
        &pin.script_id,
        &request,
        timeframe(&pin.tf)?,
        Some(batch),
        provisional,
    )
    .await
}

/// Runs a Filter column as a scan does, on one instrument (Python
/// `_decide`): 1 when it matches, 0 when not, missing when the filter
/// reports missing data.
async fn decide(
    v1: &V1,
    host: &ScriptsHost,
    principal: &Principal,
    pin: &ScreenColumnPin,
    row: &Listing,
    batch: &CandleBatch,
) -> Result<Series, V1Error> {
    let key = row.instrument.to_string();
    let entry = host
        .resolve(
            &principal.tenant_id,
            &pin.script_id,
            (pin.version != 0).then_some(pin.version),
        )
        .await?;
    let quote = v1.snapshots.snapshot(&row.instrument).await?;
    let now = v1.clock.now_ms();
    let mut snapshot = quote.to_contract(now, STALE_MS);
    snapshot["evaluated_at_ms"] = json!(now);
    if entry.metrics.iter().any(|metric| metric == "order_book") {
        snapshot["order_book"] = orderbook_contract(v1, &row.instrument, BOOK_DEPTH)
            .await
            .unwrap_or(Value::Null);
    }
    let bars: Vec<Value> = batch
        .candles
        .iter()
        .filter(|bar| bar.is_final)
        .map(bar_record)
        .collect();
    let record = json!({
        "instrument_id": key, "instrument": row.body, "snapshot": snapshot, "bars": bars,
    });
    let bundle = json!({"symbols": [record], "inputs": pin.inputs, "timeframe": pin.tf});
    let output = if pine::is_pine(&entry) {
        pine::execute(host, v1, &principal.tenant_id, &entry, bundle).await?
    } else {
        host.execute(&principal.tenant_id, &entry, bundle, false)
            .await?
    };
    let decision = output["results"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|decision| decision["instrument_id"] == key.as_str())
        .filter(|decision| decision["matched"].is_boolean())
        .ok_or_else(|| {
            V1Error::validation("filter output does not match the requested universe")
        })?;
    if decision["unavailable"].as_bool() == Some(true) {
        return Ok(Series::new(vec![None], false));
    }
    let error = match &decision["error"] {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    if !error.is_empty() {
        return Err(V1Error::validation(clip(&error, 400)));
    }
    let matched = decision["matched"] == true;
    Ok(Series::new(
        vec![Some(if matched { 1.0 } else { 0.0 })],
        false,
    ))
}

/// Reads a column's value series from its script's `result` on `batch`
/// (Python `_column_series`): an alertcondition column is 1 on bars where
/// the condition fired; a plot column is the named plot, or the first.
fn column_series(
    pin: &ScreenColumnPin,
    result: &ScriptResult,
    batch: &CandleBatch,
) -> Result<Series, V1Error> {
    let provisional = provisional(pin);
    let forming = provisional && batch.candles.last().is_some_and(|bar| !bar.is_final);
    if let Some(name) = &pin.alertcondition {
        let starts: Vec<i64> = batch
            .candles
            .iter()
            .filter(|bar| bar.is_final || provisional)
            .map(|bar| bar.start_ms as i64)
            .collect();
        let events: Vec<(String, i64)> = result
            .alerts
            .iter()
            .map(|event| (event.name.clone(), event.time_ms))
            .collect();
        return Ok(alert_series(&starts, &events, name, forming));
    }
    let plot = match &pin.plot {
        Some(name) => result
            .plots
            .iter()
            .find(|plot| &plot.name == name)
            .ok_or_else(|| V1Error::validation(format!("no plot named {name}")))?,
        None => result
            .plots
            .first()
            .ok_or_else(|| V1Error::validation("the script plots nothing"))?,
    };
    let values: Vec<Option<f64>> = plot.points.iter().map(|point| point.value).collect();
    Ok(plot_series(&values, forming))
}

/// Fails the screens a stopped process left pending or running (Python
/// `Screens.__init__`).
pub async fn fail_interrupted(store: &SqlStore) {
    let Ok(rows) = store.bodies(BodyTable::ScriptJobs, None, Some(TAG)).await else {
        return;
    };
    for row in rows {
        let Ok(mut job) = serde_json::from_str::<ScreenJob>(&row.body) else {
            continue;
        };
        if matches!(job.status.as_str(), "pending" | "running") {
            job.status = "failed".into();
            job.error = Some(RESTARTED.into());
            let _ = store
                .replace_body(
                    BodyTable::ScriptJobs,
                    &job_row(&row.tenant_id, &job),
                    &row.body,
                )
                .await;
        }
    }
}

/// Tests the restart handling, the presets and the column language labels.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripts::{Resolved, catalog::CatalogEntry, tenant};

    /// Reads every preset list.
    #[test]
    fn reads_the_presets() {
        let ids: Vec<&str> = presets()
            .iter()
            .map(|preset| preset.preset_id.as_str())
            .collect();
        assert_eq!(&ids[..2], ["demo-perpetuals", "demo-all"]);
    }

    /// Resolves a catalog entry declaring `language`.
    fn catalog_entry(language: &str) -> CatalogEntry {
        serde_json::from_value(json!({
            "script_id": "builtin:momentum", "kind": "indicator",
            "origin": "builtin", "title": "Momentum", "overlay": false,
            "inputs": {}, "requests": {}, "source_hash": "hash",
            "enabled": true, "listed": "{}", "detail": "{}",
            "language": language,
        }))
        .expect("the catalog entry is complete")
    }

    /// Labels every column's script with the language it runs in: Rust
    /// tenant source and Rust catalog entries are `rust`, Pine versions
    /// `pine` and everything else `python`.
    #[test]
    fn labels_the_language_a_column_runs_in() {
        /// Resolves a tenant version stored as `body`.
        fn tenant_version(body: Value) -> Resolved<'static> {
            Resolved::tenant(tenant::TenantScript {
                text: body.to_string(),
                body,
            })
        }
        assert_eq!(
            language_of(&tenant_version(json!({"language": "rust"}))),
            "rust"
        );
        assert_eq!(
            language_of(&tenant_version(json!({"language": "pine"}))),
            "pine"
        );
        assert_eq!(
            language_of(&tenant_version(json!({"language": "python"}))),
            "python"
        );
        assert_eq!(
            language_of(&tenant_version(json!({"source": "print(1)"}))),
            "python"
        );
        assert_eq!(
            language_of(&Resolved::catalog(&catalog_entry("rust"))),
            "rust"
        );
        assert_eq!(
            language_of(&Resolved::catalog(&catalog_entry("python"))),
            "python"
        );
    }

    /// Fails the screens a stopped process left running.
    #[tokio::test]
    async fn a_restart_fails_unfinished_screens() {
        let store = SqlStore::connect("sqlite://").await.unwrap();
        store.migrate().await.unwrap();
        let job: ScreenJob = serde_json::from_value(json!({
            "job_id": "j1", "status": "running", "created_at_ms": 1,
            "request": {"universe": {"kind": "preset", "preset_id": "x"}},
        }))
        .unwrap();
        store
            .insert_body(BodyTable::ScriptJobs, &job_row("t1", &job))
            .await
            .unwrap();
        fail_interrupted(&store).await;
        let row = store
            .body(BodyTable::ScriptJobs, "t1", "j1")
            .await
            .unwrap()
            .unwrap();
        let stored: ScreenJob = serde_json::from_str(&row.body).unwrap();
        assert_eq!(stored.status, "failed");
        assert_eq!(stored.error.as_deref(), Some(RESTARTED));
    }
}
