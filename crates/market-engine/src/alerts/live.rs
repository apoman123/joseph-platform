// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Live alert evaluation: alert jobs on the forming bar of the live stream.
//! A port of the Python Market service's `scripts/live_alerts.py`.
//!
//! Jobs whose frequency is only once, once per bar or every time are
//! evaluated on live prices; once-per-bar-close jobs stay with the
//! closed-bar pass of [`super::jobs`]. The engine reads the enabled, active
//! live jobs from the database (on start, every [`REFRESH`] and right after
//! a local save or delete), so it reloads them after a restart and follows
//! edits made through the other Market service. It holds one market
//! subscription per series (instrument and timeframe) with live jobs and
//! drops it when the last job of the series goes away.
//!
//! Cost control:
//!
//! - Price alerts compare decimals on every update of their series.
//! - Script alerts never run per update. Updates only mark their series
//!   dirty; a series runs its scripts at most once per `interval` on the
//!   newest candle (updates in between coalesce), jobs that pin the same
//!   script, version, inputs and history share one run, and at most
//!   `concurrency` script runs execute at a time across all series. The
//!   scripts host's own bounds (worker pool, run time limit, result cache)
//!   still apply to each run.
//!
//! Firing state that must survive a restart (state, last fire, bar of the
//! last fire) is stored on the job; crossing memory starts fresh, so a
//! crossing needs one update after a restart to know which side the price
//! is on.

use super::{
    jobs::{self, AlertJob},
    triggers::{self, Bar, PriceWatch},
};
use crate::{
    api::{V1, error::V1Error},
    scripts::{catalog::is_catalog_id, models::ScriptResult},
};
use futures_util::StreamExt;
use joseph_contracts::{Candle, Instrument, Timeframe};
use joseph_market_core::{MarketError, Series};
use rust_decimal::Decimal;
use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{sync::Semaphore, task::AbortHandle};

/// Time between job reloads from the database.
pub const REFRESH: Duration = Duration::from_secs(5);
/// Wait before resubscribing a failed series.
pub const RETRY: Duration = Duration::from_secs(30);

/// One trigger that fires, before it becomes a signal.
#[derive(Clone, Debug, PartialEq)]
pub struct Fire {
    /// Bar the trigger is on.
    pub bar: Bar,
    /// Condition name (script event name or price operator).
    pub name: String,
    /// Script event message; empty for price alerts.
    pub message: String,
    /// Notification priority.
    pub severity: String,
    /// Signal dedupe key.
    pub key: String,
    /// Source identity recorded on the signal.
    pub source_hash: String,
    /// Feed state of the evaluated bars.
    pub data_source: String,
}

/// A script alert job's run on the live edge.
#[derive(Clone, Debug)]
pub struct LiveRun {
    /// Script output.
    pub result: ScriptResult,
    /// Evaluated bars by start, closed and forming.
    pub bars: BTreeMap<i64, Bar>,
    /// Feed state of the fetched candles.
    pub data_source: String,
}

/// Counters for cost measurements.
#[derive(Debug, Default)]
pub struct Stats {
    /// Candle updates received.
    pub updates: AtomicU64,
    /// Price conditions evaluated.
    pub price_checks: AtomicU64,
    /// Script rounds (one per series and interval at most).
    pub script_rounds: AtomicU64,
    /// Script runs (one per group of identical jobs in a round).
    pub script_runs: AtomicU64,
    /// Script jobs judged on a run.
    pub script_checks: AtomicU64,
    /// Fires handed to the job store.
    pub fires: AtomicU64,
}

impl Stats {
    /// Adds `count` to `counter`.
    fn add(counter: &AtomicU64, count: u64) {
        counter.fetch_add(count, Ordering::Relaxed);
    }

    /// Returns the value of `counter`.
    pub fn get(counter: &AtomicU64) -> u64 {
        counter.load(Ordering::Relaxed)
    }
}

/// A live job with its memory between updates.
#[derive(Debug)]
struct LiveJob {
    /// Owner.
    tenant_id: String,
    /// The job as last stored.
    job: AlertJob,
    /// Configuration identity ([`AlertJob::fingerprint`]).
    fingerprint: String,
    /// Crossing memory of a price alert.
    watch: PriceWatch,
    /// Script alerts: start of the newest bar of the previous run, so an
    /// event on a bar that closed between runs still counts.
    floor_ms: Option<i64>,
    /// Set when the job was edited or deleted while it fired.
    gone: bool,
}

/// State of one subscribed series.
#[derive(Debug, Default)]
struct SeriesState {
    /// Live jobs of the series.
    jobs: Vec<LiveJob>,
    /// Newest candle received.
    latest: Option<Candle>,
    /// Whether script jobs have an update to evaluate.
    dirty: bool,
    /// Whether a script round task runs.
    running: bool,
    /// When the last script round started.
    last_run: Option<Instant>,
    /// Last feed error reported to the series' jobs.
    error: Option<String>,
    /// Set when the series lost its last job.
    closed: bool,
}

/// One subscribed series.
struct SeriesHandle {
    /// Shared state.
    state: Arc<tokio::sync::Mutex<SeriesState>>,
    /// Subscription task.
    task: AbortHandle,
}

/// Evaluates live alert jobs on their series' candle updates.
pub struct LiveAlerts {
    /// Services, market and job store.
    v1: Arc<V1>,
    /// Shortest time between two script rounds of one series.
    interval: Duration,
    /// Wait before resubscribing a failed series.
    retry: Duration,
    /// Bounds the script runs that execute at once.
    runs: Semaphore,
    /// Subscribed series by `(instrument_id, tf)`.
    series: Mutex<HashMap<(String, String), SeriesHandle>>,
    /// Cost counters.
    pub stats: Stats,
}

impl LiveAlerts {
    /// Creates an engine over `v1` whose series run scripts at most once
    /// per `interval`, at most `concurrency` at a time, and resubscribe
    /// after `retry`.
    pub fn new(v1: Arc<V1>, interval: Duration, concurrency: usize, retry: Duration) -> Arc<Self> {
        Arc::new(Self {
            v1,
            interval,
            retry,
            runs: Semaphore::new(concurrency.max(1)),
            series: Mutex::default(),
            stats: Stats::default(),
        })
    }

    /// Starts the engine of `v1` with its alert settings and reloads its
    /// jobs every [`REFRESH`] or when a local save wakes it. Returns None
    /// without an alerts host or a job store.
    pub fn spawn(v1: &Arc<V1>) -> Option<Arc<Self>> {
        let alerts = v1.alerts.as_ref()?;
        v1.scripts.as_ref()?.store.as_ref()?;
        let engine = Self::new(
            v1.clone(),
            alerts.settings.live_interval,
            alerts.settings.live_concurrency,
            RETRY,
        );
        let looping = engine.clone();
        tokio::spawn(async move {
            loop {
                looping.refresh().await;
                let Some(alerts) = looping.v1.alerts.as_ref() else {
                    return;
                };
                let _ = tokio::time::timeout(REFRESH, alerts.live_wake.notified()).await;
            }
        });
        Some(engine)
    }

    /// Stops every series subscription; a later [`Self::refresh`] starts
    /// them again.
    pub fn stop(&self) {
        for (_, handle) in self.lock().drain() {
            handle.task.abort();
        }
    }

    /// Returns the subscribed series as sorted `(instrument_id, tf)` pairs.
    pub fn series(&self) -> Vec<(String, String)> {
        let mut keys: Vec<_> = self.lock().keys().cloned().collect();
        keys.sort();
        keys
    }

    /// Locks the series map.
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<(String, String), SeriesHandle>> {
        self.series
            .lock()
            .expect("live alert series lock is never poisoned")
    }

    /// Wakes the reload loop, after a job was edited while it fired.
    fn wake(&self) {
        if let Some(alerts) = self.v1.alerts.as_ref() {
            alerts.live_wake.notify_one();
        }
    }

    /// Reloads the live jobs and opens or closes series subscriptions.
    pub async fn refresh(self: &Arc<Self>) {
        let Some(store) = self.v1.scripts.as_ref().and_then(|host| host.store.clone()) else {
            return;
        };
        let mut wanted: BTreeMap<(String, String), Vec<(String, AlertJob)>> = BTreeMap::new();
        for (tenant_id, job) in jobs::live_jobs(&store).await {
            wanted
                .entry((job.instrument_id.clone(), job.tf.clone()))
                .or_default()
                .push((tenant_id, job));
        }
        let (kept, dropped) = {
            let mut series = self.lock();
            let dropped: Vec<SeriesHandle> = series
                .extract_if(|key, _| !wanted.contains_key(key))
                .map(|(_, handle)| handle)
                .collect();
            let kept: Vec<_> = series
                .iter()
                .map(|(key, handle)| (key.clone(), handle.state.clone()))
                .collect();
            (kept, dropped)
        };
        for handle in dropped {
            handle.task.abort();
            handle.state.lock().await.closed = true;
        }
        for (key, state) in kept {
            if let Some(jobs) = wanted.remove(&key) {
                let mut state = state.lock().await;
                state.jobs = merge(std::mem::take(&mut state.jobs), jobs);
            }
        }
        for (key, jobs) in wanted {
            let state = Arc::new(tokio::sync::Mutex::new(SeriesState {
                jobs: merge(Vec::new(), jobs),
                ..SeriesState::default()
            }));
            let task = tokio::spawn(self.clone().pump(key.clone(), state.clone()));
            self.lock().insert(
                key,
                SeriesHandle {
                    state,
                    task: task.abort_handle(),
                },
            );
        }
    }

    /// Feeds the updates of series `key` to its jobs in `state`,
    /// resubscribing on failure.
    async fn pump(
        self: Arc<Self>,
        key: (String, String),
        state: Arc<tokio::sync::Mutex<SeriesState>>,
    ) {
        let series = key
            .0
            .parse::<Instrument>()
            .ok()
            .zip(serde_json::from_value::<Timeframe>(key.1.clone().into()).ok())
            .map(|(instrument, timeframe)| Series {
                instrument,
                timeframe,
            });
        loop {
            let failure = match series
                .clone()
                .map(|series| self.v1.market.subscribe(series))
            {
                None => Some("invalid alert series".to_owned()),
                Some(Err(err)) => Some(err.to_string()),
                Some(Ok(mut stream)) => loop {
                    match stream.next().await {
                        Some(Ok(candle)) => {
                            if state.lock().await.error.is_some() {
                                self.report(&state, None).await;
                            }
                            self.on_candle(&state, candle).await;
                        }
                        // Fell behind: resubscribe at once.
                        Some(Err(MarketError::SnapshotRequired)) => break None,
                        Some(Err(err)) => break Some(err.to_string()),
                        None => break Some("the live stream ended".to_owned()),
                    }
                },
            };
            if let Some(error) = failure {
                self.report(&state, Some(model_clip(&error))).await;
                tokio::time::sleep(self.retry).await;
            }
        }
    }

    /// Stores a feed `error` on (or clears it from) the jobs in `state`.
    async fn report(&self, state: &tokio::sync::Mutex<SeriesState>, error: Option<String>) {
        let Some(store) = self.v1.scripts.as_ref().and_then(|host| host.store.clone()) else {
            return;
        };
        let now = self.v1.clock.now_ms() as i64;
        let mut state = state.lock().await;
        state.error.clone_from(&error);
        for live in &mut state.jobs {
            if live.job.last_error != error {
                jobs::report(&store, now, &live.tenant_id, &live.job, error.clone()).await;
                live.job.last_error.clone_from(&error);
            }
        }
    }

    /// Evaluates the price jobs in `state` on `candle` and schedules its
    /// script jobs.
    async fn on_candle(
        self: &Arc<Self>,
        state: &Arc<tokio::sync::Mutex<SeriesState>>,
        candle: Candle,
    ) {
        Stats::add(&self.stats.updates, 1);
        let Some(store) = self.v1.scripts.as_ref().and_then(|host| host.store.clone()) else {
            return;
        };
        let bar = jobs::bar_of(&candle);
        let data_source = serde_json::to_value(candle.feed_state)
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default();
        let now = self.v1.clock.now_ms() as i64;
        let mut guard = state.lock().await;
        if guard.closed {
            return;
        }
        guard.latest = Some(candle);
        let mut dirty = false;
        for live in &mut guard.jobs {
            if live.job.state != "active" {
                continue;
            }
            if triggers::expired(live.job.expires_ms, now) {
                jobs::expire(&store, now, &live.tenant_id, &live.job).await;
                live.job.state = "expired".into();
            } else if live.job.condition == "price" {
                if let Some(fire) = self.price_fire(live, &bar, now, &data_source) {
                    self.commit(live, vec![fire]).await;
                }
            } else {
                dirty = true;
            }
        }
        guard.jobs.retain(|live| !live.gone);
        if dirty {
            guard.dirty = true;
            if !guard.running {
                guard.running = true;
                tokio::spawn(self.clone().script_rounds(state.clone()));
            }
        }
    }

    /// Evaluates price alert `live` on `bar` at `now`; returns its fire.
    fn price_fire(
        &self,
        live: &mut LiveJob,
        bar: &Bar,
        now: i64,
        data_source: &str,
    ) -> Option<Fire> {
        Stats::add(&self.stats.price_checks, 1);
        let job = &live.job;
        let price = job.price.as_ref()?;
        let (total, divisor) = triggers::source_value(&price.source, bar);
        let hit = live.watch.observe(
            &price.operator,
            total,
            price.level() * Decimal::from(divisor),
        );
        // A bar that closed before the job was saved (a stream replaying
        // history on connect) only tells the side the price is on.
        if !hit || bar.end_ms <= job.last_processed_ms {
            return None;
        }
        if !triggers::should_fire(
            &job.frequency,
            bar.start_ms,
            now,
            job.fired_bar_ms,
            job.last_fired_ms,
        ) {
            return None;
        }
        let base = format!("price|{}|{}", live.tenant_id, job.job_id);
        let key = match job.frequency.as_str() {
            "only_once" => format!("{base}|once|{}", job.last_processed_ms),
            "once_per_bar" => format!("{base}|bar|{}|{}", job.last_processed_ms, bar.start_ms),
            _ => format!("{base}|tick|{now}"),
        };
        Some(Fire {
            bar: bar.clone(),
            name: price.operator.clone(),
            message: String::new(),
            severity: "INFO".into(),
            key,
            source_hash: job.source_hash.clone().unwrap_or_default(),
            data_source: data_source.to_owned(),
        })
    }

    /// Runs the script jobs in `state` while updates keep arriving.
    async fn script_rounds(self: Arc<Self>, state: Arc<tokio::sync::Mutex<SeriesState>>) {
        loop {
            let wait = {
                let guard = state.lock().await;
                guard.last_run.map_or(Duration::ZERO, |last| {
                    self.interval.saturating_sub(last.elapsed())
                })
            };
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
            let (candle, groups) = {
                let mut guard = state.lock().await;
                let latest = guard.latest.clone();
                let (true, false, Some(candle)) = (guard.dirty, guard.closed, latest) else {
                    guard.running = false;
                    return;
                };
                guard.dirty = false;
                guard.last_run = Some(Instant::now());
                let mut groups: BTreeMap<String, Vec<(String, AlertJob)>> = BTreeMap::new();
                for live in &guard.jobs {
                    let job = &live.job;
                    if job.condition != "script" || job.state != "active" {
                        continue;
                    }
                    let script_id = job.script_id.clone().unwrap_or_default();
                    let owner = if is_catalog_id(&script_id) {
                        ""
                    } else {
                        &live.tenant_id
                    };
                    let config = serde_json::to_string(&(
                        &job.script_id,
                        job.version,
                        &job.inputs,
                        job.history_bars,
                    ))
                    .unwrap_or_default();
                    groups
                        .entry(format!("{owner}|{config}"))
                        .or_default()
                        .push((live.tenant_id.clone(), job.clone()));
                }
                (candle, groups)
            };
            Stats::add(&self.stats.script_rounds, 1);
            for members in groups.into_values() {
                self.run_group(&state, &members, &candle).await;
            }
        }
    }

    /// Runs the script `members` share on `candle` and judges each job's
    /// events.
    async fn run_group(
        &self,
        state: &tokio::sync::Mutex<SeriesState>,
        members: &[(String, AlertJob)],
        candle: &Candle,
    ) {
        let (Some(host), Some((tenant_id, job))) = (self.v1.scripts.as_ref(), members.first())
        else {
            return;
        };
        let Some(store) = host.store.clone() else {
            return;
        };
        let run = {
            let Ok(_permit) = self.runs.acquire().await else {
                return;
            };
            Stats::add(&self.stats.script_runs, 1);
            jobs::live_run(&self.v1, host, tenant_id, job, candle).await
        };
        let now = self.v1.clock.now_ms() as i64;
        let mut guard = state.lock().await;
        for (tenant_id, member) in members {
            let Some(live) = guard
                .jobs
                .iter_mut()
                .find(|live| live.tenant_id == *tenant_id && live.job.job_id == member.job_id)
            else {
                continue;
            };
            // A plot condition naming a plot the script lacks fails the
            // job, not the run its group shares.
            let outcome = run
                .as_ref()
                .map_err(|err| err.message().to_owned())
                .and_then(|run| {
                    Stats::add(&self.stats.script_checks, 1);
                    script_fires(live, run, now).map_err(|err| err.message().to_owned())
                });
            match outcome {
                Err(message) => {
                    let error = Some(model_clip(&message));
                    if live.job.last_error != error {
                        jobs::report(&store, now, tenant_id, &live.job, error.clone()).await;
                        live.job.last_error = error;
                    }
                }
                Ok(fires) => {
                    if !fires.is_empty() {
                        self.commit(live, fires).await;
                    } else if live.job.last_error.is_some() {
                        jobs::report(&store, now, tenant_id, &live.job, None).await;
                        live.job.last_error = None;
                    }
                }
            }
        }
        guard.jobs.retain(|live| !live.gone);
    }

    /// Hands `fires` of `live` to the job store and keeps the stored firing
    /// state; a job edited or deleted meanwhile is dropped until the next
    /// reload.
    async fn commit(&self, live: &mut LiveJob, fires: Vec<Fire>) {
        Stats::add(&self.stats.fires, fires.len() as u64);
        let Some(store) = self.v1.scripts.as_ref().and_then(|host| host.store.clone()) else {
            return;
        };
        let now = self.v1.clock.now_ms() as i64;
        match jobs::fire(&store, now, &live.tenant_id, &live.job, &fires).await {
            Some(stored) => live.job = stored,
            None => {
                live.gone = true;
                self.wake();
            }
        }
    }
}

/// Merges reloaded `jobs` into the `current` live jobs: a job keeps its
/// memory unless it was saved again (a new fingerprint).
fn merge(current: Vec<LiveJob>, jobs: Vec<(String, AlertJob)>) -> Vec<LiveJob> {
    let mut known: HashMap<(String, String), LiveJob> = current
        .into_iter()
        .map(|live| ((live.tenant_id.clone(), live.job.job_id.clone()), live))
        .collect();
    jobs.into_iter()
        .map(|(tenant_id, job)| {
            let fingerprint = job.fingerprint();
            match known.remove(&(tenant_id.clone(), job.job_id.clone())) {
                Some(mut live) if live.fingerprint == fingerprint => {
                    live.job = job;
                    live
                }
                _ => LiveJob {
                    tenant_id,
                    job,
                    fingerprint,
                    watch: PriceWatch::default(),
                    floor_ms: None,
                    gone: false,
                },
            }
        })
        .collect()
}

/// Clips an error to the 400 characters a job shows.
fn model_clip(text: &str) -> String {
    super::model::clip(text, 400)
}

/// Selects the events of live `run` that fire for script job `live` at
/// `now` (Python `_script_fires`).
fn script_fires(live: &mut LiveJob, run: &LiveRun, now: i64) -> Result<Vec<Fire>, V1Error> {
    let Some(&newest) = run.bars.keys().next_back() else {
        return Ok(Vec::new());
    };
    let floor = live.floor_ms.unwrap_or(newest);
    live.floor_ms = Some(newest);
    let job = &live.job;
    let script_id = job.script_id.clone().unwrap_or_default();
    let pin = if is_catalog_id(&script_id) {
        format!("0:{}", run.result.source_hash)
    } else {
        job.version.to_string()
    };
    let mut fires = Vec::new();
    for event in &triggers::study_events(job.study.as_ref(), &run.result)? {
        let Some(bar) = run.bars.get(&event.time_ms) else {
            continue;
        };
        if event.time_ms < floor || bar.end_ms <= job.last_processed_ms {
            continue;
        }
        // A Pine alert() event's own frequency judges it (Python
        // `effective_frequency(stored.frequency, event.freq)`).
        let frequency = triggers::effective_frequency(&job.frequency, event.freq.as_deref());
        if (frequency == "once_per_bar_close" && !bar.is_final)
            || (frequency == "every_time" && event.time_ms != newest)
        {
            continue;
        }
        if !triggers::should_fire(
            frequency,
            event.time_ms,
            now,
            job.fired_bar_ms,
            job.last_fired_ms,
        ) {
            continue;
        }
        let suffix = match frequency {
            "only_once" => format!("|once:{}", job.last_processed_ms),
            "once_per_bar" => format!("|bar:{}", job.last_processed_ms),
            "every_time" => format!("|tick:{now}"),
            _ => String::new(),
        };
        fires.push(Fire {
            bar: bar.clone(),
            name: event.name.clone(),
            message: event.message.clone(),
            severity: event.severity.clone(),
            key: format!(
                "python|{}|{}|{pin}|{}|{}{suffix}",
                live.tenant_id, job.job_id, event.name, event.time_ms
            ),
            source_hash: run.result.source_hash.clone(),
            data_source: run.data_source.clone(),
        });
        if job.frequency == "only_once" {
            break;
        }
    }
    Ok(fires)
}

/// Tests how script events fire on the live edge.
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Returns a bar starting at `start_ms`, final or forming.
    fn bar(start_ms: i64, is_final: bool) -> Bar {
        Bar {
            start_ms,
            end_ms: start_ms + 60_000,
            open: Decimal::ONE,
            high: Decimal::ONE,
            low: Decimal::ONE,
            close: Decimal::ONE,
            volume: Decimal::ONE,
            is_final,
        }
    }

    /// Returns a live run whose one alert event, on the forming bar, has
    /// the Pine frequency `freq`.
    fn run(freq: Option<&str>) -> LiveRun {
        let mut event = json!({"name": "alert", "message": "m", "time_ms": 60_000,
                               "severity": "INFO", "source": "alert"});
        if let Some(freq) = freq {
            event["freq"] = json!(freq);
        }
        let result = serde_json::from_value(json!({
            "script_id": "pine-alert", "version": 1, "kind": "alert", "source_hash": "h",
            "instrument_id": "mock:perp:BTCUSD", "tf": "1m", "bars_count": 2,
            "feed_state": "DEMO", "data_source": "mock", "complete": true, "overlay": true,
            "plots": [], "fills": [], "equity_curve": [], "metrics": {}, "alerts": [event],
        }))
        .expect("result");
        LiveRun {
            result,
            bars: BTreeMap::from([(0, bar(0, true)), (60_000, bar(60_000, false))]),
            data_source: "DEMO".into(),
        }
    }

    /// Returns a live once-per-bar-close job.
    fn live_job() -> LiveJob {
        let job: AlertJob = serde_json::from_value(json!({
            "script_id": "pine-alert", "version": 1, "instrument_id": "mock:perp:BTCUSD",
            "tf": "1m", "job_id": "job-1", "created_at_ms": 0, "last_processed_ms": 0,
            "frequency": "once_per_bar_close", "enabled": true,
        }))
        .expect("job");
        LiveJob {
            tenant_id: "tenant-a".into(),
            job,
            fingerprint: String::new(),
            watch: PriceWatch::default(),
            floor_ms: None,
            gone: false,
        }
    }

    /// A Pine `alert()` event with its own `freq` of `all` fires on the
    /// forming bar of a once-per-bar-close job; without one it waits for
    /// the bar to close.
    #[test]
    fn pine_alert_frequency_overrides_the_job() {
        assert!(
            script_fires(&mut live_job(), &run(None), 70_000)
                .expect("fires")
                .is_empty()
        );
        let fires = script_fires(&mut live_job(), &run(Some("all")), 70_000).expect("fires");
        assert_eq!(fires.len(), 1);
        assert!(fires[0].key.contains("|tick:70000"), "{}", fires[0].key);
    }
}
