// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The scripts API's application layer: a port of the Python service's
//! `scripts/service.py` for catalog scripts.
//!
//! The Rust service owns the routes, validation, tenancy, market data,
//! bundles, result checks and accounting. Built-in and plugin scripts are
//! Python `joseph_script` classes run by the [`python::WorkerPool`]; the
//! worker only executes the bundle the host built. Tenant-authored source
//! scripts and Rust (Wasm) catalog scripts are not served yet.

pub mod accounting;
pub mod activations;
pub mod catalog;
pub mod docker;
pub mod models;
pub mod python;
pub mod scans;
pub mod signals;

use crate::api::{V1, auth::Principal, error::V1Error, snapshot::format_decimal};
use catalog::{Catalog, CatalogEntry, is_catalog_id};
use joseph_contracts::{CandleBatch, Instrument, Timeframe};
use joseph_market_core::{HistoryQuery, Series, calendar};
use models::{ScriptBatchEntry, ScriptBatchRun, ScriptResult, ScriptRun, SeriesRequest};
use python::{WorkerError, WorkerPool, WorkerSettings};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

/// Extra bars a live indicator request fetches (Python `ANCHOR_SLACK`).
const ANCHOR_SLACK: u64 = 250;
/// Most bars one history request returns.
const MAX_LIMIT: u64 = 5_000;
/// Live window anchors kept.
const MAX_ANCHORS: usize = 1_024;
/// Age at which a filter's snapshot is stale, as Python passes it.
const FILTER_STALE_MS: u64 = 60_000;
/// Default history budget of one series (`JOSEPH_MAX_ANCHORED_BARS`).
pub const MAX_BARS: u64 = 50_000;

/// Settings of the scripts host, read from the Python service's variables.
#[derive(Clone, Debug)]
pub struct ScriptsSettings {
    /// Python worker pool.
    pub worker: WorkerSettings,
    /// Seconds between strategy activation passes.
    pub strategy_interval: Duration,
    /// Whether the activation loop runs.
    pub activations_enabled: bool,
    /// Seconds between signal delivery passes.
    pub alert_interval: Duration,
    /// Execution service base URL for forwarded signals.
    pub execution_url: Option<String>,
    /// Service token sent to the Execution service.
    pub service_token: Option<String>,
    /// Whether entry signals of PAPER/SHADOW activations are forwarded.
    pub forward_signals: bool,
    /// History budget of one candle series (`JOSEPH_MAX_ANCHORED_BARS`, at
    /// least 2,000): no run, live window or declared request reads more
    /// bars of a series.
    pub max_bars: u64,
}

/// Key of a live window: instrument, timeframe token and limit.
type AnchorKey = (String, String, u64);

/// Live window anchors and their insertion order.
type Anchors = (HashMap<AnchorKey, u64>, VecDeque<AnchorKey>);

/// Bars of one run, as scripts read them (Python `SourceBars`).
#[derive(Clone, Debug)]
pub struct SourceBars {
    /// Bar records, oldest first.
    pub bars: Vec<Value>,
    /// Bar starts.
    pub starts: std::collections::HashSet<i64>,
    /// Closed bar starts (as text) to their ends.
    pub closes: BTreeMap<String, i64>,
}

/// The scripts application: catalog, worker pool and stores.
pub struct ScriptsHost {
    /// Installed catalog scripts.
    pub catalog: Catalog,
    /// Python workers.
    pool: WorkerPool,
    /// Settings.
    pub settings: ScriptsSettings,
    /// First bar of each live window, by `(instrument, tf, limit)`.
    anchors: Mutex<Anchors>,
    /// Activation and job storage.
    pub store: Option<Arc<joseph_market_store::SqlStore>>,
    /// Scans in progress.
    pub scans: scans::ScanTasks,
}

impl ScriptsHost {
    /// Starts one worker, loads the catalog and returns the host.
    ///
    /// # Errors
    ///
    /// Returns why the Python worker could not start or list its catalog.
    pub async fn start(
        settings: ScriptsSettings,
        store: Option<Arc<joseph_market_store::SqlStore>>,
    ) -> Result<Arc<Self>, WorkerError> {
        let pool = WorkerPool::new(settings.worker.clone());
        let listed = pool.request("catalog", json!({})).await?;
        let catalog: Catalog = serde_json::from_value(listed)
            .map_err(|err| WorkerError::Unavailable(format!("malformed catalog: {err}")))?;
        if let Some(store) = &store {
            scans::fail_interrupted(store).await;
        }
        Ok(Arc::new(Self {
            catalog,
            pool,
            settings,
            anchors: Mutex::default(),
            store,
            scans: scans::ScanTasks::default(),
        }))
    }

    /// Resolves a runnable script (Python `ScriptService.resolve`): catalog
    /// ids from the catalog; tenant source scripts are not served yet.
    pub fn resolve(&self, script_id: &str) -> Result<&CatalogEntry, V1Error> {
        if is_catalog_id(script_id) {
            return self.catalog.get(script_id);
        }
        Err(V1Error::not_found("script not found"))
    }

    /// Runs catalog `entry` on `bundle` (with its kind) in a worker; a
    /// failure is a 422 naming the script.
    pub async fn execute(&self, entry: &CatalogEntry, mut bundle: Value) -> Result<Value, V1Error> {
        bundle["kind"] = json!(entry.kind);
        self.pool
            .request(
                "run",
                json!({"script_id": entry.script_id, "bundle": bundle, "timeout_s": self.settings.worker.timeout.as_secs_f64()}),
            )
            .await
            .map_err(|err| {
                let text = match err {
                    WorkerError::Script(text) => text,
                    other => format!("RuntimeError: {other}"),
                };
                V1Error::validation(format!("{} failed: {text}", entry.script_id))
            })
    }

    /// Fetches the chart candles of `request` (Python `fetch`): a live
    /// indicator request (provisional bar, no range) fetches extra bars and
    /// keeps its window's first bar across refreshes. No request reads more
    /// than the series history budget; a larger `limit` is a 422.
    pub async fn fetch(
        &self,
        v1: &V1,
        request: &ScriptRun,
        tf: Timeframe,
    ) -> Result<CandleBatch, V1Error> {
        let budget = self.settings.max_bars;
        if request.limit > budget {
            return Err(V1Error::validation(format!(
                "limit exceeds the history budget of {budget} bars per series \
                 (JOSEPH_MAX_ANCHORED_BARS)"
            )));
        }
        let live = request.include_open && request.from_ms.is_none() && request.to_ms.is_none();
        let fetched = MAX_LIMIT.min(budget).min(request.limit + ANCHOR_SLACK);
        let mut batch = history(
            v1,
            &request.instrument_id,
            tf,
            request.from_ms,
            request.to_ms,
            if live { fetched } else { request.limit },
        )
        .await?;
        if live {
            self.anchor(&mut batch, request, fetched);
        }
        Ok(batch)
    }

    /// Starts a live window at the bar earlier refreshes started at
    /// (Python `_anchor`).
    fn anchor(&self, batch: &mut CandleBatch, request: &ScriptRun, fetched: u64) {
        if batch.candles.is_empty() {
            return;
        }
        let minimum = request.limit.min(fetched - ANCHOR_SLACK) as usize;
        let key = (
            request.instrument_id.clone(),
            request.tf.clone(),
            request.limit,
        );
        let mut guard = self.anchors.lock().unwrap_or_else(PoisonError::into_inner);
        let (anchors, order) = &mut *guard;
        let starts: Vec<u64> = batch.candles.iter().map(|bar| bar.start_ms).collect();
        let anchor = anchors.get(&key).copied();
        let index = anchor.map_or(0, |anchor| starts.partition_point(|start| *start < anchor));
        let index = if anchor.is_none()
            || index >= starts.len()
            || Some(starts[index]) != anchor
            || starts.len() - index < minimum
        {
            starts.len().saturating_sub(minimum)
        } else {
            index
        };
        if anchors.insert(key.clone(), starts[index]).is_none() {
            order.push_back(key);
        }
        while order.len() > MAX_ANCHORS {
            if let Some(old) = order.pop_front() {
                anchors.remove(&old);
            }
        }
        let first = starts[index];
        batch.candles.drain(..index);
        batch.gaps.retain(|gap| gap.to_ms > first);
    }

    /// Runs a script (Python `ScriptService.run`) on `source` candles, or
    /// fetches them.
    pub async fn run(
        &self,
        v1: &V1,
        script_id: &str,
        request: &ScriptRun,
        tf: Timeframe,
        source: Option<&CandleBatch>,
    ) -> Result<ScriptResult, V1Error> {
        let entry = self.resolve(script_id)?;
        if entry.kind == "library" {
            return Err(V1Error::unsupported(
                "libraries export reusable code; run an importing indicator or strategy",
            ));
        }
        if request.include_open && entry.kind != "indicator" {
            return Err(V1Error::validation(
                "provisional bars are supported only for indicators",
            ));
        }
        let fetched;
        let batch = match source {
            Some(batch) => batch,
            None => {
                fetched = self.fetch(v1, request, tf).await?;
                &fetched
            }
        };
        let prepared = source_bars(batch, request);
        if prepared.bars.is_empty() {
            return Err(V1Error::missing_data(
                "no closed candles are available for this script run",
            ));
        }
        let instrument: Instrument = request
            .instrument_id
            .parse()
            .map_err(|_| V1Error::validation("invalid instrument id"))?;
        let body = instrument_body(v1, &instrument).await?;
        let mut data = json!({"kind": entry.kind, "instrument": body});
        if entry.kind == "filter" {
            let snapshot = v1.snapshots.snapshot(&instrument).await?;
            data["snapshot"] = snapshot.to_contract(v1.clock.now_ms(), FILTER_STALE_MS);
        }
        let mut inputs = entry.defaults();
        inputs.extend(request.inputs.clone());
        let mut extra = Map::new();
        for (alias, mut declared) in entry.series_requests() {
            declared.limit = declared.limit.min(self.settings.max_bars);
            let bars = request_bars(v1, &declared, request, tf, &prepared.bars, &inputs).await?;
            extra.insert(alias, Value::Array(bars));
        }
        if !entry.periods.is_empty() {
            data["periods"] = period_bounds(&instrument, &prepared.bars, &entry.periods)?;
        }
        let object = data.as_object_mut().expect("object");
        object.insert("bars".into(), Value::Array(prepared.bars.clone()));
        object.insert("instrument_id".into(), json!(request.instrument_id));
        object.insert("timeframe".into(), json!(tf));
        object.insert("extra_series".into(), Value::Object(extra));
        object.insert("inputs".into(), Value::Object(inputs));
        object.insert("initial_equity".into(), json!(request.initial_equity));
        object.insert("commission_bps".into(), json!(request.commission_bps));
        object.insert("slippage_bps".into(), json!(request.slippage_bps));
        object.insert("overlay".into(), json!(entry.overlay));
        let result = self.execute(entry, data).await?;
        shape(entry, result, &prepared, request, batch)
    }

    /// Runs the studies of `request` over one fetch (Python `run_batch`):
    /// each study fails on its own.
    pub async fn run_batch(
        &self,
        v1: &V1,
        request: &ScriptBatchRun,
        tf: Timeframe,
    ) -> Result<Vec<ScriptBatchEntry>, V1Error> {
        let shared = request.single(&models::ScriptBatchItem {
            script_id: String::new(),
            version: request.version,
            inputs: Map::new(),
            base_etag: None,
        });
        let source = self.fetch(v1, &shared, tf).await?;
        let runs = request.runs.iter().map(|item| {
            let single = request.single(item);
            let source = &source;
            async move {
                match self
                    .run(v1, &item.script_id, &single, tf, Some(source))
                    .await
                {
                    Ok(result) => {
                        let encoded = serde_json::to_vec(&result).unwrap_or_default();
                        let tag = etag(&encoded);
                        if item.base_etag.as_deref() == Some(tag.as_str()) {
                            return ScriptBatchEntry {
                                script_id: item.script_id.clone(),
                                result: None,
                                error: None,
                                etag: Some(tag),
                                patch: Some(Map::new()),
                            };
                        }
                        ScriptBatchEntry {
                            script_id: item.script_id.clone(),
                            result: Some(result),
                            error: None,
                            etag: Some(tag),
                            patch: None,
                        }
                    }
                    Err(err) => ScriptBatchEntry {
                        script_id: item.script_id.clone(),
                        result: None,
                        error: Some(err.message().chars().take(500).collect()),
                        etag: None,
                        patch: None,
                    },
                }
            }
        });
        Ok(futures_util::future::join_all(runs).await)
    }
}

/// Starts the background jobs of the scripts application of `v1`, if any.
pub fn spawn_background(v1: &Arc<V1>) {
    activations::spawn_loop(v1.clone());
    signals::spawn_delivery(v1.clone());
}

/// Returns `digits` random lowercase hex digits for opaque ids (Python's
/// `uuid4().hex` prefixes).
pub fn ids_hex(digits: usize) -> String {
    let mut text = String::new();
    while text.len() < digits {
        let id = crate::api::ids::uuid7(0);
        text.extend(id.chars().skip(19).filter(char::is_ascii_hexdigit));
    }
    text.truncate(digits);
    text
}

/// Names an encoded result by content: the first 32 hex digits of its
/// SHA-256 (Python `delta.etag`).
pub fn etag(encoded: &[u8]) -> String {
    let digest = Sha256::digest(encoded);
    digest
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Fetches a candle batch of `instrument_id` at `tf`, checking the venue.
pub async fn history(
    v1: &V1,
    instrument_id: &str,
    tf: Timeframe,
    from_ms: Option<u64>,
    to_ms: Option<u64>,
    limit: u64,
) -> Result<CandleBatch, V1Error> {
    let instrument: Instrument = instrument_id
        .parse()
        .map_err(|_| V1Error::validation(format!("invalid instrument id: {instrument_id}")))?;
    v1.check_venue(instrument.venue())?;
    Ok(v1
        .market
        .history(
            Series {
                instrument,
                timeframe: tf,
            },
            HistoryQuery {
                from_ms,
                to_ms,
                limit: Some(limit),
            },
        )
        .await?)
}

/// Returns the contract `Instrument` of `instrument` from the directory.
pub async fn instrument_body(v1: &V1, instrument: &Instrument) -> Result<Value, V1Error> {
    v1.check_venue(instrument.venue())?;
    let listings = v1.instruments.listings(Some(instrument.venue())).await?;
    listings
        .into_iter()
        .find(|listing| &listing.instrument == instrument)
        .map(|listing| listing.body)
        .ok_or_else(|| V1Error::not_found(format!("unknown instrument {instrument}")))
}

/// Converts `value` like Python's `float(Decimal)`: correctly rounded.
fn float(value: rust_decimal::Decimal) -> f64 {
    format_decimal(value).parse().unwrap_or(f64::NAN)
}

/// Converts a candle to the bar record scripts read (Python `bar_record`).
pub fn bar_record(bar: &joseph_contracts::Candle) -> Value {
    json!({
        "time_ms": bar.start_ms,
        "end_ms": bar.end_ms,
        "is_final": bar.is_final,
        "open": float(bar.open),
        "high": float(bar.high),
        "low": float(bar.low),
        "close": float(bar.close),
        "volume": float(bar.base_volume),
        "quote_turnover": bar.quote_turnover.map(float),
        "trade_count": bar.trade_count,
        "taker_buy_volume": bar.taker_buy_base_volume.map(float),
        "taker_buy_method": bar.taker_buy_method,
    })
}

/// Selects and converts the candles a run reads (Python `source_bars`):
/// closed bars (and the provisional one when requested) that end by
/// `to_ms`.
pub fn source_bars(batch: &CandleBatch, request: &ScriptRun) -> SourceBars {
    let bars: Vec<Value> = batch
        .candles
        .iter()
        .filter(|bar| {
            (bar.is_final || request.include_open)
                && request.to_ms.is_none_or(|to| bar.end_ms <= to)
        })
        .map(bar_record)
        .collect();
    let time = |bar: &Value| bar["time_ms"].as_i64().unwrap_or_default();
    SourceBars {
        starts: bars.iter().map(time).collect(),
        closes: bars
            .iter()
            .filter(|bar| bar["is_final"] == true)
            .map(|bar| {
                (
                    time(bar).to_string(),
                    bar["end_ms"].as_i64().unwrap_or_default(),
                )
            })
            .collect(),
        bars,
    }
}

/// Returns the nominal length of `tf` in milliseconds (the longest month
/// for `1M`), as Python's `duration_ms` orders timeframes.
pub fn duration_ms(tf: Timeframe) -> u64 {
    const MINUTE: u64 = 60_000;
    match tf {
        Timeframe::Minute => MINUTE,
        Timeframe::ThreeMinutes => 3 * MINUTE,
        Timeframe::FiveMinutes => 5 * MINUTE,
        Timeframe::FifteenMinutes => 15 * MINUTE,
        Timeframe::ThirtyMinutes => 30 * MINUTE,
        Timeframe::Hour => 60 * MINUTE,
        Timeframe::TwoHours => 120 * MINUTE,
        Timeframe::FourHours => 240 * MINUTE,
        Timeframe::SixHours => 360 * MINUTE,
        Timeframe::EightHours => 480 * MINUTE,
        Timeframe::TwelveHours => 720 * MINUTE,
        Timeframe::Day => 1_440 * MINUTE,
        Timeframe::Week => 7 * 1_440 * MINUTE,
        Timeframe::Month => 31 * 1_440 * MINUTE,
    }
}

/// Picks the lower timeframe of an `auto` intrabar request (Python
/// `auto_intrabar_tf`).
fn auto_intrabar_tf(chart: Timeframe) -> Option<Timeframe> {
    if chart == Timeframe::Minute {
        None
    } else if duration_ms(chart) < duration_ms(Timeframe::Day) {
        Some(Timeframe::Minute)
    } else if chart == Timeframe::Day {
        Some(Timeframe::FiveMinutes)
    } else {
        Some(Timeframe::Hour)
    }
}

/// Picks the period of an ordinary `auto` request (Python `auto_period_tf`).
fn auto_period_tf(chart: Timeframe) -> Option<Timeframe> {
    [Timeframe::Day, Timeframe::Week, Timeframe::Month]
        .into_iter()
        .find(|period| duration_ms(chart) < duration_ms(*period))
}

/// Resolves the timeframe a declared request reads (Python `request_tf`).
pub fn request_tf(
    declared: &SeriesRequest,
    chart: Timeframe,
    inputs: &Map<String, Value>,
) -> Result<Option<Timeframe>, V1Error> {
    let mut chosen = Value::String(declared.tf.clone());
    if !declared.tf_input.is_empty() {
        let value = inputs
            .get(&declared.tf_input)
            .cloned()
            .unwrap_or_else(|| json!("auto"));
        chosen = if value == json!("") || value.is_null() {
            json!("auto")
        } else {
            value
        };
    }
    if chosen == "auto" {
        return Ok(if declared.intrabars {
            auto_intrabar_tf(chart)
        } else {
            auto_period_tf(chart)
        });
    }
    let field = if declared.tf_input.is_empty() {
        "tf"
    } else {
        declared.tf_input.as_str()
    };
    let resolved: Timeframe = serde_json::from_value(chosen)
        .map_err(|_| V1Error::validation(format!("{field} is not a supported resolution")))?;
    if declared.intrabars && duration_ms(resolved) >= duration_ms(chart) {
        return Ok(None);
    }
    Ok(Some(resolved))
}

/// Fetches the closed bars of one declared request (Python
/// `_request_bars`).
async fn request_bars(
    v1: &V1,
    declared: &SeriesRequest,
    request: &ScriptRun,
    chart: Timeframe,
    bars: &[Value],
    inputs: &Map<String, Value>,
) -> Result<Vec<Value>, V1Error> {
    let Some(tf) = request_tf(declared, chart, inputs)? else {
        return Ok(Vec::new());
    };
    let mut from_ms = None;
    let skip = !declared.unless.is_empty()
        && (declared.unless_input.is_empty()
            || inputs.get(&declared.unless_input) == Some(&Value::Bool(true)));
    if declared.intrabars {
        let needed = bars.iter().find(|bar| {
            request
                .window_from_ms
                .is_none_or(|window| bar["end_ms"].as_u64().unwrap_or_default() > window)
                && (!skip || bar[declared.unless.as_str()].is_null())
        });
        let Some(first) = needed else {
            return Ok(Vec::new());
        };
        from_ms = first["time_ms"].as_u64();
    }
    let to_ms = bars.last().and_then(|bar| bar["end_ms"].as_u64());
    let instrument = declared
        .instrument_id
        .as_deref()
        .unwrap_or(&request.instrument_id);
    let batch = history(v1, instrument, tf, from_ms, to_ms, declared.limit).await?;
    Ok(batch
        .candles
        .iter()
        .filter(|bar| bar.is_final)
        .map(bar_record)
        .collect())
}

/// Computes the `[start, next start]` calendar period around every bar
/// (Python `period_bounds`).
pub fn period_bounds(
    instrument: &Instrument,
    bars: &[Value],
    periods: &[String],
) -> Result<Value, V1Error> {
    let cal = calendar::for_instrument(instrument);
    let mut table = Map::new();
    for name in periods {
        let tf: Timeframe = serde_json::from_value(json!(name))
            .map_err(|_| V1Error::validation(format!("unsupported period {name}")))?;
        let outside = || V1Error::validation("time is outside the instrument's calendar");
        let mut following: HashMap<u64, u64> = HashMap::new();
        let mut rows = Vec::with_capacity(bars.len());
        for bar in bars {
            let time = bar["time_ms"].as_u64().unwrap_or_default();
            let start = match cal {
                Some(cal) => cal.floor(tf, time),
                None => tf.floor(time),
            }
            .ok_or_else(outside)?;
            let next = match following.get(&start) {
                Some(next) => *next,
                None => {
                    let next = match cal {
                        Some(cal) => cal.shift(tf, start, 1),
                        None => tf.shift(start, 1),
                    }
                    .ok_or_else(outside)?;
                    following.insert(start, next);
                    next
                }
            };
            rows.push(json!([start, next]));
        }
        table.insert(name.clone(), Value::Array(rows));
    }
    Ok(Value::Object(table))
}

/// Checks a worker `result` and shapes it into a validated result (Python
/// `ScriptService.run`, after execution).
fn shape(
    entry: &CatalogEntry,
    mut result: Value,
    prepared: &SourceBars,
    request: &ScriptRun,
    batch: &CandleBatch,
) -> Result<ScriptResult, V1Error> {
    let nonempty = |key: &str| {
        result[key]
            .as_array()
            .is_some_and(|items| !items.is_empty())
    };
    if entry.kind != "strategy" && (nonempty("fills") || nonempty("orders")) {
        return Err(V1Error::validation(
            "only strategies can publish simulated fills",
        ));
    }
    let outside = |key: &str| {
        result[key].as_array().is_some_and(|events| {
            events.iter().any(|event| {
                event["time_ms"]
                    .as_i64()
                    .is_none_or(|time| !prepared.starts.contains(&time))
            })
        })
    };
    if outside("alerts") || outside("fills") || outside("orders") {
        return Err(V1Error::validation(
            "script events must reference actual evaluated source bars",
        ));
    }
    let Some(object) = result.as_object_mut() else {
        return Err(contract_error());
    };
    for (key, value) in [
        ("script_id", json!(entry.script_id)),
        ("version", json!(0)),
        ("kind", json!(entry.kind)),
        ("source_hash", json!(entry.source_hash)),
        ("instrument_id", json!(request.instrument_id)),
        ("tf", json!(request.tf)),
        ("bars_count", json!(prepared.bars.len())),
        ("bar_closes", json!(prepared.closes)),
        ("feed_state", json!(batch.feed_state)),
        ("data_source", json!(batch.source.to_string())),
        ("complete", json!(batch.complete)),
        ("overlay", json!(entry.overlay)),
    ] {
        object.insert(key.into(), value);
    }
    let output: ScriptResult = serde_json::from_value(result).map_err(|_| contract_error())?;
    if !output.check() {
        return Err(contract_error());
    }
    accounting::reconcile(output, &prepared.bars, request)
}

/// The error of a worker result that breaks the result contract.
fn contract_error() -> V1Error {
    V1Error::validation("script output does not match the plot/simulation contract")
}

/// Returns `principal`'s permission to author (Python `require_write`).
pub fn require_write(principal: &Principal) -> Result<(), V1Error> {
    if !principal.scopes.is_empty() && !principal.scopes.contains("strategy:write") {
        return Err(V1Error::forbidden("strategy:write scope required"));
    }
    Ok(())
}
