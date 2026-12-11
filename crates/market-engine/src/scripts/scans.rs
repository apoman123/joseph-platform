// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Filter scans: a port of the scan half of the Python service's
//! `scripts/jobs.py`. A scan selects instruments of one market, loads each
//! one's snapshot (and the order book, open interest, funding or history
//! its filters need), runs every filter over batches of 25 in the Python
//! worker and records matches, exclusions, missing data and errors in the
//! Python service's `python_script_jobs` table.

use super::{
    Resolved, ScriptsHost, bar_record,
    catalog::check_inputs,
    history, ids_hex,
    models::{check_inputs_size, parse_body, parse_tf, valid_script_ref},
    require_write,
};
use crate::api::{V1, auth::Principal, error::V1Error, orderbook_contract};
use joseph_contracts::{Instrument, MarketType, Timeframe, Venue};
use joseph_market_store::{BodyRow, BodyStore, BodyTable};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, PoisonError},
};
use tokio::task::AbortHandle;

/// Instruments evaluated per batch.
const BATCH: usize = 25;
/// Order-book depth a filter reads.
const BOOK_DEPTH: usize = 100;
/// Scans that may run at once. The cap counts this process's scan tasks
/// and needs no storage: a scan runs only in the process that accepted it,
/// and a restart fails every scan still pending or running
/// ([`fail_interrupted`]), so none outlives the count.
const MAX_RUNNING: usize = 4;
/// Snapshot age at which a filter's snapshot is stale.
const STALE_MS: u64 = 60_000;

/// Running scan tasks by job id: a slot is reserved before the job is
/// stored and holds the task's abort handle once it runs.
#[derive(Default)]
pub struct ScanTasks(Mutex<HashMap<String, Option<AbortHandle>>>);

impl ScanTasks {
    /// Locks the task map.
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Option<AbortHandle>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reserves the slot of `job_id`, or refuses a fifth running scan.
    fn reserve(&self, job_id: &str) -> Result<(), V1Error> {
        let mut tasks = self.lock();
        if tasks.len() >= MAX_RUNNING {
            return Err(V1Error::conflict(
                "four scans are already running; wait or cancel one",
            ));
        }
        tasks.insert(job_id.to_owned(), None);
        Ok(())
    }
}

/// Frees a scan's slot when its task ends, panics or is aborted.
struct Slot {
    /// Services holding the task map.
    v1: Arc<V1>,
    /// Job id.
    job_id: String,
}

impl Drop for Slot {
    /// Removes the slot.
    fn drop(&mut self) {
        if let Some(host) = self.v1.scripts.as_ref() {
            host.scans.lock().remove(&self.job_id);
        }
    }
}

/// One further filter of a scan (Python `ScanCondition`).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScanCondition {
    /// Filter reference.
    pub script_id: String,
    /// Tenant version; ignored for catalog filters.
    #[serde(default)]
    pub version: Option<i64>,
    /// Input overrides.
    #[serde(default)]
    pub inputs: Map<String, Value>,
}

/// Default instrument bound.
fn default_max() -> i64 {
    100
}

/// Default scan timeframe.
fn daily() -> String {
    "1d".into()
}

/// Default order.
fn by_symbol() -> String {
    "symbol".into()
}

/// A scan request (Python `ScanInput`).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScanInput {
    /// Path filter version.
    #[serde(default)]
    pub version: Option<i64>,
    /// Venue to scan.
    #[serde(default)]
    pub venue: Option<String>,
    /// Market type.
    #[serde(default)]
    pub market_type: Option<String>,
    /// Symbol or name search.
    #[serde(default)]
    pub query: String,
    /// Instruments evaluated, 1 to 10,000.
    #[serde(default = "default_max")]
    pub max_symbols: i64,
    /// Closed bars per instrument, 0 to 500.
    #[serde(default)]
    pub history_bars: i64,
    /// Timeframe of the history.
    #[serde(default = "daily")]
    pub tf: String,
    /// Path filter input overrides.
    #[serde(default)]
    pub inputs: Map<String, Value>,
    /// Further filters (AND), at most 10.
    #[serde(default)]
    pub conditions: Vec<ScanCondition>,
    /// Extra data to load.
    #[serde(default)]
    pub metrics: Vec<String>,
    /// `symbol` or `turnover`.
    #[serde(default = "by_symbol")]
    pub order_by: String,
}

/// A filter pinned by a scan (Python `ScanConditionPin`).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ScanConditionPin {
    /// Filter id.
    pub script_id: String,
    /// 0 for catalog filters.
    pub version: i64,
    /// Exact source identity.
    pub source_hash: String,
    /// Display name.
    pub title: String,
    /// Effective inputs.
    #[serde(default)]
    pub inputs: Map<String, Value>,
}

/// A persisted scan (Python `ScanJob`), in the model's field order.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ScanJob {
    /// Opaque id.
    pub job_id: String,
    /// First filter.
    pub script_id: String,
    /// First filter's version.
    pub version: i64,
    /// `pending`, `running`, `complete`, `failed` or `cancelled`.
    pub status: String,
    /// Submission time.
    pub created_at_ms: i64,
    /// Instruments selected.
    #[serde(default)]
    pub total: i64,
    /// Instruments evaluated or unavailable so far.
    #[serde(default)]
    pub scanned: i64,
    /// Matching instruments with their snapshots.
    #[serde(default)]
    pub matches: Vec<Map<String, Value>>,
    /// Per-instrument filter failures.
    #[serde(default)]
    pub errors: Vec<Map<String, Value>>,
    /// Job-level error.
    #[serde(default)]
    pub error: Option<String>,
    /// First filter's source identity.
    pub source_hash: String,
    /// Eligible instruments before the bound.
    #[serde(default)]
    pub universe_count: i64,
    /// Every pinned filter.
    #[serde(default)]
    pub conditions: Vec<ScanConditionPin>,
    /// Instruments without the data a filter needs.
    #[serde(default)]
    pub unavailable: Vec<Map<String, Value>>,
}

impl ScanJob {
    /// Returns the stored row of this job for `tenant_id`.
    fn row(&self, tenant_id: &str) -> BodyRow {
        BodyRow {
            tenant_id: tenant_id.to_owned(),
            id: self.job_id.clone(),
            tag: "scan".into(),
            body: serde_json::to_string(self).unwrap_or_default(),
        }
    }
}

/// Returns an `{instrument_id, error}` record.
fn failure(instrument_id: &str, error: &str) -> Map<String, Value> {
    let mut row = Map::new();
    row.insert("instrument_id".into(), json!(instrument_id));
    row.insert("error".into(), json!(error));
    row
}

/// Validates the Python `ScanInput` field constraints; returns the timeframe.
fn validate(request: &ScanInput) -> Result<Timeframe, V1Error> {
    let invalid = |field: &str, message: &str| {
        Err(V1Error::validation("The request is invalid.").with_field(field, message))
    };
    if request.version.is_some_and(|version| version < 1) {
        return invalid("body.version", "Input should be greater than or equal to 1");
    }
    if request
        .venue
        .as_ref()
        .is_some_and(|venue| venue.parse::<Venue>().is_err())
    {
        return invalid("body.venue", "Input should be a supported venue");
    }
    if request
        .market_type
        .as_ref()
        .is_some_and(|market| market.parse::<MarketType>().is_err())
    {
        return invalid(
            "body.market_type",
            "Input should be a supported market type",
        );
    }
    if request.query.chars().count() > 120 {
        return invalid("body.query", "String should have at most 120 characters");
    }
    if !(1..=10_000).contains(&request.max_symbols) {
        return invalid("body.max_symbols", "Input should be between 1 and 10000");
    }
    if !(0..=500).contains(&request.history_bars) {
        return invalid("body.history_bars", "Input should be between 0 and 500");
    }
    if request.conditions.len() > 10 {
        return invalid("body.conditions", "List should have at most 10 items");
    }
    for condition in &request.conditions {
        if !valid_script_ref(&condition.script_id) {
            return invalid("body.conditions.script_id", "String should match pattern");
        }
        check_inputs_size(&condition.inputs)?;
    }
    if request.metrics.len() > 3
        || !request
            .metrics
            .iter()
            .all(|metric| ["order_book", "open_interest", "funding"].contains(&metric.as_str()))
    {
        return invalid(
            "body.metrics",
            "Input should be 'order_book', 'open_interest' or 'funding'",
        );
    }
    if !["symbol", "turnover"].contains(&request.order_by.as_str()) {
        return invalid("body.order_by", "Input should be 'symbol' or 'turnover'");
    }
    check_inputs_size(&request.inputs)?;
    parse_tf(&request.tf, "body.tf")
}

/// A resolved filter with its effective inputs.
struct Filter<'a> {
    /// Resolved filter.
    entry: Resolved<'a>,
    /// Defaults plus overrides.
    inputs: Map<String, Value>,
}

/// Resolves the filters of a scan (Python `_resolve_filters`).
async fn resolve_filters<'a>(
    host: &'a ScriptsHost,
    tenant_id: &str,
    script_id: Option<&str>,
    request: &ScanInput,
) -> Result<Vec<Filter<'a>>, V1Error> {
    let mut conditions = request.conditions.clone();
    if let Some(script_id) = script_id {
        conditions.insert(
            0,
            ScanCondition {
                script_id: script_id.to_owned(),
                version: request.version,
                inputs: request.inputs.clone(),
            },
        );
    } else if request.version.is_some() || !request.inputs.is_empty() {
        return Err(V1Error::validation(
            "version and inputs belong to a path filter; put them in conditions",
        ));
    }
    if conditions.is_empty() {
        return Err(V1Error::validation("add at least one filter"));
    }
    let mut filters = Vec::with_capacity(conditions.len());
    for condition in &conditions {
        let entry = host
            .resolve(tenant_id, &condition.script_id, condition.version)
            .await?;
        if entry.kind != "filter" {
            return Err(V1Error::validation(format!(
                "{} is not a Filter script",
                condition.script_id
            )));
        }
        if !host.runnable(&entry) {
            return Err(V1Error::unsupported(
                "scanning a tenant Filter script requires the enabled Docker runtime; built-in \
                 filters run without it",
            ));
        }
        // Tenant scripts check their inputs with ctx.input at run time.
        if let Some(catalog) = entry.entry() {
            check_inputs(catalog, &condition.inputs)?;
        }
        let mut inputs = entry.defaults.clone();
        inputs.extend(condition.inputs.clone());
        inputs
            .values_mut()
            .for_each(super::models::normalize_numbers);
        filters.push(Filter { entry, inputs });
    }
    Ok(filters)
}

/// Returns the scan store of `host`.
fn store(host: &ScriptsHost) -> Result<&Arc<joseph_market_store::SqlStore>, V1Error> {
    super::activations::store(host)
}

/// Submits a scan of `principal` (Python `submit_scan`) and starts it.
pub async fn submit(
    v1: &Arc<V1>,
    principal: &Principal,
    script_id: Option<&str>,
    body: &[u8],
) -> Result<ScanJob, V1Error> {
    let host = crate::api::scripts::host(v1)?;
    let request: ScanInput = parse_body(body)?;
    let tf = validate(&request)?;
    require_write(principal)?;
    let filters = resolve_filters(host, &principal.tenant_id, script_id, &request).await?;
    let job_id = ids_hex(32);
    host.scans.reserve(&job_id)?;
    let slot = Slot {
        v1: v1.clone(),
        job_id: job_id.clone(),
    };
    let pins: Vec<ScanConditionPin> = filters
        .iter()
        .map(|filter| ScanConditionPin {
            script_id: filter.entry.script_id.clone(),
            version: filter.entry.version,
            source_hash: filter.entry.source_hash.clone(),
            title: filter.entry.name.clone(),
            inputs: filter.inputs.clone(),
        })
        .collect();
    let job = ScanJob {
        job_id,
        script_id: pins[0].script_id.clone(),
        version: pins[0].version,
        status: "pending".into(),
        created_at_ms: v1.clock.now_ms() as i64,
        total: 0,
        scanned: 0,
        matches: Vec::new(),
        errors: Vec::new(),
        error: None,
        source_hash: pins[0].source_hash.clone(),
        universe_count: 0,
        conditions: pins,
        unavailable: Vec::new(),
    };
    store(host)?
        .insert_body(BodyTable::ScriptJobs, &job.row(&principal.tenant_id))
        .await
        .map_err(super::activations::internal)?;
    let task = tokio::spawn({
        let v1 = v1.clone();
        let job = job.clone();
        let tenant = principal.tenant_id.clone();
        async move {
            let _slot = slot;
            run(&v1, &tenant, job, &request, tf).await;
        }
    });
    // The slot is gone when the task already ended.
    if let Some(handle) = host.scans.lock().get_mut(&job.job_id) {
        *handle = Some(task.abort_handle());
    }
    Ok(job)
}

/// Reads scan `job_id` of `tenant_id` and its exact stored text.
async fn read(
    host: &ScriptsHost,
    tenant_id: &str,
    job_id: &str,
) -> Result<(ScanJob, String), V1Error> {
    let row = store(host)?
        .body(BodyTable::ScriptJobs, tenant_id, job_id)
        .await
        .map_err(super::activations::internal)?
        .filter(|row| row.tag == "scan")
        .ok_or_else(|| V1Error::not_found("owned script job not found"))?;
    let job = serde_json::from_str(&row.body).map_err(super::activations::internal)?;
    Ok((job, row.body))
}

/// Returns scan `job_id` of `principal`.
pub async fn get(
    host: &ScriptsHost,
    principal: &Principal,
    job_id: &str,
) -> Result<ScanJob, V1Error> {
    Ok(read(host, &principal.tenant_id, job_id).await?.0)
}

/// Cancels scan `job_id` of `principal` (Python `cancel_scan`).
pub async fn cancel(
    host: &ScriptsHost,
    principal: &Principal,
    job_id: &str,
) -> Result<ScanJob, V1Error> {
    require_write(principal)?;
    read(host, &principal.tenant_id, job_id).await?;
    // Stop the task first, so it cannot write progress over the cancellation.
    if let Some(Some(task)) = host.scans.lock().remove(job_id) {
        task.abort();
    }
    loop {
        let (mut job, text) = read(host, &principal.tenant_id, job_id).await?;
        if !matches!(job.status.as_str(), "pending" | "running") {
            return Ok(job);
        }
        job.status = "cancelled".into();
        if store(host)?
            .replace_body(BodyTable::ScriptJobs, &job.row(&principal.tenant_id), &text)
            .await
            .map_err(super::activations::internal)?
        {
            return Ok(job);
        }
    }
}

/// Stores `job` over `previous`; false when the row changed (cancelled).
async fn replace(host: &ScriptsHost, tenant_id: &str, job: &ScanJob, previous: &ScanJob) -> bool {
    let Ok(store) = store(host) else {
        return false;
    };
    let previous = serde_json::to_string(previous).unwrap_or_default();
    store
        .replace_body(BodyTable::ScriptJobs, &job.row(tenant_id), &previous)
        .await
        .unwrap_or(false)
}

/// Runs a submitted scan to completion (Python `_scan`).
async fn run(v1: &V1, tenant_id: &str, mut job: ScanJob, request: &ScanInput, tf: Timeframe) {
    let Some(host) = v1.scripts.as_ref() else {
        return;
    };
    let mut previous = job.clone();
    let outcome: Result<(), V1Error> = async {
        let mut filters: Vec<(Resolved<'_>, Map<String, Value>)> = Vec::new();
        for pin in &job.conditions {
            let pinned = (pin.version != 0).then_some(pin.version);
            let entry = host.resolve(tenant_id, &pin.script_id, pinned).await?;
            filters.push((entry, pin.inputs.clone()));
        }
        let mut metrics: HashSet<String> = request.metrics.iter().cloned().collect();
        for (entry, _) in &filters {
            metrics.extend(entry.metrics.iter().cloned());
        }
        let (rows, universe_count) = universe(v1, request).await?;
        job.universe_count = universe_count as i64;
        job.total = rows.len() as i64;
        job.status = "running".into();
        if !replace(host, tenant_id, &job, &previous).await {
            return Ok(());
        }
        for group in rows.chunks(BATCH) {
            previous = job.clone();
            let scope = Scope {
                tenant_id,
                request,
                tf,
                filters: &filters,
                metrics: &metrics,
            };
            scan_batch(v1, host, &mut job, &scope, group).await?;
            job.scanned += group.len() as i64;
            if !replace(host, tenant_id, &job, &previous).await {
                return Ok(());
            }
        }
        previous = job.clone();
        job.status = "complete".into();
        replace(host, tenant_id, &job, &previous).await;
        Ok(())
    }
    .await;
    if let Err(err) = outcome
        && let Ok((persisted, _)) = read(host, tenant_id, &job.job_id).await
        && !matches!(persisted.status.as_str(), "cancelled" | "complete")
    {
        job.status = "failed".into();
        job.error = Some(err.message().chars().take(400).collect());
        replace(host, tenant_id, &job, &persisted).await;
    }
}

/// Selects the instruments of a scan (Python `_universe`): the venue's
/// listings of the market type matching the query, sorted by id (or by
/// 24h turnover), bounded by `max_symbols`. Returns them and the eligible
/// count.
async fn universe(
    v1: &V1,
    request: &ScanInput,
) -> Result<(Vec<crate::api::instruments::Listing>, usize), V1Error> {
    let venue = request
        .venue
        .as_ref()
        .and_then(|venue| venue.parse::<Venue>().ok());
    if let Some(venue) = venue {
        v1.check_venue(venue)?;
    }
    let market_type = request
        .market_type
        .as_ref()
        .and_then(|market| market.parse::<MarketType>().ok());
    let needle = request.query.trim().to_lowercase();
    let mut rows: Vec<_> = v1
        .instruments
        .listings(venue)
        .await?
        .into_iter()
        .filter(|row| v1.venue_enabled(row.instrument.venue()))
        .filter(|row| market_type.is_none_or(|market| row.instrument.market_type() == market))
        .filter(|row| {
            needle.is_empty()
                || [
                    row.instrument.to_string(),
                    row.name.clone().unwrap_or_default(),
                    row.local_name.clone().unwrap_or_default(),
                ]
                .join(" ")
                .to_lowercase()
                .contains(&needle)
        })
        .collect();
    rows.sort_by_key(|row| row.instrument.to_string());
    if request.order_by == "turnover" {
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
    rows.truncate(usize::try_from(request.max_symbols).unwrap_or(usize::MAX));
    Ok((rows, count))
}

/// Loads one instrument's worker record (Python `_candidate`).
async fn candidate(
    v1: &V1,
    row: &crate::api::instruments::Listing,
    snapshot: &crate::api::snapshot::MarketSnapshot,
    request: &ScanInput,
    tf: Timeframe,
    metrics: &HashSet<String>,
) -> Result<Value, V1Error> {
    let instrument: &Instrument = &row.instrument;
    let now = v1.clock.now_ms();
    let mut contract = snapshot.to_contract(now, STALE_MS);
    contract["evaluated_at_ms"] = json!(now);
    if metrics.contains("order_book") {
        contract["order_book"] = orderbook_contract(v1, instrument, BOOK_DEPTH)
            .await
            .unwrap_or(Value::Null);
    }
    // Python loads a derivative's missing open interest and funding from
    // the venue's own endpoints; the Rust snapshot ports carry them when
    // the venue publishes them, and the Rust venues have no such endpoints
    // yet, so nothing more is loaded here.
    let mut bars = Vec::new();
    if request.history_bars > 0 {
        let batch = history(
            v1,
            &instrument.to_string(),
            tf,
            None,
            None,
            request.history_bars as u64,
        )
        .await?;
        bars = batch
            .candles
            .iter()
            .filter(|bar| bar.is_final)
            .map(bar_record)
            .collect();
        if bars.is_empty() {
            return Err(V1Error::missing_data("no closed history for this filter"));
        }
    }
    Ok(json!({
        "instrument_id": instrument.to_string(),
        "instrument": row.body,
        "snapshot": contract,
        "bars": bars,
    }))
}

/// What every batch of one scan shares.
struct Scope<'a> {
    /// Owner.
    tenant_id: &'a str,
    /// Scan request.
    request: &'a ScanInput,
    /// History timeframe.
    tf: Timeframe,
    /// Filters with their effective inputs.
    filters: &'a [(Resolved<'a>, Map<String, Value>)],
    /// Data loaded beyond the snapshot.
    metrics: &'a HashSet<String>,
}

/// Scans one batch of instruments (Python `_scan_batch` and `_decide`).
async fn scan_batch(
    v1: &V1,
    host: &ScriptsHost,
    job: &mut ScanJob,
    scope: &Scope<'_>,
    group: &[crate::api::instruments::Listing],
) -> Result<(), V1Error> {
    let (request, tf, filters, metrics) = (scope.request, scope.tf, scope.filters, scope.metrics);
    let mut symbols = Vec::new();
    for row in group {
        let key = row.instrument.to_string();
        let snapshot = match v1.snapshots.snapshot(&row.instrument).await {
            Ok(snapshot) => snapshot,
            Err(_) => {
                job.unavailable.push(failure(&key, "quote unavailable"));
                continue;
            }
        };
        match candidate(v1, row, &snapshot, request, tf, metrics).await {
            Ok(record) => symbols.push(record),
            Err(err) => job.unavailable.push(failure(&key, err.message())),
        }
    }
    if symbols.is_empty() {
        return Ok(());
    }
    let mut outcome: HashMap<String, (&'static str, String)> = symbols
        .iter()
        .map(|row| {
            (
                row["instrument_id"].as_str().unwrap_or_default().to_owned(),
                ("match", String::new()),
            )
        })
        .collect();
    for (entry, inputs) in filters {
        let pending: Vec<&Value> = symbols
            .iter()
            .filter(|row| {
                matches!(
                    outcome[row["instrument_id"].as_str().unwrap_or_default()].0,
                    "match" | "unavailable"
                )
            })
            .collect();
        if pending.is_empty() {
            break;
        }
        let bundle = json!({"symbols": pending, "inputs": inputs, "timeframe": tf});
        let output = if super::pine::is_pine(entry) {
            super::pine::execute(host, v1, scope.tenant_id, entry, bundle).await?
        } else {
            host.execute(scope.tenant_id, entry, bundle, false).await?
        };
        let mut expected: HashSet<String> = pending
            .iter()
            .filter_map(|row| row["instrument_id"].as_str().map(str::to_owned))
            .collect();
        for decision in output["results"].as_array().into_iter().flatten() {
            let key = decision["instrument_id"].as_str().unwrap_or_default();
            if !expected.remove(key) || !decision["matched"].is_boolean() {
                return Err(V1Error::validation(
                    "filter output does not match the requested universe",
                ));
            }
            let message: String = decision["error"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .take(400)
                .collect();
            let state = outcome.get_mut(key).expect("expected symbol");
            if decision["unavailable"] == true {
                let reason = format!("{}: {message}", entry.name);
                state.1 = if state.1.is_empty() {
                    reason
                } else {
                    format!("{}; {reason}", state.1)
                };
                state.0 = "unavailable";
            } else if !message.is_empty() {
                *state = ("error", format!("{}: {message}", entry.name));
            } else if decision["matched"] == false {
                *state = ("excluded", String::new());
            }
        }
        if !expected.is_empty() {
            return Err(V1Error::validation(
                "filter output omitted requested symbols",
            ));
        }
    }
    for record in &symbols {
        let key = record["instrument_id"].as_str().unwrap_or_default();
        let (state, message) = &outcome[key];
        match *state {
            "match" => {
                let mut snapshot = record["snapshot"].as_object().cloned().unwrap_or_default();
                snapshot.remove("order_book");
                snapshot.remove("evaluated_at_ms");
                let mut row = Map::new();
                row.insert("instrument_id".into(), json!(key));
                row.insert("snapshot".into(), Value::Object(snapshot));
                job.matches.push(row);
            }
            "unavailable" => job.unavailable.push(failure(key, message)),
            "error" => job.errors.push(failure(key, message)),
            _ => {}
        }
    }
    Ok(())
}

/// Marks scans that were pending or running when the service stopped as
/// failed (Python `ScriptJobs.__init__`).
pub async fn fail_interrupted(store: &joseph_market_store::SqlStore) {
    let Ok(rows) = store
        .bodies(BodyTable::ScriptJobs, None, Some("scan"))
        .await
    else {
        return;
    };
    for row in rows {
        let Ok(mut job) = serde_json::from_str::<ScanJob>(&row.body) else {
            continue;
        };
        if matches!(job.status.as_str(), "pending" | "running") {
            job.status = "failed".into();
            job.error =
                Some("server restarted before this scan completed; submit a new scan".into());
            let _ = store
                .replace_body(BodyTable::ScriptJobs, &job.row(&row.tenant_id), &row.body)
                .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Refuses a fifth running scan; a new process starts from zero.
    #[test]
    fn the_scan_cap_counts_this_process_only() {
        let tasks = ScanTasks::default();
        for index in 0..MAX_RUNNING {
            tasks.reserve(&format!("job-{index}")).unwrap();
        }
        let refused = tasks.reserve("job-5").unwrap_err();
        assert_eq!(refused.status(), axum::http::StatusCode::CONFLICT);
        assert!(refused.message().contains("four scans"));
        let restarted = ScanTasks::default();
        assert!(restarted.reserve("job-5").is_ok());
    }

    /// Fails the scans a stopped process left pending or running.
    #[tokio::test]
    async fn a_restart_fails_interrupted_scans() {
        let store = joseph_market_store::SqlStore::connect("sqlite://")
            .await
            .unwrap();
        store.migrate().await.unwrap();
        let job: ScanJob = serde_json::from_value(json!({
            "job_id": "j1", "script_id": "builtin:price", "version": 0,
            "status": "running", "created_at_ms": 1, "source_hash": "h",
        }))
        .unwrap();
        store
            .insert_body(BodyTable::ScriptJobs, &job.row("t1"))
            .await
            .unwrap();
        fail_interrupted(&store).await;
        let row = store
            .body(BodyTable::ScriptJobs, "t1", "j1")
            .await
            .unwrap()
            .unwrap();
        let stored: ScanJob = serde_json::from_str(&row.body).unwrap();
        assert_eq!(stored.status, "failed");
    }
}
