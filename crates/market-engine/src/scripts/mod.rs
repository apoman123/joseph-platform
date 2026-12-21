// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The scripts API's application layer: a port of the Python service's
//! `scripts/service.py`.
//!
//! The Rust service owns the routes, validation, tenancy, market data,
//! bundles, result checks and accounting. A script runs in one of three
//! ways:
//!
//! - built-in and plugin scripts are Python `joseph_script` classes run by
//!   the [`python::WorkerPool`]; the worker only executes the bundle the
//!   host built;
//! - Wasm catalog scripts are Rust scripts run by `joseph-script-runner`
//!   ([`wasm`]);
//! - tenant scripts ([`tenant`]) are Python source run only in single-use
//!   Docker containers ([`docker`]), Pine source run in process by the
//!   shared Pine host ([`pine`]), or Rust source compiled by the build
//!   sandbox and run by the Wasm runner like a catalog module ([`rust`]).

pub mod accounting;
pub mod activations;
pub mod cache;
pub mod catalog;
pub mod delta;
pub mod docker;
pub mod models;
pub mod pine;
pub mod python;
pub mod rust;
pub mod scans;
pub mod signals;
pub mod tenant;
pub mod wasm;

use crate::api::{V1, auth::Principal, error::V1Error, snapshot::format_decimal};
use catalog::{Catalog, CatalogEntry, is_catalog_id};
use docker::{DockerRunner, DockerSettings};
use futures_util::{Stream, StreamExt, stream::FuturesUnordered};
use joseph_backtest::{BenchmarkContext, RunSettings};
use joseph_contracts::{CandleBatch, Instrument, Timeframe};
use joseph_market_core::{HistoryQuery, Series, calendar};
use joseph_market_store::{BacktestRunRow, BacktestRunStore};
use models::{ScriptBatchEntry, ScriptBatchRun, ScriptResult, ScriptRun, SeriesRequest};
use python::{WorkerError, WorkerPool, WorkerSettings};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    path::PathBuf,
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

/// Settings of the scripts host, read from the Python service's variables.
#[derive(Clone, Debug)]
pub struct ScriptsSettings {
    /// Python worker pool.
    pub worker: WorkerSettings,
    /// Seconds between strategy activation passes.
    pub strategy_interval: Duration,
    /// Whether the activation loop runs.
    pub activations_enabled: bool,
    /// Seconds between signal delivery passes; the dispatcher reads
    /// `alerts::settings::AlertSettings::interval` instead.
    pub alert_interval: Duration,
    /// Execution service base URL for forwarded signals.
    pub execution_url: Option<String>,
    /// Service token sent to the Execution service.
    pub service_token: Option<String>,
    /// Whether entry signals of PAPER/SHADOW activations are forwarded.
    pub forward_signals: bool,
    /// Isolated runtime of tenant source.
    pub docker: DockerSettings,
    /// Directory of Wasm catalog scripts (`JOSEPH_SCRIPT_WASM_DIR`).
    pub wasm_dir: Option<PathBuf>,
    /// Catalog ids listed but not runnable
    /// (`JOSEPH_SCRIPT_PLUGINS_DISABLED`); the Python worker reads the same
    /// variable for its classes.
    pub disabled: Vec<String>,
    /// Catalog ids that must load (`JOSEPH_SCRIPT_PLUGINS_REQUIRED`).
    pub required: Vec<String>,
}

impl ScriptsSettings {
    /// Returns settings with `worker`, the Python defaults, no Docker
    /// runtime, no Wasm scripts and the activation loop off.
    pub fn with_worker(worker: WorkerSettings) -> Self {
        Self {
            worker,
            strategy_interval: Duration::from_secs(10),
            activations_enabled: false,
            alert_interval: Duration::from_secs(2),
            execution_url: None,
            service_token: None,
            forward_signals: true,
            docker: DockerSettings::default(),
            wasm_dir: None,
            disabled: Vec::new(),
            required: Vec::new(),
        }
    }
}

/// How a resolved script runs.
#[derive(Clone, Debug)]
pub enum Source<'a> {
    /// A built-in, plugin or Wasm catalog entry.
    Catalog(&'a CatalogEntry),
    /// A tenant version, run in the Docker runner.
    Tenant(Arc<tenant::TenantScript>),
}

/// A runnable script: a catalog entry or an immutable tenant version
/// (Python `ResolvedScript`).
#[derive(Clone, Debug)]
pub struct Resolved<'a> {
    /// Tenant slug or catalog id.
    pub script_id: String,
    /// Tenant version, or 0 for catalog scripts.
    pub version: i64,
    /// Role.
    pub kind: String,
    /// Display title.
    pub name: String,
    /// Whether plots share the price pane.
    pub overlay: bool,
    /// Default input values.
    pub defaults: Map<String, Value>,
    /// Declared additional series by alias.
    pub requests: Vec<(String, SeriesRequest)>,
    /// Exact source identity.
    pub source_hash: String,
    /// Calendar periods whose bounds the host computes.
    pub periods: Vec<String>,
    /// Market data a filter loads beyond the snapshot.
    pub metrics: Vec<String>,
    /// A strategy's declared properties (Python `PROPERTIES`, Pine
    /// `strategy()`); empty otherwise.
    pub strategy: Map<String, Value>,
    /// How it runs.
    pub source: Source<'a>,
}

/// Returns the strings of a JSON array `value`.
fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect()
}

/// Draws a new run id: `run_` and 16 random lowercase hex digits.
fn new_run_id() -> String {
    use ring::rand::{SecureRandom, SystemRandom};
    use std::fmt::Write as _;
    let mut bytes = [0u8; 8];
    SystemRandom::new()
        .fill(&mut bytes)
        .expect("the system random number generator is available");
    bytes.iter().fold(String::from("run_"), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

/// Returns the language a resolved script runs in (`python`, `pine` or
/// `rust`); runs and screener columns label their scripts with it.
pub fn language_of(entry: &Resolved<'_>) -> &'static str {
    match &entry.source {
        Source::Catalog(catalog) if catalog.language == "rust" => "rust",
        Source::Catalog(_) => "python",
        Source::Tenant(version) => {
            if pine::is_pine_body(&version.body) {
                "pine"
            } else if rust::is_rust_body(&version.body) {
                "rust"
            } else {
                "python"
            }
        }
    }
}

/// Maps a Wasm run failure `text` of `script_id` to the 422 the catalog
/// and tenant Rust paths report, with the guest panic diagnostic when it
/// names one.
fn wasm_failure(script_id: &str, text: String) -> V1Error {
    let error = V1Error::validation(format!("{script_id} failed: {text}"));
    match wasm::panic_diagnostic(error.message()) {
        Some(diagnostic) => V1Error::script(error.message(), vec![diagnostic], Value::Null),
        None => error,
    }
}

/// Maps an internal impossibility to the v1 500 response.
fn internal(err: impl std::fmt::Display) -> V1Error {
    eprintln!("backtest run persistence failed: {err}");
    V1Error::new(
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL",
        "An unexpected error occurred.",
        false,
    )
}

/// Maps a backtest run store failure to the v1 500 response.
fn run_store_error(err: joseph_market_store::StoreError) -> V1Error {
    internal(err)
}

impl<'a> Resolved<'a> {
    /// Resolves catalog `entry`.
    pub fn catalog(entry: &'a CatalogEntry) -> Self {
        Self {
            script_id: entry.script_id.clone(),
            version: 0,
            kind: entry.kind.clone(),
            name: entry.title.clone(),
            overlay: entry.overlay,
            defaults: entry.defaults(),
            requests: entry.series_requests(),
            source_hash: entry.source_hash.clone(),
            periods: entry.periods.clone(),
            metrics: entry.metrics.clone(),
            strategy: entry.strategy.clone(),
            source: Source::Catalog(entry),
        }
    }

    /// Resolves tenant version `script`.
    pub fn tenant(script: tenant::TenantScript) -> Self {
        let body = &script.body;
        let requests = body["requests"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(alias, spec)| {
                serde_json::from_value(spec.clone())
                    .ok()
                    .map(|request| (alias.clone(), request))
            })
            .collect();
        Self {
            script_id: script.text_field("script_id").to_owned(),
            version: script.version(),
            kind: script.text_field("kind").to_owned(),
            name: script.text_field("name").to_owned(),
            overlay: body["overlay"].as_bool().unwrap_or(true),
            defaults: body["defaults"].as_object().cloned().unwrap_or_default(),
            requests,
            source_hash: script.text_field("source_hash").to_owned(),
            periods: strings(&body["periods"]),
            metrics: strings(&body["metrics"]),
            strategy: body["strategy"].as_object().cloned().unwrap_or_default(),
            source: Source::Tenant(Arc::new(script)),
        }
    }

    /// Returns the catalog entry, None for tenant source.
    pub fn entry(&self) -> Option<&'a CatalogEntry> {
        match &self.source {
            Source::Catalog(entry) => Some(entry),
            Source::Tenant(_) => None,
        }
    }

    /// Returns the identity execution deployments bind (Python
    /// `version_id`): `<id>:v<version>` for tenant versions and
    /// `<catalog id>:v<first 12 hash digits>` for catalog scripts.
    pub fn strategy_version_id(&self) -> String {
        match &self.source {
            Source::Catalog(entry) => entry.strategy_version_id(),
            Source::Tenant(_) => format!("{}:v{}", self.script_id, self.version),
        }
    }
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
    /// Isolated runtime of tenant source.
    pub docker: Arc<DockerRunner>,
    /// Build sandbox and module cache of tenant Rust source.
    pub rust: Arc<rust::Runtime>,
    /// Exact results and snapshots of tenant source, by tenant.
    pub execution_cache: cache::ExecutionCache,
    /// Exact results and snapshots of catalog scripts, by script and
    /// source hash.
    pub catalog_cache: cache::ExecutionCache,
    /// Results recently sent per tenant, for batch patches.
    pub delivered: delta::Delivered,
}

impl ScriptsHost {
    /// Starts one worker, loads the catalog (the Python classes, then the
    /// Wasm modules) and returns the host.
    ///
    /// # Errors
    ///
    /// Returns why the Python worker could not start or list its catalog,
    /// why the Wasm directory could not be read, or which required ids did
    /// not load.
    pub async fn start(
        settings: ScriptsSettings,
        store: Option<Arc<joseph_market_store::SqlStore>>,
    ) -> Result<Arc<Self>, WorkerError> {
        let pool = WorkerPool::new(settings.worker.clone());
        let listed = pool.request("catalog", json!({})).await?;
        let mut catalog: Catalog = serde_json::from_value(listed)
            .map_err(|err| WorkerError::Unavailable(format!("malformed catalog: {err}")))?;
        if let Some(dir) = &settings.wasm_dir {
            let taken: HashSet<String> = catalog
                .scripts
                .iter()
                .map(|entry| entry.script_id.clone())
                .collect();
            let loaded =
                wasm::load(dir, &settings.disabled, &taken).map_err(WorkerError::Unavailable)?;
            catalog.scripts.extend(loaded.entries);
            catalog.failures.extend(loaded.failures);
        }
        let missing: Vec<&str> = settings
            .required
            .iter()
            .filter(|id| catalog.get(id).is_err())
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            return Err(WorkerError::Unavailable(format!(
                "required scripts did not load: {}",
                missing.join(", ")
            )));
        }
        if let Some(store) = &store {
            scans::fail_interrupted(store).await;
        }
        let docker = DockerRunner::new(settings.docker.clone());
        docker.start();
        let rust =
            rust::Runtime::new(rust::Settings::from_env().map_err(WorkerError::Unavailable)?);
        Ok(Arc::new(Self {
            catalog,
            pool,
            settings,
            anchors: Mutex::default(),
            store,
            scans: scans::ScanTasks::default(),
            docker,
            rust,
            execution_cache: cache::ExecutionCache::tenant(),
            catalog_cache: cache::ExecutionCache::catalog(),
            delivered: delta::Delivered::default(),
        }))
    }

    /// Resolves a runnable script (Python `ScriptService.resolve`): catalog
    /// ids from the catalog, tenant slugs as `version` of `tenant_id`'s
    /// script (the latest visible one when None).
    ///
    /// # Errors
    ///
    /// 404 for an absent script or version, 422 `UNSUPPORTED` for a
    /// disabled catalog script.
    pub async fn resolve(
        &self,
        tenant_id: &str,
        script_id: &str,
        version: Option<i64>,
    ) -> Result<Resolved<'_>, V1Error> {
        if is_catalog_id(script_id) {
            return self.catalog.get(script_id).map(Resolved::catalog);
        }
        let script = tenant::get(self, tenant_id, script_id, version).await?;
        Ok(Resolved::tenant(script))
    }

    /// Returns whether `script` can run here: catalog scripts always,
    /// tenant Rust source with the build sandbox, and tenant Python source
    /// with the Docker runtime (Python `runnable`).
    pub fn runnable(&self, script: &Resolved<'_>) -> bool {
        pine::is_pine(script)
            || script.entry().is_some()
            || rust::is_rust(script)
            || self.docker.enabled()
    }

    /// Sends a tenant-script operation `op` with `fields` to a Python
    /// worker; a worker failure is a 500.
    pub async fn driver(&self, op: &str, fields: Value) -> Result<Value, V1Error> {
        self.pool
            .request(op, fields)
            .await
            .map_err(activations::internal)
    }

    /// Runs `script` on `bundle` (with its kind): a Python class in a worker,
    /// a Wasm module on a blocking thread, tenant Rust source like a Wasm
    /// module ([`execute_rust`]), or tenant Python source (with its pinned
    /// libraries of `tenant_id`) in the Docker runner. A catalog script's
    /// failure is a 422 naming it.
    ///
    /// With `cache` (Python `execute(cache=True)`), exact results come from
    /// and go to the in-process result cache, and INCREMENTAL indicators
    /// resume from a verified snapshot taken before the last bar
    /// ([`cache::ExecutionCache`]); scans of changing quotes pass false.
    pub async fn execute(
        &self,
        tenant_id: &str,
        script: &Resolved<'_>,
        mut bundle: Value,
        cache: bool,
    ) -> Result<Value, V1Error> {
        bundle["kind"] = json!(script.kind);
        let entry = match &script.source {
            Source::Catalog(entry) => *entry,
            Source::Tenant(version) => {
                if rust::is_rust_body(&version.body) {
                    return self.execute_rust(tenant_id, script, bundle, cache).await;
                }
                if !self.docker.enabled() {
                    return Err(V1Error::unsupported(tenant::RUNTIME_OFF));
                }
                let mut full =
                    tenant::bundle(self, tenant_id, &version.body, HashSet::new(), &mut (0, 0))
                        .await?;
                if let (Some(target), Value::Object(fields)) = (full.as_object_mut(), bundle) {
                    target.extend(fields);
                    // Asks the worker for the run's console (old workers
                    // ignore it).
                    target.insert("_console".into(), json!(true));
                }
                if !cache {
                    return self.docker.run(&full).await;
                }
                return self
                    .execution_cache
                    .run(tenant_id, &full, |prepared| async move {
                        self.docker.run(&prepared).await
                    })
                    .await;
            }
        };
        if !cache {
            return self.run_catalog(entry, bundle).await;
        }
        let owner = format!("catalog:{}:{}", entry.script_id, entry.source_hash);
        self.catalog_cache
            .run(&owner, &bundle, |prepared| {
                self.run_catalog(entry, prepared)
            })
            .await
    }

    /// Runs tenant Rust source like a catalog Wasm module: the bundle the
    /// Docker runner takes feeds the runner job, and the module comes from
    /// the build sandbox's artifact store, rebuilt from the source when the
    /// artifact is gone. A run's failure is a 422 naming the script.
    async fn execute_rust(
        &self,
        tenant_id: &str,
        script: &Resolved<'_>,
        bundle: Value,
        cache: bool,
    ) -> Result<Value, V1Error> {
        let Source::Tenant(version) = &script.source else {
            return Err(V1Error::not_found("script source is unavailable"));
        };
        if !self.rust.enabled() {
            return Err(V1Error::unsupported(rust::RUNTIME_OFF));
        }
        let mut full = version.body.clone();
        if let (Some(target), Value::Object(fields)) = (full.as_object_mut(), bundle) {
            target.extend(fields);
        }
        let module = self.rust.module(version).await?;
        let identity = wasm::Identity {
            script_id: script.script_id.clone(),
            kind: script.kind.clone(),
            source_hash: script.source_hash.clone(),
        };
        let failed = script.script_id.clone();
        if !cache {
            return Self::run_wasm(&identity, &module, full)
                .await
                .map_err(|text| wasm_failure(&failed, text));
        }
        self.execution_cache
            .run(tenant_id, &full, |prepared| async move {
                Self::run_wasm(&identity, &module, prepared)
                    .await
                    .map_err(|text| wasm_failure(&failed, text))
            })
            .await
    }

    /// Runs one Wasm bundle on a blocking thread, as the catalog and the
    /// tenant Rust paths share.
    async fn run_wasm(
        identity: &wasm::Identity,
        module: &wasm::WasmScript,
        bundle: Value,
    ) -> Result<Value, String> {
        let identity = identity.clone();
        let module = module.clone();
        tokio::task::spawn_blocking(move || wasm::run(&identity, &module, &bundle))
            .await
            .map_err(|_| "RuntimeError: the Wasm run stopped".to_owned())
            .and_then(|outcome| outcome)
    }

    /// Runs catalog `entry` on `bundle`. Python classes take and return
    /// snapshots as base64 of their in-memory state (`_checkpoint_enabled`
    /// "raw", as Python runs catalog classes in process); a run whose
    /// snapshot makes the request or reply too large runs again without
    /// one. Wasm modules take no snapshots.
    async fn run_catalog(&self, entry: &CatalogEntry, mut bundle: Value) -> Result<Value, V1Error> {
        let failed =
            |text: String| V1Error::validation(format!("{} failed: {text}", entry.script_id));
        let checkpoints = bundle
            .as_object_mut()
            .and_then(|fields| fields.remove("_checkpoint_enabled"))
            .is_some_and(|enabled| enabled != false);
        if let Some(module) = &entry.wasm {
            if let Some(fields) = bundle.as_object_mut() {
                fields.remove("_checkpoint");
            }
            let identity = wasm::Identity::of(entry);
            return Self::run_wasm(&identity, module, bundle)
                .await
                .map_err(|text| wasm_failure(&entry.script_id, text));
        }
        let timeout_s = self.settings.worker.timeout.as_secs_f64();
        if checkpoints {
            let mut prepared = bundle.clone();
            prepared["_checkpoint_enabled"] = json!("raw");
            if !prepared["_checkpoint"].is_string()
                && let Some(fields) = prepared.as_object_mut()
            {
                fields.remove("_checkpoint");
            }
            let outcome = self
                .pool
                .request(
                    "run",
                    json!({"script_id": entry.script_id, "bundle": prepared, "timeout_s": timeout_s}),
                )
                .await;
            if !matches!(outcome, Err(WorkerError::TooLarge(_))) {
                return outcome.map_err(|err| failed(worker_failure(err)));
            }
        }
        if let Some(fields) = bundle.as_object_mut() {
            fields.remove("_checkpoint");
        }
        self.pool
            .request(
                "run",
                json!({"script_id": entry.script_id, "bundle": bundle, "timeout_s": timeout_s}),
            )
            .await
            .map_err(|err| failed(worker_failure(err)))
    }

    /// Fetches the chart candles of `request` (Python `fetch`): a live
    /// indicator request (provisional bar, no range) fetches extra bars and
    /// keeps its window's first bar across refreshes. A run reads at most
    /// [`MAX_LIMIT`] bars, the newest of its window, whatever
    /// `JOSEPH_MAX_ANCHORED_BARS` says (Python `fetch`).
    pub async fn fetch(
        &self,
        v1: &V1,
        request: &ScriptRun,
        tf: Timeframe,
    ) -> Result<CandleBatch, V1Error> {
        let live = request.include_open && request.from_ms.is_none() && request.to_ms.is_none();
        let fetched = MAX_LIMIT.min(request.limit + ANCHOR_SLACK);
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

    /// Runs a script of `tenant_id` (Python `ScriptService.run`) on
    /// `source` candles, or fetches them.
    pub async fn run(
        &self,
        v1: &V1,
        tenant_id: &str,
        script_id: &str,
        request: &ScriptRun,
        tf: Timeframe,
        source: Option<&CandleBatch>,
    ) -> Result<ScriptResult, V1Error> {
        self.run_with(v1, tenant_id, script_id, request, tf, source, false)
            .await
    }

    /// Runs a script like [`Self::run`]; with `provisional_alerts` (live
    /// alert jobs only) an alert script may read the provisional bar too and
    /// alerts raised on it are kept (`ctx.alert` otherwise drops them).
    #[allow(clippy::too_many_arguments)]
    pub async fn run_with(
        &self,
        v1: &V1,
        tenant_id: &str,
        script_id: &str,
        request: &ScriptRun,
        tf: Timeframe,
        source: Option<&CandleBatch>,
        provisional_alerts: bool,
    ) -> Result<ScriptResult, V1Error> {
        // Retired catalog ids and inputs run as their alias target.
        let canonical;
        let (script_id, request) = if is_catalog_id(script_id) {
            let (id, inputs) = self.catalog.canonical(script_id, &request.inputs);
            if inputs == request.inputs {
                (id, request)
            } else {
                canonical = ScriptRun {
                    inputs,
                    ..request.clone()
                };
                (id, &canonical)
            }
        } else {
            (script_id.to_owned(), request)
        };
        let script_id = script_id.as_str();
        let version = request
            .version
            .and_then(|version| i64::try_from(version).ok());
        let entry = self.resolve(tenant_id, script_id, version).await?;
        if entry.kind == "library" {
            return Err(V1Error::unsupported(
                "libraries export reusable code; run an importing indicator or strategy",
            ));
        }
        if !self.runnable(&entry) {
            return Err(V1Error::unsupported(tenant::RUNTIME_OFF));
        }
        if request.include_open
            && entry.kind != "indicator"
            && !(provisional_alerts && entry.kind == "alert")
        {
            return Err(V1Error::validation(
                "provisional bars are supported only for indicators",
            ));
        }
        if entry.kind != "strategy" && request.requests_backtest_settings() {
            return Err(V1Error::validation(
                "only strategy scripts accept backtest settings",
            ));
        }
        if request.persist {
            if entry.kind != "strategy" {
                return Err(V1Error::validation(
                    "only strategy scripts accept run persistence",
                ));
            }
            if self.store.is_none() {
                return Err(V1Error::unsupported(
                    "backtest run history needs a database; set JOSEPH_RUST_DATABASE_URL",
                ));
            }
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
        let mut inputs = entry.defaults.clone();
        inputs.extend(request.inputs.clone());
        let mut extra = Map::new();
        for (alias, declared) in entry.requests.clone() {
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
        let pine = pine::is_pine(&entry);
        if let Some(properties) = request.strategy_properties.as_ref().filter(|_| pine) {
            object.insert(
                "strategy_properties".into(),
                Value::Object(properties.clone()),
            );
        }
        let settings = (entry.kind == "strategy" && !pine).then(|| {
            let settings = accounting::run_settings(&body, request);
            object.insert("strategy_settings".into(), json!(settings));
            settings
        });
        // The bar magnifier of an SDK strategy: when the run declares
        // `use_bar_magnifier`, the host fetches the lower-timeframe bars
        // inside each chart bar, so the guest session and the host's
        // replay fill them along (Pine strategies get theirs from the
        // Pine host instead).
        let intrabars = if entry.kind == "strategy" && !pine && magnifier_on(&entry, request) {
            magnifier_intrabars(v1, request, tf, &prepared.bars).await?
        } else {
            None
        };
        if let Some(intrabars) = intrabars {
            object.insert(
                "intrabars".into(),
                Value::Array(intrabars.into_iter().map(Value::Array).collect()),
            );
        }
        // The account currency's rate feed: when the run declares a
        // `currency` other than the symbol's, TradingView converts at the
        // pair's previous daily closes. The SDK guest reads the feed from
        // its strategy settings (above); the Pine host gets it as a
        // bundle field.
        let currency = if entry.kind == "strategy" {
            currency_feed(&body, &entry, request, &prepared.bars)?
        } else {
            None
        };
        if pine && let Some((from, to, rates)) = currency {
            object.insert(
                "currency_rates".into(),
                json!({"from": from, "to": to, "closes": rates}),
            );
        }
        // The benchmark symbol: the host fetches its closes aligned with
        // the run's bars, so the report compares the strategy against it
        // (alpha, beta, information ratio). The Pine host gets it as a
        // bundle field; the SDK path passes it to the host's replay.
        let benchmark = if entry.kind == "strategy" {
            benchmark_context(v1, request, tf, &prepared).await?
        } else {
            None
        };
        if pine && let Some(bench) = &benchmark {
            object.insert(
                "benchmark".into(),
                json!({"instrument": bench.instrument, "closes": bench.closes}),
            );
        }
        if provisional_alerts {
            object.insert("provisional_alerts".into(), json!(true));
        }
        let magnifier = object.get("intrabars").cloned();
        let result = if pine {
            pine::execute(self, v1, tenant_id, &entry, data).await?
        } else {
            self.execute(tenant_id, &entry, data, true).await?
        };
        let mut output = shape(
            &entry,
            result,
            &prepared,
            request,
            batch,
            settings.as_ref(),
            magnifier.as_ref(),
            benchmark.as_ref(),
        )?;
        if request.persist {
            output.run_id = Some(
                self.keep_run(v1, tenant_id, &entry, request, &output)
                    .await?,
            );
        }
        Ok(output)
    }

    /// Keeps a finished strategy run in the history (`/v1/backtests`) and
    /// returns its new run id.
    async fn keep_run(
        &self,
        v1: &V1,
        tenant_id: &str,
        entry: &Resolved<'_>,
        request: &ScriptRun,
        output: &ScriptResult,
    ) -> Result<String, V1Error> {
        let store = self
            .store
            .as_ref()
            .expect("persistence was checked to have a database");
        let run_id = new_run_id();
        let mut settings = serde_json::Map::new();
        settings.insert("limit".into(), json!(request.limit));
        settings.insert("initial_equity".into(), json!(request.initial_equity));
        settings.insert("commission_bps".into(), json!(request.commission_bps));
        settings.insert("slippage_bps".into(), json!(request.slippage_bps));
        if let Some(properties) = &request.strategy_properties {
            settings.insert("strategy_properties".into(), json!(properties));
        }
        let version = i32::try_from(entry.version).map_err(internal)?;
        let from_ms = request
            .from_ms
            .map(i64::try_from)
            .transpose()
            .map_err(internal)?;
        let to_ms = request
            .to_ms
            .map(i64::try_from)
            .transpose()
            .map_err(internal)?;
        let created_at_ms = i64::try_from(v1.clock.now_ms()).map_err(internal)?;
        let row = BacktestRunRow {
            tenant_id: tenant_id.to_owned(),
            run_id: run_id.clone(),
            script_id: entry.script_id.clone(),
            version,
            language: language_of(entry).to_owned(),
            instrument_id: request.instrument_id.clone(),
            timeframe: request.tf.clone(),
            from_ms,
            to_ms,
            settings_json: Value::Object(settings).to_string(),
            inputs_json: Value::Object(request.inputs.clone()).to_string(),
            summary_json: json!(output.metrics).to_string(),
            report_json: output
                .strategy
                .as_ref()
                .map_or_else(|| "{}".to_owned(), Value::to_string),
            created_at_ms,
        };
        store.insert_run(&row).await.map_err(run_store_error)?;
        Ok(run_id)
    }

    /// Fetches the candles every study of a batch `request` shares.
    pub async fn fetch_batch(
        &self,
        v1: &V1,
        request: &ScriptBatchRun,
        tf: Timeframe,
    ) -> Result<CandleBatch, V1Error> {
        let shared = request.single(&models::ScriptBatchItem {
            script_id: String::new(),
            version: request.version,
            inputs: Map::new(),
            base_etag: None,
        });
        self.fetch(v1, &shared, tf).await
    }

    /// Runs study `index` of `request` for `tenant_id` on `source` without
    /// letting its failure stop the others (Python `_batch_entry`).
    pub async fn batch_entry(
        &self,
        v1: &V1,
        tenant_id: &str,
        request: &ScriptBatchRun,
        tf: Timeframe,
        index: usize,
        source: &CandleBatch,
    ) -> ScriptBatchEntry {
        let item = &request.runs[index];
        let single = request.single(item);
        match self
            .run(v1, tenant_id, &item.script_id, &single, tf, Some(source))
            .await
        {
            Ok(result) => self.delivery(tenant_id, item, result),
            Err(err) => ScriptBatchEntry {
                script_id: item.script_id.clone(),
                result: None,
                error: Some(err.message().chars().take(500).collect()),
                diagnostics: err
                    .script_failure()
                    .map(|failure| failure.diagnostics.clone()),
                etag: None,
                patch: None,
            },
        }
    }

    /// Sends `result` whole, or as a patch against the result the client
    /// holds (Python `_delivery`): every result is remembered for
    /// `tenant_id` by its etag; a study whose `base_etag` is the new etag
    /// gets the empty patch, and one whose `base_etag` names a result this
    /// tenant was sent gets the patch when it is under half the result's
    /// size (both measured as the Python service measures them).
    pub fn delivery(
        &self,
        tenant_id: &str,
        item: &models::ScriptBatchItem,
        result: ScriptResult,
    ) -> ScriptBatchEntry {
        let encoded: Arc<[u8]> = serde_json::to_vec(&result).unwrap_or_default().into();
        let tag = etag(&encoded);
        let held = item
            .base_etag
            .as_deref()
            .and_then(|base| self.delivered.get(tenant_id, base));
        self.delivered.put(tenant_id, &tag, encoded.clone());
        let entry =
            |result: Option<ScriptResult>, patch: Option<Map<String, Value>>| ScriptBatchEntry {
                script_id: item.script_id.clone(),
                result,
                error: None,
                diagnostics: None,
                etag: Some(tag.clone()),
                patch,
            };
        if item.base_etag.as_deref() == Some(tag.as_str()) {
            return entry(None, Some(Map::new()));
        }
        if let Some(held) = held
            && let (Ok(old), Ok(new)) = (
                serde_json::from_slice::<Value>(&held),
                serde_json::from_slice::<Value>(&encoded),
            )
        {
            let patch = delta::diff(&old, &new);
            if delta::python_dumps_len(&Value::Object(patch.clone())) * 2 < encoded.len() {
                return entry(None, Some(patch));
            }
        }
        entry(Some(result), None)
    }

    /// Runs the studies of `request` for `tenant_id` over one fetch (Python
    /// `run_batch`): each study fails on its own; results in request order.
    pub async fn run_batch(
        &self,
        v1: &V1,
        tenant_id: &str,
        request: &ScriptBatchRun,
        tf: Timeframe,
    ) -> Result<Vec<ScriptBatchEntry>, V1Error> {
        let source = self.fetch_batch(v1, request, tf).await?;
        let runs = (0..request.runs.len())
            .map(|index| self.batch_entry(v1, tenant_id, request, tf, index, &source));
        Ok(futures_util::future::join_all(runs).await)
    }
}

/// Streams the studies of `request` for `tenant_id` on the fetched `source`
/// as each completes (Python `batch_entries`): `(index, entry)` in
/// completion order. Dropping the stream drops the studies still running.
pub fn batch_stream(
    v1: Arc<V1>,
    host: Arc<ScriptsHost>,
    tenant_id: String,
    request: ScriptBatchRun,
    tf: Timeframe,
    source: CandleBatch,
) -> impl Stream<Item = (usize, ScriptBatchEntry)> {
    async_stream::stream! {
        let mut pending: FuturesUnordered<_> = (0..request.runs.len())
            .map(|index| {
                let (v1, host, tenant_id, request, source) =
                    (&v1, &host, &tenant_id, &request, &source);
                async move {
                    let entry = host
                        .batch_entry(v1, tenant_id, request, tf, index, source)
                        .await;
                    (index, entry)
                }
            })
            .collect();
        while let Some(done) = pending.next().await {
            yield done;
        }
    }
}

/// Starts the background jobs of the scripts application of `v1`, if any.
/// The outbox dispatcher and the alert jobs run in [`crate::alerts`].
pub fn spawn_background(v1: &Arc<V1>) {
    activations::spawn_loop(v1.clone());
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

pub use delta::etag;

/// Returns the text of a worker failure as script failures read.
fn worker_failure(err: WorkerError) -> String {
    match err {
        WorkerError::Script(text) => text,
        other => format!("RuntimeError: {other}"),
    }
}

/// Fetches the benchmark symbol a run names and aligns its closes with
/// the run's bars: the last benchmark close at or before each bar time,
/// carrying the benchmark's first close forward when a run bar precedes
/// its first bar. `None` when the run names no benchmark.
///
/// # Errors
///
/// Returns a data error when the benchmark symbol has no bars in the
/// run's window.
async fn benchmark_context(
    v1: &V1,
    request: &ScriptRun,
    tf: Timeframe,
    prepared: &SourceBars,
) -> Result<Option<BenchmarkContext>, V1Error> {
    let Some(instrument_id) = &request.benchmark_instrument else {
        return Ok(None);
    };
    let batch = history(
        v1,
        instrument_id,
        tf,
        request.from_ms,
        request.to_ms,
        request.limit,
    )
    .await?;
    let bars = source_bars(&batch, request);
    if bars.bars.is_empty() {
        return Err(V1Error::missing_data(format!(
            "no {instrument_id} bars are available for the benchmark"
        )));
    }
    let times: Vec<i64> = bars
        .bars
        .iter()
        .map(|bar| bar["time_ms"].as_i64().unwrap_or_default())
        .collect();
    let closes: Vec<f64> = bars
        .bars
        .iter()
        .map(|bar| bar["close"].as_f64().unwrap_or_default())
        .collect();
    // The run's bars, oldest first: `prepared.starts` is a set, so it
    // must not drive the order of the aligned closes.
    let aligned: Vec<f64> = prepared
        .bars
        .iter()
        .map(|bar| {
            let time = bar["time_ms"].as_i64().unwrap_or_default();
            let index = times
                .partition_point(|t| *t <= time)
                .saturating_sub(1)
                .min(closes.len() - 1);
            closes[index]
        })
        .collect();
    Ok(Some(BenchmarkContext {
        instrument: instrument_id.clone(),
        closes: aligned,
    }))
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
    // A month counts as its longest length, 31 days.
    tf.duration_ms().unwrap_or(31 * 86_400_000)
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

/// Returns whether a strategy run declares `use_bar_magnifier`: the run's
/// properties over the script's declaration (Python `magnifier_on`).
fn magnifier_on(entry: &Resolved<'_>, request: &ScriptRun) -> bool {
    let declared = entry
        .strategy
        .get("use_bar_magnifier")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    request
        .strategy_properties
        .as_ref()
        .and_then(|properties| properties.get("use_bar_magnifier"))
        .and_then(Value::as_bool)
        .unwrap_or(declared)
}

/// The account currency's rate feed: the symbol's quote, the account
/// currency, and the pair's previous daily closes.
type CurrencyRates = (String, String, Vec<(i64, f64)>);

/// Returns the account currency's rate feed of a strategy run: the
/// `(symbol's quote, account currency, closes)` triple when the run
/// declares a `currency` other than the symbol's, or `None` when it runs
/// in the symbol's own currency (rate 1) or the symbol has no quote.
///
/// TradingView converts at the pair's previous daily closes; the platform
/// has no FX feed yet, so such a run must carry the timeline as
/// `currency_rates`, reaching the run's first bar, or it is refused.
///
/// # Errors
///
/// Returns [`V1Error::missing_data`] when the run converts but carries no
/// rates reaching the window.
fn currency_feed(
    body: &Value,
    entry: &Resolved<'_>,
    request: &ScriptRun,
    bars: &[Value],
) -> Result<Option<CurrencyRates>, V1Error> {
    let quote = body
        .get("key")
        .and_then(|key| key.get("quote"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if quote.is_empty() {
        return Ok(None);
    }
    let declared = entry
        .strategy
        .get("currency")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let currency = request
        .strategy_properties
        .as_ref()
        .and_then(|properties| properties.get("currency"))
        .and_then(Value::as_str)
        .unwrap_or(declared);
    if currency.is_empty() || currency.eq_ignore_ascii_case(quote) {
        return Ok(None);
    }
    let rates = request
        .currency_rates
        .clone()
        .filter(|rates| !rates.is_empty());
    let Some(rates) = rates else {
        return Err(V1Error::missing_data(format!(
            "the strategy's account currency is {currency}, but the run carries no {quote} to {currency} rates; send currency_rates with the pair's previous daily closes"
        )));
    };
    let first = bars
        .first()
        .and_then(|bar| bar.get("time_ms"))
        .and_then(Value::as_i64);
    if first.is_some_and(|time_ms| rates.first().is_none_or(|(start, _)| *start > time_ms)) {
        return Err(V1Error::missing_data(format!(
            "the {quote} to {currency} rates do not reach the run's first bar"
        )));
    }
    Ok(Some((quote.to_owned(), currency.to_owned(), rates)))
}

/// Returns the contract timeframe the bar magnifier walks for a chart
/// timeframe, or None when the chart is already at one second or the
/// magnifier's pick (10 seconds, on 1-minute charts) is not a contract
/// interval.
fn magnifier_timeframe(chart: Timeframe) -> Option<Timeframe> {
    let (count, unit) = joseph_backtest::magnifier_tf(duration_ms(chart) / 1_000)?;
    Some(match (count, unit) {
        (1, "s") => Timeframe::Second,
        (30, "s") => Timeframe::ThirtySeconds,
        (1, "m") => Timeframe::Minute,
        (3, "m") => Timeframe::ThreeMinutes,
        (5, "m") => Timeframe::FiveMinutes,
        (10, "m") => Timeframe::TenMinutes,
        (30, "m") => Timeframe::ThirtyMinutes,
        (60, "m") => Timeframe::Hour,
        (240, "m") => Timeframe::FourHours,
        (1, "d") => Timeframe::Day,
        _ => return None,
    })
}

/// Returns the lower-timeframe `lower` bars inside each chart bar, for
/// the bar magnifier. A lower bar belongs to the chart bar that fully
/// contains it (Python `slice_intrabars`).
fn slice_intrabars(lower: &[Value], bars: &[Value]) -> Vec<Vec<Value>> {
    bars.iter()
        .map(|bar| {
            let start = bar["time_ms"].as_i64().unwrap_or_default();
            let end = bar["end_ms"].as_i64().unwrap_or(start);
            lower
                .iter()
                .filter(|candle| {
                    let candle_start = candle["time_ms"].as_i64().unwrap_or_default();
                    let candle_end = candle["end_ms"].as_i64().unwrap_or(candle_start);
                    candle_start >= start && candle_end <= end
                })
                .cloned()
                .collect()
        })
        .collect()
}

/// Most lower-timeframe bars the bar magnifier fetches for one run.
const MAGNIFIER_LIMIT: u64 = 5_000;

/// Fetches the bar magnifier's lower-timeframe bars of the chart symbol
/// and returns them aligned with `bars`, or None when the chart has no
/// fetchable lower timeframe. Like intrabar requests, it covers only the
/// displayed window (Python `magnifier_intrabars`).
async fn magnifier_intrabars(
    v1: &V1,
    request: &ScriptRun,
    tf: Timeframe,
    bars: &[Value],
) -> Result<Option<Vec<Vec<Value>>>, V1Error> {
    let Some(lower_tf) = magnifier_timeframe(tf) else {
        return Ok(None);
    };
    let ratio = (duration_ms(tf) / duration_ms(lower_tf)).max(1);
    let needed: Vec<&Value> = bars
        .iter()
        .filter(|bar| {
            request
                .window_from_ms
                .is_none_or(|window| bar["end_ms"].as_u64().unwrap_or_default() > window)
        })
        .collect();
    let Some(first) = needed.first() else {
        return Ok(None);
    };
    let from_ms = first["time_ms"].as_u64();
    let to_ms = bars.last().and_then(|bar| bar["end_ms"].as_u64());
    let limit = (needed.len() as u64)
        .saturating_mul(ratio)
        .min(MAGNIFIER_LIMIT);
    let batch = history(v1, &request.instrument_id, lower_tf, from_ms, to_ms, limit).await?;
    let lower: Vec<Value> = batch
        .candles
        .iter()
        .filter(|bar| bar.is_final)
        .map(bar_record)
        .collect();
    Ok(Some(slice_intrabars(&lower, bars)))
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
/// `ScriptService.run`, after execution); `benchmark` (the benchmark
/// symbol the run names, its closes aligned with the bars) fills the
/// Strategy Report's benchmark analytics.
#[allow(clippy::too_many_arguments)]
fn shape(
    entry: &Resolved<'_>,
    mut result: Value,
    prepared: &SourceBars,
    request: &ScriptRun,
    batch: &CandleBatch,
    settings: Option<&RunSettings>,
    intrabars: Option<&Value>,
    benchmark: Option<&BenchmarkContext>,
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
    // A Python or Rust strategy reports its orders as a broker record,
    // which the host verifies below; it is not part of the result.
    let record = object.remove("backtest");
    for (key, value) in [
        ("script_id", json!(entry.script_id)),
        ("version", json!(entry.version)),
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
    if pine::is_pine(entry) {
        // The engine's broker emulator is trusted host code; its Strategy
        // Report stands as computed.
        return Ok(output);
    }
    let Some(settings) = settings.filter(|_| entry.kind == "strategy") else {
        return Ok(output);
    };
    let mut inputs = entry.defaults.clone();
    inputs.extend(request.inputs.clone());
    accounting::reconcile(
        output,
        record,
        &prepared.bars,
        request,
        settings,
        &inputs,
        intrabars,
        benchmark,
    )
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
