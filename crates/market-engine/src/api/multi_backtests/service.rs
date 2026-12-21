// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Launch, persistence and job execution of the tenant's
//! multi-instrument backtest runs: the port of the Python Market
//! service's `joseph/scripts/multi_runs.py` (`MultiRunStore`,
//! `MultiRunJobs`) with the `MultiBacktestService` orchestration of
//! `joseph/scripts/multi_backtest.py`.
//!
//! One `backtest_multi_runs` row keeps one multi-run: the pinned
//! script, the window, the settings, inputs and selection (explicit
//! ids, groups with their top-N cap, watchlists), the status, the
//! resolution record, one outcome entry per instrument -- its Strategy
//! Report or its error, plus the single-run id the completed run was
//! kept under -- the aggregate report (the `joseph-backtest-multi`
//! bundle), the annualisation convention, the run's warnings and its
//! timestamps. Long batches run as background jobs on the script-jobs
//! pattern so the launch call returns promptly; the cancel route marks
//! an in-flight run `cancelled` and abandons its batch; a restart marks
//! every run that was still pending or running as failed.

use super::store::{Completion, MultiRunRow, MultiRunStore};
use super::{
    GroupExpansionBody, KeptSettingsBody, LaunchBody, MetaBody, MultiRunRequest, OutcomeItemBody,
    ResolutionBody, SelectionBody, SettingsBody, WatchlistExpansionBody, detail, internal, item,
    store_error, unknown,
};
use crate::{
    api::{V1, auth::Principal, error::V1Error, instruments::Listing, scripts::host},
    groups::GroupResolver,
    scripts::{
        Resolved, Source,
        models::{ScriptResult, ScriptRun, StrategyTrade, parse_tf},
        require_write,
    },
    watchlists::Watchlists,
};
use joseph_backtest_multi::bundle::compute_multi_bundle_from_json;
use joseph_contracts::{Instrument, Timeframe};
use joseph_market_core::Clock;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicU64, Ordering},
};

/// The multi-runs one process launches at once (Python
/// `multi_runs._MAX_RUNNING`).
pub const MAX_RUNNING: usize = 2;
/// The longest error a failed batch keeps, in characters (Python
/// `multi_runs` truncates to 400).
const MAX_ERROR_LEN: usize = 400;
/// The longest instrument-failure error entry keeps (Python
/// `multi_backtest._error_text` truncates to 500).
const MAX_INSTRUMENT_ERROR_LEN: usize = 500;
/// Seconds in a year, for the 365-day annualisation convention.
const SECONDS_PER_YEAR: i64 = 365 * 24 * 60 * 60;

/// Generator of multi-run IDs (tests pin it).
pub type IdSource = Arc<dyn Fn() -> String + Send + Sync>;

/// Draws a new multi-run id: `mrun_` and 16 random lowercase
/// hexadecimal digits (Python `new_multi_run_id`).
pub fn new_multi_run_id() -> String {
    random_id("mrun_")
}

/// Draws a new single-run id: `run_` and 16 random lowercase
/// hexadecimal digits (the scripts application's `new_run_id`).
fn new_single_run_id() -> String {
    random_id("run_")
}

/// Draws `{prefix}` and 16 random lowercase hexadecimal digits.
fn random_id(prefix: &str) -> String {
    use ring::rand::{SecureRandom, SystemRandom};
    use std::fmt::Write as _;
    let mut bytes = [0u8; 8];
    SystemRandom::new()
        .fill(&mut bytes)
        .expect("the system random number generator is available");
    bytes.iter().fold(prefix.to_owned(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

/// Returns a sequential multi-run ID source, for the tests that pin
/// their ids.
pub fn sequential_id_source() -> IdSource {
    let numbers = Arc::new(AtomicU64::new(1));
    Arc::new(move || format!("mrun_{:016}", numbers.fetch_add(1, Ordering::SeqCst)))
}

/// Returns the language a resolved script's kept runs record (Python
/// `MultiRunJobs.submit`: the tenant script's language, `python` for a
/// catalog script).
fn language_of(entry: &Resolved<'_>) -> String {
    match &entry.source {
        Source::Catalog(_) => "python".to_owned(),
        Source::Tenant(version) => {
            if crate::scripts::pine::is_pine_body(&version.body) {
                "pine".to_owned()
            } else {
                "python".to_owned()
            }
        }
    }
}

/// One instrument's slot in the batch: its result, or its failure
/// (Python `multi_models.MultiInstrumentOutcome`).
struct InstrumentOutcome {
    /// The instrument the run targeted.
    instrument_id: String,
    /// Its Strategy Report contract; None when it failed.
    result: Option<ScriptResult>,
    /// Why it failed; None when it succeeded.
    error: Option<String>,
}

/// The registry metadata one aggregate instrument row needs (Python
/// `multi_backtest.InstrumentMeta`).
struct InstrumentMeta {
    /// Venue name, e.g. `binance`.
    venue: String,
    /// Asset class value, e.g. `CRYPTO`.
    asset_class: String,
    /// Market type value, e.g. `spot`.
    market_type: String,
    /// The instrument's quote currency, e.g. `USDT`.
    quote: String,
}

/// One instrument's slot plus its resolved metadata.
struct Slot {
    /// The instrument's outcome.
    outcome: InstrumentOutcome,
    /// Registry metadata, or None when the instrument failed before
    /// its metadata resolved.
    meta: Option<InstrumentMeta>,
}

/// The outcome of one multi-instrument batch (Python
/// `multi_models.MultiRunResult` without the kept-run ids).
struct Batch {
    /// How the selection expanded, as the contract object.
    resolution: Value,
    /// One entry per selected instrument, in run order.
    outcomes: Vec<InstrumentOutcome>,
    /// The aggregate bundle; None when no instrument completed.
    aggregate: Option<Value>,
    /// The aggregate's annualisation convention.
    periods_per_year: Option<f64>,
    /// Pooling and convention warnings of the run.
    warnings: Vec<String>,
}

/// The multi-run application: the store, the clock, the resolvers, the
/// running-batch cap and the in-flight task registry (Python
/// `MultiRunJobs`).
pub struct MultiRuns {
    /// Persisted multi-run rows.
    store: Arc<dyn MultiRunStore>,
    /// Service clock.
    clock: Arc<dyn Clock>,
    /// Instrument-group resolver, when a database is configured.
    groups: Option<Arc<dyn GroupResolver>>,
    /// Watchlist application, when a database is configured.
    watchlists: Option<Arc<Watchlists>>,
    /// Multi-runs this process launches at once.
    max_running: usize,
    /// Multi-run ID generator.
    new_id: IdSource,
    /// The in-flight batch tasks, by run id.
    tasks: Mutex<HashMap<String, tokio::task::JoinHandle<()>>>,
}

impl MultiRuns {
    /// Connects the stores and resolvers with random run ids and the
    /// default running cap.
    pub fn new(
        store: Arc<dyn MultiRunStore>,
        clock: Arc<dyn Clock>,
        groups: Option<Arc<dyn GroupResolver>>,
        watchlists: Option<Arc<Watchlists>>,
    ) -> Self {
        Self::with_ids(store, clock, groups, watchlists, Arc::new(new_multi_run_id))
    }

    /// Connects the application with the ID generator `new_id`.
    pub fn with_ids(
        store: Arc<dyn MultiRunStore>,
        clock: Arc<dyn Clock>,
        groups: Option<Arc<dyn GroupResolver>>,
        watchlists: Option<Arc<Watchlists>>,
        new_id: IdSource,
    ) -> Self {
        Self {
            store,
            clock,
            groups,
            watchlists,
            max_running: MAX_RUNNING,
            new_id,
            tasks: Mutex::new(HashMap::new()),
        }
    }

    /// Sets the running cap (tests pin it).
    #[must_use]
    pub fn with_max_running(mut self, max_running: usize) -> Self {
        self.max_running = max_running.max(1);
        self
    }

    /// Returns the clock time in milliseconds.
    fn now_ms(&self) -> i64 {
        i64::try_from(self.clock.now_ms()).unwrap_or(i64::MAX)
    }

    /// Returns the task registry, surviving a poisoned lock.
    fn tasks(&self) -> std::sync::MutexGuard<'_, HashMap<String, tokio::task::JoinHandle<()>>> {
        self.tasks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Pins the script and starts a background multi-run (Python
    /// `MultiRunJobs.submit`): at most `max_running` multi-runs run at
    /// once; the cap counts this process's tasks and needs no storage.
    ///
    /// # Errors
    ///
    /// Returns 403 when the caller's scopes forbid authoring, 404 when
    /// the script or version is absent, 422 `UNSUPPORTED` when no
    /// script worker is configured, 422 `VALIDATION_FAILED` when the
    /// script is not a strategy, and 409 when the running cap is
    /// already reached.
    pub async fn submit(
        self: &Arc<Self>,
        v1: &Arc<V1>,
        principal: &Principal,
        request: &MultiRunRequest,
    ) -> Result<Value, V1Error> {
        require_write(principal)?;
        let scripts = host(v1)?;
        let version = request
            .version
            .map(|version| i64::try_from(version).unwrap_or(i64::MAX));
        let entry = scripts
            .resolve(&principal.tenant_id, &request.script_id, version)
            .await?;
        if entry.kind != "strategy" {
            return Err(V1Error::validation(
                "a multi-run backtests a strategy script",
            ));
        }
        if self.tasks().len() >= self.max_running {
            return Err(V1Error::conflict(format!(
                "{} multi-runs are already running; wait for one to finish",
                self.max_running
            )));
        }
        let language = language_of(&entry);
        let now = self.now_ms();
        let row = MultiRunRow {
            tenant_id: principal.tenant_id.clone(),
            run_id: (self.new_id)(),
            script_id: entry.script_id.clone(),
            version: i32::try_from(entry.version).unwrap_or(i32::MAX),
            language: language.clone(),
            timeframe: request.tf.clone(),
            from_ms: request.from_ms.and_then(|value| i64::try_from(value).ok()),
            to_ms: request.to_ms.and_then(|value| i64::try_from(value).ok()),
            settings_json: serde_json::to_string(&SettingsBody::of(request)).map_err(internal)?,
            inputs_json: serde_json::to_string(&request.inputs).map_err(internal)?,
            selection_json: serde_json::to_string(&SelectionBody::of(request)).map_err(internal)?,
            status: "pending".into(),
            resolution_json: None,
            outcomes_json: None,
            aggregate_json: None,
            periods_per_year: None,
            warnings_json: "[]".into(),
            error: None,
            created_at_ms: now,
            updated_at_ms: now,
        };
        let run_id = row.run_id.clone();
        self.store.insert(&row).await.map_err(store_error)?;
        let this = self.clone();
        let v1 = v1.clone();
        let principal = principal.clone();
        let owned = request.clone();
        let task_run_id = run_id.clone();
        let cleanup = run_id.clone();
        let handle = tokio::spawn(async move {
            this.clone()
                .execute(v1, principal, task_run_id, language, owned)
                .await;
            // A finished batch leaves the registry: its cap slot is free.
            this.tasks().remove(&cleanup);
        });
        self.tasks().insert(run_id.clone(), handle);
        serde_json::to_value(LaunchBody {
            run_id,
            script_id: entry.script_id,
            version: entry.version,
            status: "pending",
            created_at_ms: self.now_ms(),
        })
        .map_err(internal)
    }

    /// Lists the tenant's persisted multi-runs (Python
    /// `MultiRunJobs.list_runs`), newest first (ties by id).
    pub async fn list_runs(&self, principal: &Principal) -> Result<Value, V1Error> {
        let rows = self
            .store
            .list(&principal.tenant_id)
            .await
            .map_err(store_error)?;
        let mut items = Vec::with_capacity(rows.len());
        for row in &rows {
            items.push(item(row)?);
        }
        Ok(json!({"runs": items}))
    }

    /// Reads one of the tenant's multi-runs (Python
    /// `MultiRunJobs.get`).
    ///
    /// # Errors
    ///
    /// Returns 404 when the tenant has no such run.
    pub async fn get(&self, principal: &Principal, run_id: &str) -> Result<Value, V1Error> {
        let row = self
            .store
            .get(&principal.tenant_id, run_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| unknown(run_id))?;
        detail(&row)
    }

    /// Deletes a multi-run (Python `MultiRunJobs.delete`). A run still
    /// in flight keeps running; its later writes change nothing.
    ///
    /// # Errors
    ///
    /// Returns 404 when the tenant has no such run.
    pub async fn delete(&self, principal: &Principal, run_id: &str) -> Result<(), V1Error> {
        let existed = self
            .store
            .delete(&principal.tenant_id, run_id)
            .await
            .map_err(store_error)?;
        if !existed {
            return Err(unknown(run_id));
        }
        Ok(())
    }

    /// Cancels an owned multi-run, abandoning its in-flight batch
    /// (Python `MultiRunJobs.cancel`). The batch task is aborted at its
    /// next suspension point; a run that already reached a terminal
    /// state answers unchanged, and a cancelled run frees its slot of
    /// the running cap.
    ///
    /// # Errors
    ///
    /// Returns 403 when the caller's scopes forbid authoring and 404
    /// when the tenant has no such run.
    pub async fn cancel(
        self: &Arc<Self>,
        principal: &Principal,
        run_id: &str,
    ) -> Result<Value, V1Error> {
        require_write(principal)?;
        let row = self
            .store
            .get(&principal.tenant_id, run_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| unknown(run_id))?;
        if row.status == "pending" || row.status == "running" {
            self.store
                .cancel(&principal.tenant_id, run_id, self.now_ms())
                .await
                .map_err(store_error)?;
            if let Some(task) = self.tasks().remove(run_id) {
                task.abort();
            }
        }
        let row = self
            .store
            .get(&principal.tenant_id, run_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| unknown(run_id))?;
        detail(&row)
    }

    /// Runs the batch in the background and keeps its outcome (Python
    /// `MultiRunJobs._execute`): a failing batch is kept as a failed
    /// multi-run with its error, never raised into the runtime; a run
    /// deleted mid-flight changes nothing.
    async fn execute(
        self: Arc<Self>,
        v1: Arc<V1>,
        principal: Principal,
        run_id: String,
        language: String,
        request: MultiRunRequest,
    ) {
        let tenant_id = principal.tenant_id.clone();
        if let Err(err) = self.store.start(&tenant_id, &run_id, self.now_ms()).await {
            eprintln!("multi-run store failed: {err}");
            return;
        }
        let failure = match self.run_batch(&v1, &principal, &request).await {
            Ok(batch) => self
                .complete(&v1, &principal, &request, &run_id, &language, batch)
                .await
                .err(),
            Err(err) => Some(err),
        };
        if let Some(err) = failure {
            let text = err
                .message()
                .chars()
                .take(MAX_ERROR_LEN)
                .collect::<String>();
            if let Err(store_err) = self
                .store
                .fail(&tenant_id, &run_id, &text, self.now_ms())
                .await
            {
                eprintln!("multi-run store failed: {store_err}");
            }
        }
    }

    /// Keeps every completed instrument run in the single-run history
    /// and stores the finished batch (Python `MultiRunJobs._execute`'s
    /// keep loop plus `MultiRunStore.complete`).
    #[allow(clippy::too_many_arguments)]
    async fn complete(
        &self,
        v1: &Arc<V1>,
        principal: &Principal,
        request: &MultiRunRequest,
        run_id: &str,
        language: &str,
        batch: Batch,
    ) -> Result<(), V1Error> {
        let mut outcomes = Vec::with_capacity(batch.outcomes.len());
        for outcome in &batch.outcomes {
            outcomes.push(self.keep(v1, principal, request, language, outcome).await?);
        }
        let completion = Completion {
            resolution_json: serde_json::to_string(&batch.resolution).map_err(internal)?,
            outcomes_json: serde_json::to_string(&outcomes).map_err(internal)?,
            aggregate_json: batch
                .aggregate
                .as_ref()
                .map(serde_json::to_string)
                .transpose()
                .map_err(internal)?,
            periods_per_year: batch.periods_per_year,
            warnings_json: serde_json::to_string(&batch.warnings).map_err(internal)?,
        };
        self.store
            .complete(&principal.tenant_id, run_id, &completion, self.now_ms())
            .await
            .map_err(store_error)
    }

    /// Keeps one completed instrument run in the single-run history and
    /// returns its outcome entry (Python `MultiRunJobs._keep`): a
    /// failed instrument keeps no run, its error entry carries the
    /// reason instead; the kept run's id lets the UI deep-link each
    /// instrument's Strategy Report.
    async fn keep(
        &self,
        v1: &Arc<V1>,
        principal: &Principal,
        request: &MultiRunRequest,
        language: &str,
        outcome: &InstrumentOutcome,
    ) -> Result<Value, V1Error> {
        let Some(result) = &outcome.result else {
            return serde_json::to_value(OutcomeItemBody {
                instrument_id: outcome.instrument_id.clone(),
                run_id: None,
                result: None,
                error: outcome.error.clone(),
            })
            .map_err(internal);
        };
        let history = v1.runs.as_ref().ok_or_else(|| {
            V1Error::unsupported(
                "backtest run history needs a database; set JOSEPH_RUST_DATABASE_URL",
            )
        })?;
        let run_id = new_single_run_id();
        let row = joseph_market_store::BacktestRunRow {
            tenant_id: principal.tenant_id.clone(),
            run_id: run_id.clone(),
            script_id: result.script_id.clone(),
            version: i32::try_from(result.version).unwrap_or(i32::MAX),
            language: language.to_owned(),
            instrument_id: outcome.instrument_id.clone(),
            timeframe: request.tf.clone(),
            from_ms: request.from_ms.and_then(|value| i64::try_from(value).ok()),
            to_ms: request.to_ms.and_then(|value| i64::try_from(value).ok()),
            settings_json: serde_json::to_string(&KeptSettingsBody::of(request))
                .map_err(internal)?,
            inputs_json: serde_json::to_string(&request.inputs).map_err(internal)?,
            summary_json: serde_json::to_string(&result.metrics).map_err(internal)?,
            report_json: result
                .strategy
                .as_ref()
                .map_or_else(|| "{}".to_owned(), Value::to_string),
            created_at_ms: self.now_ms(),
        };
        history.insert_run(&row).await.map_err(store_error)?;
        serde_json::to_value(OutcomeItemBody {
            instrument_id: outcome.instrument_id.clone(),
            run_id: Some(run_id),
            result: Some(serde_json::to_value(result).map_err(internal)?),
            error: None,
        })
        .map_err(internal)
    }

    /// Runs the script over every selected instrument and aggregates
    /// the completed runs (Python `MultiBacktestService.run`).
    async fn run_batch(
        &self,
        v1: &Arc<V1>,
        principal: &Principal,
        request: &MultiRunRequest,
    ) -> Result<Batch, V1Error> {
        let (selected, resolution) = self.expand(v1, principal, request).await?;
        if selected.is_empty() {
            return Err(V1Error::validation(
                "the selection resolved to no instruments",
            ));
        }
        let scripts = host(v1)?;
        let tf = parse_tf(&request.tf, "body.tf")?;
        let listings = v1.instruments.listings(None).await?;
        let index: HashMap<String, &Listing> = listings
            .iter()
            .map(|row| (row.instrument.to_string(), row))
            .collect();
        // The Python service fans the instruments out under a
        // concurrency bound; the runs are independent, so this port
        // runs them in selection order and keeps the same outcomes.
        let mut slots = Vec::with_capacity(selected.len());
        for instrument_id in &selected {
            slots.push(
                self.run_instrument(v1, scripts, principal, request, tf, instrument_id, &index)
                    .await,
            );
        }
        let completed: Vec<&Slot> = slots
            .iter()
            .filter(|slot| slot.outcome.result.is_some() && slot.meta.is_some())
            .collect();
        let mut warnings = currency_warnings(request, &completed);
        let mut aggregate = None;
        let mut periods = None;
        if !completed.is_empty() {
            let (from_ms, to_ms) = window_bounds(request, &completed)?;
            let (resolved, calendar_warning) = periods_per_year(request, &completed, to_ms);
            periods = Some(resolved);
            if let Some(warning) = calendar_warning {
                warnings.push(warning);
            }
            aggregate = Some(self.aggregate(request, &completed, from_ms, to_ms, resolved)?);
        }
        Ok(Batch {
            resolution,
            outcomes: slots.into_iter().map(|slot| slot.outcome).collect(),
            aggregate,
            periods_per_year: periods,
            warnings,
        })
    }

    /// Runs one instrument through the unchanged single-run path,
    /// capturing its failure as an error entry (Python
    /// `MultiBacktestService._run_instrument`).
    #[allow(clippy::too_many_arguments)]
    async fn run_instrument(
        &self,
        v1: &Arc<V1>,
        scripts: &Arc<crate::scripts::ScriptsHost>,
        principal: &Principal,
        request: &MultiRunRequest,
        tf: Timeframe,
        instrument_id: &str,
        index: &HashMap<String, &Listing>,
    ) -> Slot {
        let failure = |error: String| Slot {
            outcome: InstrumentOutcome {
                instrument_id: instrument_id.to_owned(),
                result: None,
                error: Some(error),
            },
            meta: None,
        };
        let instrument: Instrument = match instrument_id.parse() {
            Ok(instrument) => instrument,
            Err(_) => return failure("invalid instrument id".into()),
        };
        let Some(listing) = index.get(instrument_id) else {
            return failure(format!("unknown instrument {instrument_id}"));
        };
        let meta = InstrumentMeta {
            venue: instrument.venue().to_string(),
            asset_class: listing.asset_class.clone(),
            market_type: instrument.market_type().to_string(),
            quote: listing.quote.clone(),
        };
        let run_request = ScriptRun {
            version: request.version,
            instrument_id: instrument_id.to_owned(),
            tf: request.tf.clone(),
            limit: request.limit,
            from_ms: request.from_ms,
            to_ms: request.to_ms,
            window_from_ms: None,
            include_open: false,
            inputs: request.inputs.clone(),
            initial_equity: request.initial_equity,
            commission_bps: request.commission_bps,
            slippage_bps: request.slippage_bps,
            strategy_properties: request.strategy_properties.clone(),
            currency_rates: None,
            benchmark_instrument: None,
            persist: false,
        };
        match scripts
            .run(
                v1,
                &principal.tenant_id,
                &request.script_id,
                &run_request,
                tf,
                None,
            )
            .await
        {
            Ok(result) => Slot {
                outcome: InstrumentOutcome {
                    instrument_id: instrument_id.to_owned(),
                    result: Some(result),
                    error: None,
                },
                meta: Some(meta),
            },
            Err(err) => failure(
                err.message()
                    .chars()
                    .take(MAX_INSTRUMENT_ERROR_LEN)
                    .collect(),
            ),
        }
    }

    /// Expands the selection into the final instrument list (Python
    /// `MultiBacktestService._expand`): explicit ids, then the group
    /// expansions, then the watchlist expansions, de-duplicated in that
    /// order.
    async fn expand(
        &self,
        v1: &Arc<V1>,
        principal: &Principal,
        request: &MultiRunRequest,
    ) -> Result<(Vec<String>, Value), V1Error> {
        let explicit: Vec<String> = request.instrument_ids.clone();
        let resolved_at = i64::try_from(v1.clock.now_ms()).unwrap_or(i64::MAX);
        let top_n = request
            .group_top_n
            .and_then(|value| i64::try_from(value).ok());
        let mut groups = Vec::with_capacity(request.group_ids.len());
        for group_id in &request.group_ids {
            let resolver = self.groups.as_ref().ok_or_else(|| {
                V1Error::unsupported(
                    "preset groups are not wired; construct the service with a group resolver",
                )
            })?;
            let members = resolver
                .resolve_members(group_id, top_n, Some(principal))
                .await?;
            groups.push(GroupExpansionBody {
                group_id: group_id.clone(),
                top_n: request.group_top_n,
                instrument_ids: members,
                resolved_at_ms: resolved_at,
            });
        }
        let mut watchlists = Vec::with_capacity(request.watchlist_ids.len());
        for watchlist_id in &request.watchlist_ids {
            let service = self.watchlists.as_ref().ok_or_else(|| {
                V1Error::unsupported(
                    "watchlists are not wired; construct the service with a watchlist resolver",
                )
            })?;
            let list = service.get(principal, watchlist_id).await?;
            watchlists.push(WatchlistExpansionBody {
                watchlist_id: watchlist_id.clone(),
                instrument_ids: list.instrument_ids().cloned().collect(),
                resolved_at_ms: resolved_at,
            });
        }
        let mut pooled: Vec<String> = explicit.clone();
        for group in &groups {
            pooled.extend(group.instrument_ids.clone());
        }
        for watchlist in &watchlists {
            pooled.extend(watchlist.instrument_ids.clone());
        }
        let selected = unique(pooled);
        let resolution = serde_json::to_value(ResolutionBody {
            instrument_ids: explicit,
            groups,
            watchlists,
            selected: selected.clone(),
        })
        .map_err(internal)?;
        Ok((selected, resolution))
    }

    /// Calls the `joseph-backtest-multi` bundle and returns the
    /// aggregate (Python `MultiBacktestService._aggregate`).
    fn aggregate(
        &self,
        request: &MultiRunRequest,
        completed: &[&Slot],
        from_ms: i64,
        to_ms: i64,
        periods_per_year: f64,
    ) -> Result<Value, V1Error> {
        let rows: Vec<Value> = completed
            .iter()
            .map(|slot| instrument_payload(request, slot))
            .collect();
        let meta = serde_json::to_value(MetaBody {
            script_id: request.script_id.clone(),
            tf: request.tf.clone(),
            from_ms,
            to_ms,
            account_currency: request.account_currency.clone(),
            periods_per_year,
            rf: request.rf,
            instruments: rows.len(),
        })
        .map_err(internal)?;
        let payload = json!({
            "from_ms": from_ms,
            "to_ms": to_ms,
            "periods_per_year": periods_per_year,
            "rf": request.rf,
            "account_currency": request.account_currency,
            "meta": meta,
            "instruments": rows,
        });
        match compute_multi_bundle_from_json(&payload.to_string()) {
            Ok(bundle) => Ok(bundle),
            Err(err) => Err(V1Error::validation(format!(
                "multi bundle rejected the request: {err}"
            ))),
        }
    }
}

/// Returns the unique ids of `instrument_ids`, first-seen order
/// (Python `multi_backtest._unique`).
fn unique(instrument_ids: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut unique = Vec::with_capacity(instrument_ids.len());
    for instrument_id in instrument_ids {
        if seen.insert(instrument_id.clone()) {
            unique.push(instrument_id);
        }
    }
    unique
}

/// Collects one warning per quote-currency mismatch (Python
/// `multi_backtest._currency_warnings`): the platform pools equity raw,
/// so a curve quoted in another currency is summed as-is and flagged,
/// never converted.
fn currency_warnings(request: &MultiRunRequest, completed: &[&Slot]) -> Vec<String> {
    let mut warnings = Vec::new();
    let account = request.account_currency.to_lowercase();
    for slot in completed {
        if let Some(meta) = &slot.meta
            && meta.quote.to_lowercase() != account
        {
            warnings.push(format!(
                "{} is quoted in {}; equity is pooled in {} without conversion",
                slot.outcome.instrument_id, meta.quote, request.account_currency
            ));
        }
    }
    warnings
}

/// Anchors the aggregate window on the request or the curves (Python
/// `multi_backtest._window_bounds`).
///
/// # Errors
///
/// Returns 422 when no completed run carries an equity curve and the
/// request carries no window bounds.
fn window_bounds(request: &MultiRunRequest, completed: &[&Slot]) -> Result<(i64, i64), V1Error> {
    let mut starts = Vec::new();
    let mut ends = Vec::new();
    for slot in completed {
        let Some(result) = &slot.outcome.result else {
            continue;
        };
        if result.equity_curve.is_empty() {
            continue;
        }
        let last = result.equity_curve.len() - 1;
        starts.push(result.equity_curve[0].time_ms);
        ends.push(result.equity_curve[last].time_ms);
    }
    let from_ms = request
        .from_ms
        .and_then(|value| i64::try_from(value).ok())
        .or_else(|| starts.iter().min().copied());
    let to_ms = request
        .to_ms
        .and_then(|value| i64::try_from(value).ok())
        .or_else(|| ends.iter().max().copied());
    match (from_ms, to_ms) {
        (Some(from_ms), Some(to_ms)) => Ok((from_ms, to_ms)),
        _ => Err(V1Error::validation(
            "the completed runs carry no equity curve to anchor the aggregate window",
        )),
    }
}

/// Resolves the aggregate's annualisation convention (Python
/// `multi_backtest._periods_per_year`): the unanimous calendar bar count
/// of the completed instruments when every one resolves to it, else
/// the 365-day bars-per-timeframe convention.
fn periods_per_year(
    request: &MultiRunRequest,
    completed: &[&Slot],
    end_ms: i64,
) -> (f64, Option<String>) {
    let tf = parse_tf(&request.tf, "body.tf").unwrap_or(Timeframe::FiveMinutes);
    let mut counts = HashSet::new();
    for slot in completed {
        if let Some(result) = &slot.outcome.result
            && let Some(periods) = calendar_periods_per_year(&result.instrument_id, tf, end_ms)
        {
            counts.insert(periods);
        }
    }
    if counts.len() == 1 {
        let count = *counts.iter().next().unwrap_or(&0);
        return (count as f64, None);
    }
    let bar_seconds = (crate::scripts::duration_ms(tf) / 1000).max(1) as i64;
    // Python rounds; the half-sum division rounds the same way for the
    // positive counts the convention produces.
    let fallback = ((SECONDS_PER_YEAR + bar_seconds / 2) / bar_seconds).max(1);
    let warning = if counts.len() > 1 {
        Some(
            "instruments span different session calendars; annualised on the 24/7 convention"
                .to_owned(),
        )
    } else {
        None
    };
    (fallback as f64, warning)
}

/// Returns the annual bar count on the instrument's session calendar
/// (Python `analytics.calendar_periods_per_year`): None when the
/// calendar cannot answer, so the caller keeps the 365-day convention.
fn calendar_periods_per_year(instrument_id: &str, tf: Timeframe, end_ms: i64) -> Option<i64> {
    let instrument: Instrument = instrument_id.parse().ok()?;
    let calendar = joseph_market_core::calendar::for_instrument(&instrument)?;
    if end_ms < 0 {
        return None;
    }
    let start_ms = end_ms.checked_sub(SECONDS_PER_YEAR * 1000)?;
    if start_ms < 0 {
        return None;
    }
    let bars = calendar.bars_between(tf, start_ms as u64, end_ms as u64);
    if bars > 0 { Some(bars as i64) } else { None }
}

/// Builds one aggregate instrument row from a completed run (Python
/// `multi_backtest._instrument_payload`): the equity curve becomes
/// `[time_ms, equity]` pairs, warm-up nulls are skipped, and the
/// starting equity is the run's own `initial_equity` metric.
fn instrument_payload(request: &MultiRunRequest, slot: &Slot) -> Value {
    let result = slot
        .outcome
        .result
        .as_ref()
        .expect("a completed slot has a result");
    let meta = slot.meta.as_ref().expect("a completed slot has metadata");
    let curve: Vec<Value> = result
        .equity_curve
        .iter()
        .filter_map(|point| point.value.map(|value| json!([point.time_ms, value])))
        .collect();
    let starting = result
        .metrics
        .get("initial_equity")
        .copied()
        .unwrap_or(request.initial_equity);
    json!({
        "instrument_id": result.instrument_id,
        "venue": meta.venue,
        "asset_class": meta.asset_class,
        "market_type": meta.market_type,
        "initial_equity": starting,
        "equity_curve": curve,
        "trades": trade_rows(result),
    })
}

/// Maps the platform's trades onto the crate's trade records (Python
/// `multi_backtest._trade_rows`).
fn trade_rows(result: &ScriptResult) -> Vec<Value> {
    let rows = report_rows(result);
    result
        .trades
        .iter()
        .enumerate()
        .map(|(index, trade)| {
            let open = trade.exit_time_ms.is_none();
            let row = rows
                .as_ref()
                .and_then(|rows| rows.get(index))
                .filter(|row| {
                    row.get("entry_time_ms").and_then(Value::as_i64) == Some(trade.entry_time_ms)
                        && row.get("open").and_then(Value::as_bool).unwrap_or(false) == open
                })
                .copied();
            json!({
                "entry_time_ms": trade.entry_time_ms,
                "exit_time_ms": trade.exit_time_ms,
                "direction": trade.direction.to_lowercase(),
                "quantity": trade.quantity,
                "entry_price": trade.entry_price,
                "exit_price": trade.exit_price,
                "pnl": trade_pnl(trade, row, open),
                "exit_reason": exit_reason(row, open),
                "open": open,
            })
        })
        .collect()
}

/// Reads the Strategy Report's trade rows, when the run carries one
/// (Python `multi_backtest._report_rows`).
fn report_rows(result: &ScriptResult) -> Option<Vec<&serde_json::Map<String, Value>>> {
    let report = result.strategy.as_ref()?.get("report")?;
    let rows = report.get("trades")?.as_array()?;
    rows.iter()
        .map(|row| row.as_object())
        .collect::<Option<Vec<_>>>()
}

/// Supplies one trade's P&L to the crate (Python
/// `multi_backtest._trade_pnl`).
fn trade_pnl(
    trade: &StrategyTrade,
    row: Option<&serde_json::Map<String, Value>>,
    open: bool,
) -> f64 {
    if !open {
        return trade.pnl.unwrap_or(0.0);
    }
    let Some(profit) = row
        .and_then(|row| row.get("profit"))
        .and_then(Value::as_f64)
    else {
        return 0.0;
    };
    if profit.is_finite() { profit } else { 0.0 }
}

/// Derives one trade's exit-reason tag (Python
/// `multi_backtest._exit_reason`): the broker's forced-close fill ids
/// map onto snake-case tags; every other closed exit is a signal exit
/// and an open trade carries the empty tag.
fn exit_reason(row: Option<&serde_json::Map<String, Value>>, open: bool) -> &'static str {
    if open {
        return "";
    }
    let Some(row) = row else {
        return "signal";
    };
    let exit_id = row.get("exit_id").and_then(Value::as_str).unwrap_or("");
    match exit_id {
        "Margin call" => "margin_call",
        "Risk management" => "risk_management",
        _ => "signal",
    }
}
