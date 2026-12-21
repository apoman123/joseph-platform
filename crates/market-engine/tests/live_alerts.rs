// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Live alert jobs on a mocked live stream, the Rust twin of the Python
//! service's `tests/integration/scripts/test_live_alerts.py`: frequencies,
//! expiry, a restart, the closed-bar price pass, script alerts on the
//! forming bar and shared script runs. History comes from the DEMO venue;
//! each live update is pushed by the test. Script jobs run the catalog
//! scripts of the Market service's Python environment (skipped without one
//! unless `JOSEPH_REQUIRE_PYTHON_COMPAT=1`).

mod alerts_support;
mod support;

use alerts_support::{memory_store, python_worker};
use futures_util::future::BoxFuture;
use joseph_contracts::{Candle, FeedState, Instrument, Source, Timeframe};
use joseph_market_core::{
    CandleStream, Capabilities, HistoryWindow, Market, MarketDataPort, MarketError, Series,
};
use joseph_market_engine::{
    alerts::{
        AlertsHost, Senders,
        jobs::{self, AlertJob},
        live::{LiveAlerts, Stats},
        settings::AlertSettings,
    },
    api::{V1, V1Options, auth::Principal, instruments::StaticDirectory, snapshot::SnapshotPort},
    demo::{self, DemoVenue},
    scripts::{ScriptsHost, ScriptsSettings, python::WorkerSettings},
};
use joseph_market_store::{SignalFilter, SignalStore, SqlStore};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use support::TestClock;
use tokio::sync::mpsc;

/// A minute boundary; the clock starts ten seconds into this bar.
const START_MS: u64 = 1_795_277_520_000;
/// DEMO instrument of every job.
const INSTRUMENT: &str = "mock:perp:BTCUSD";
/// Tenant of every job.
const TENANT: &str = "t1";

/// The DEMO venue's history with live updates pushed by the test.
struct PushedFeed {
    /// History and capabilities.
    demo: Arc<DemoVenue>,
    /// Streams waiting for the next connection, by `{instrument}@{tf}`.
    streams: Mutex<HashMap<String, mpsc::Receiver<Result<Candle, MarketError>>>>,
}

impl PushedFeed {
    /// Queues a stream for the next connection to the job series and
    /// returns its sender.
    fn stream(&self) -> mpsc::Sender<Result<Candle, MarketError>> {
        let (sender, receiver) = mpsc::channel(256);
        self.streams
            .lock()
            .unwrap()
            .insert(format!("{INSTRUMENT}@1m"), receiver);
        sender
    }
}

impl MarketDataPort for PushedFeed {
    /// Serves the DEMO venue's series.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        self.demo.capabilities(instrument)
    }

    /// Reports the DEMO provenance.
    fn history_provenance(&self, series: &Series) -> (FeedState, Source) {
        self.demo.history_provenance(series)
    }

    /// Returns the DEMO bars of `window`.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        self.demo.history(window)
    }

    /// Hands out the pushed stream of `series`, or one that never yields.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        let name = format!("{}@{}", series.instrument, series.timeframe);
        let next = self.streams.lock().unwrap().remove(&name);
        Box::pin(async move {
            let stream: CandleStream = match next {
                Some(mut receiver) => Box::pin(async_stream::stream! {
                    while let Some(item) = receiver.recv().await {
                        yield item;
                    }
                    std::future::pending::<()>().await;
                }),
                None => Box::pin(futures_util::stream::pending()),
            };
            Ok(stream)
        })
    }
}

/// Services, store, clock and feed of one test.
struct Harness {
    /// V1 services with the scripts and alerts hosts.
    v1: Arc<V1>,
    /// Job and signal store.
    store: Arc<SqlStore>,
    /// Service clock.
    clock: Arc<TestClock>,
    /// Live updates.
    feed: Arc<PushedFeed>,
}

impl Harness {
    /// Starts the services on an in-memory store; None without Python.
    async fn start() -> Option<Self> {
        let command = python_worker()?;
        let clock = TestClock::at(START_MS + 10_000);
        let demo = Arc::new(DemoVenue::new(clock.clone(), demo::STREAM_INTERVAL));
        let feed = Arc::new(PushedFeed {
            demo: demo.clone(),
            streams: Mutex::default(),
        });
        let store = memory_store().await;
        let settings = ScriptsSettings::with_worker(WorkerSettings {
            command,
            env: Vec::new(),
            processes: 1,
            timeout: Duration::from_secs(120),
            startup: Duration::from_secs(300),
        });
        let scripts = ScriptsHost::start(settings, Some(store.clone()))
            .await
            .unwrap();
        let alerts =
            AlertsHost::with_senders(AlertSettings::default(), store.clone(), Senders::default())
                .unwrap();
        let v1 = V1::new(
            Market::new(feed.clone(), clock.clone()),
            clock.clone(),
            V1Options {
                venues: vec![joseph_contracts::Venue::Mock],
                instruments: Arc::new(StaticDirectory::new(demo.listings(START_MS))),
                snapshots: Some(demo as Arc<dyn SnapshotPort>),
                scripts: Some(scripts),
                alerts: Some(alerts),
                ..V1Options::default()
            },
        );
        Some(Self {
            v1,
            store,
            clock,
            feed,
        })
    }

    /// Returns a live engine that runs script rounds without a pause.
    fn engine(&self) -> Arc<LiveAlerts> {
        LiveAlerts::new(self.v1.clone(), Duration::ZERO, 2, Duration::from_secs(30))
    }

    /// Saves an enabled one-minute job of `fields`.
    async fn save(&self, fields: Value) -> AlertJob {
        let mut body = json!({"instrument_id": INSTRUMENT, "tf": "1m", "enabled": true});
        body.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let principal = Principal {
            tenant_id: TENANT.into(),
            user_id: "u1".into(),
            scopes: BTreeSet::new(),
        };
        let host = self.v1.scripts.as_ref().unwrap();
        jobs::save(
            &self.v1,
            host,
            &principal,
            body.to_string().as_bytes(),
            None,
        )
        .await
        .unwrap()
    }

    /// Reads job `job_id` as stored.
    async fn job(&self, job_id: &str) -> AlertJob {
        let principal = Principal {
            tenant_id: TENANT.into(),
            user_id: "u1".into(),
            scopes: BTreeSet::new(),
        };
        jobs::list(self.v1.scripts.as_ref().unwrap(), &principal)
            .await
            .unwrap()
            .into_iter()
            .find(|job| job.job_id == job_id)
            .unwrap()
    }

    /// Returns the tenant's alert signals, newest first.
    async fn signals(&self) -> Vec<Value> {
        let filter = SignalFilter {
            kinds: vec!["CUSTOM_ALERT".into()],
            limit: 500,
            ..SignalFilter::default()
        };
        self.store
            .query(TENANT, &filter)
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.body)
            .collect()
    }

    /// Advances the clock by `delta_ms`.
    fn advance(&self, delta_ms: u64) {
        self.clock.0.fetch_add(delta_ms, Ordering::SeqCst);
    }
}

/// Builds a forming one-minute DEMO candle starting at `start_ms`.
fn candle(close: &str, start_ms: u64) -> Candle {
    Candle {
        instrument_id: INSTRUMENT.parse().unwrap(),
        timeframe: Timeframe::Minute,
        start_ms,
        end_ms: start_ms + 60_000,
        open: close.parse().unwrap(),
        high: close.parse().unwrap(),
        low: close.parse().unwrap(),
        close: close.parse().unwrap(),
        base_volume: "1".parse().unwrap(),
        quote_turnover: None,
        trade_count: None,
        taker_buy_base_volume: None,
        taker_buy_method: None,
        is_final: false,
        revision: 0,
        source: Source::MOCK,
        feed_state: FeedState::Demo,
        received_at_ms: start_ms,
        event_ts_ms: None,
    }
}

/// Waits until `counter` reaches `count`.
async fn reach(counter: &AtomicU64, count: u64) {
    for _ in 0..500 {
        if Stats::get(counter) >= count {
            // Let the update's fires and script rounds finish.
            tokio::time::sleep(Duration::from_millis(30)).await;
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("counter stayed at {}", Stats::get(counter));
}

/// Pushes `candles` one at a time on `sender`, waiting for each.
async fn push(
    engine: &LiveAlerts,
    sender: &mpsc::Sender<Result<Candle, MarketError>>,
    candles: &[Candle],
) {
    for candle in candles {
        let next = Stats::get(&engine.stats.updates) + 1;
        sender.send(Ok(candle.clone())).await.unwrap();
        reach(&engine.stats.updates, next).await;
    }
}

/// Checks that a crossing up fires once with the filled message, triggers
/// the job and releases the series.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_once_price_alert_fires_once_then_releases_its_feed() {
    let Some(harness) = Harness::start().await else {
        return;
    };
    let job = harness
        .save(json!({
            "condition": "price",
            "price": {"operator": "crossing_up", "value": "100"},
            "frequency": "only_once",
            "message": "{{ticker}} crossed {{close}} on {{exchange}}\nmore",
        }))
        .await;
    assert_eq!(job.title, "Price crossing up 100");
    let sender = harness.feed.stream();
    let engine = harness.engine();
    engine.refresh().await;
    assert_eq!(engine.series(), [(INSTRUMENT.to_owned(), "1m".to_owned())]);
    push(
        &engine,
        &sender,
        &[candle("101", START_MS), candle("99", START_MS)],
    )
    .await;
    assert!(harness.signals().await.is_empty());
    harness.advance(500);
    push(&engine, &sender, &[candle("101.50", START_MS)]).await;
    let fired = harness.signals().await;
    assert_eq!(fired.len(), 1);
    assert_eq!(fired[0]["message"], "BTCUSD crossed 101.5 on MOCK\nmore");
    assert_eq!(fired[0]["strategy_id"], "price-alert");
    assert_eq!(fired[0]["condition"], "crossing_up");
    assert_eq!(fired[0]["bar_start_ms"], START_MS);
    let stored = harness.job(&job.job_id).await;
    assert_eq!((stored.state.as_str(), stored.emitted), ("triggered", 1));
    assert_eq!(stored.last_fired_ms, Some(START_MS as i64 + 10_500));
    push(
        &engine,
        &sender,
        &[candle("99", START_MS), candle("102", START_MS)],
    )
    .await;
    assert_eq!(harness.signals().await.len(), 1);
    engine.refresh().await;
    assert!(engine.series().is_empty());
}

/// Checks that once per bar fires once in each bar across a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn once_per_bar_fires_once_per_bar_across_a_restart() {
    let Some(harness) = Harness::start().await else {
        return;
    };
    let job = harness
        .save(json!({
            "condition": "price",
            "price": {"operator": "greater_than", "value": "100"},
            "frequency": "once_per_bar",
        }))
        .await;
    let sender = harness.feed.stream();
    let engine = harness.engine();
    engine.refresh().await;
    push(
        &engine,
        &sender,
        &[candle("101", START_MS), candle("102", START_MS)],
    )
    .await;
    assert_eq!(harness.signals().await.len(), 1);
    harness.advance(60_000);
    let next = START_MS + 60_000;
    push(&engine, &sender, &[candle("99", next), candle("103", next)]).await;
    assert_eq!(harness.signals().await.len(), 2);
    engine.stop();
    let sender = harness.feed.stream();
    let restarted = harness.engine();
    restarted.refresh().await;
    push(&restarted, &sender, &[candle("104", next)]).await;
    assert_eq!(harness.signals().await.len(), 2);
    harness.advance(60_000);
    push(&restarted, &sender, &[candle("105", START_MS + 120_000)]).await;
    assert_eq!(harness.signals().await.len(), 3);
    let stored = harness.job(&job.job_id).await;
    assert_eq!((stored.emitted, stored.state.as_str()), (3, "active"));
    assert_eq!(stored.fired_bar_ms, Some(START_MS as i64 + 120_000));
}

/// Checks that every time repeats while the condition holds, at most once
/// a second.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_time_fires_at_most_once_a_second() {
    let Some(harness) = Harness::start().await else {
        return;
    };
    harness
        .save(json!({
            "condition": "price",
            "price": {"operator": "less_than", "value": "100"},
            "frequency": "every_time",
        }))
        .await;
    let sender = harness.feed.stream();
    let engine = harness.engine();
    engine.refresh().await;
    let mut fires = Vec::new();
    for (step, close) in [
        (0, "99"),
        (400, "98"),
        (600, "97"),
        (100, "101"),
        (1_000, "96"),
    ] {
        harness.advance(step);
        push(&engine, &sender, &[candle(close, START_MS)]).await;
        fires.push(harness.signals().await.len());
    }
    assert_eq!(fires, [1, 1, 2, 2, 3]);
}

/// Checks that live and bar-close jobs become Expired.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn expired_jobs_stop_live_and_on_closed_bars() {
    let Some(harness) = Harness::start().await else {
        return;
    };
    let expires = START_MS + 15_000;
    let live = harness
        .save(json!({
            "condition": "price",
            "price": {"operator": "greater_than", "value": "0"},
            "frequency": "every_time",
            "expires_ms": expires,
        }))
        .await;
    let closing = harness
        .save(json!({
            "condition": "price",
            "price": {"operator": "greater_than", "value": "0"},
            "expires_ms": expires,
        }))
        .await;
    let sender = harness.feed.stream();
    let engine = harness.engine();
    engine.refresh().await;
    harness.advance(6_000);
    push(&engine, &sender, &[candle("10", START_MS)]).await;
    assert!(harness.signals().await.is_empty());
    assert_eq!(harness.job(&live.job_id).await.state, "expired");
    assert_eq!(jobs::run_once(&harness.v1).await, 0);
    assert_eq!(harness.job(&closing.job_id).await.state, "expired");
}

/// Checks that a bar-close price alert fires once for each closed bar.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bar_close_price_alert_judges_closed_bars() {
    let Some(harness) = Harness::start().await else {
        return;
    };
    let above = harness
        .save(json!({
            "condition": "price",
            "price": {"operator": "greater_than", "value": "0"},
            "message": "{{close}}",
        }))
        .await;
    let below = harness
        .save(json!({
            "condition": "price",
            "price": {"operator": "less_than", "value": "0"},
        }))
        .await;
    harness.advance(180_000);
    assert_eq!(jobs::run_once(&harness.v1).await, 3);
    let fired = harness.signals().await;
    assert_eq!(fired.len(), 3);
    for signal in &fired {
        assert_eq!(signal["condition"], "greater_than");
        assert!(signal["bar_close_ms"].as_u64().unwrap() <= START_MS + 190_000);
        assert!(signal["message"].as_str().unwrap().parse::<f64>().unwrap() > 0.0);
    }
    assert_eq!(jobs::run_once(&harness.v1).await, 0);
    assert_eq!(harness.job(&above.job_id).await.emitted, 3);
    assert_eq!(harness.job(&below.job_id).await.emitted, 0);
}

/// Checks that an alert script sees the forming bar and fires once in it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn script_alert_fires_on_the_forming_bar() {
    let Some(harness) = Harness::start().await else {
        return;
    };
    let job = harness
        .save(json!({
            "script_id": "builtin:channel",
            "version": 0,
            "history_bars": 20,
            "inputs": {"lower": 0, "upper": 1e12, "condition": "inside"},
            "frequency": "once_per_bar",
            "message": "{{ticker}} {{interval}} at {{close}}",
        }))
        .await;
    let sender = harness.feed.stream();
    let engine = harness.engine();
    engine.refresh().await;
    push(&engine, &sender, &[candle("123.5", START_MS)]).await;
    reach(&engine.stats.script_checks, 1).await;
    let fired = harness.signals().await;
    assert_eq!(fired.len(), 1, "{fired:?}");
    assert_eq!(fired[0]["bar_start_ms"], START_MS);
    assert_eq!(fired[0]["message"], "BTCUSD 1m at 123.5");
    assert_eq!(fired[0]["strategy_id"], "builtin:channel");
    harness.advance(1_000);
    push(&engine, &sender, &[candle("124", START_MS)]).await;
    reach(&engine.stats.script_checks, 2).await;
    assert_eq!(harness.signals().await.len(), 1);
    assert_eq!(harness.job(&job.job_id).await.emitted, 1);
}

/// Checks that many updates and jobs of one script cost one run per round.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn script_rounds_coalesce_updates_and_share_runs() {
    let Some(harness) = Harness::start().await else {
        return;
    };
    for _ in 0..3 {
        harness
            .save(json!({
                "script_id": "builtin:channel",
                "version": 0,
                "history_bars": 20,
                "inputs": {"lower": 0, "upper": 1e12, "condition": "inside"},
                "frequency": "once_per_bar",
            }))
            .await;
    }
    let sender = harness.feed.stream();
    let engine = LiveAlerts::new(
        harness.v1.clone(),
        Duration::from_millis(500),
        2,
        Duration::from_secs(30),
    );
    engine.refresh().await;
    for index in 0..20 {
        harness.advance(10);
        sender
            .send(Ok(candle(&format!("{}", 100 + index), START_MS)))
            .await
            .unwrap();
    }
    reach(&engine.stats.updates, 20).await;
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let rounds = Stats::get(&engine.stats.script_rounds);
    assert!((1..=4).contains(&rounds), "{rounds}");
    assert_eq!(Stats::get(&engine.stats.script_runs), rounds);
    assert_eq!(Stats::get(&engine.stats.script_checks), 3 * rounds);
    assert_eq!(harness.signals().await.len(), 3);
}

/// Returns the fields of a script alert on the built-in anchored VWAP (plot `VWAP`)
/// with study condition `study`.
fn vwap(study: Value) -> Value {
    json!({
        "script_id": "builtin:anchored_vwap",
        "version": 0,
        "history_bars": 20,
        "inputs": {},
        "study": study,
    })
}

/// Checks that a study plot compared with a value fires once per closed
/// bar, and that the job keeps its title, study and sound.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plot_condition_fires_on_closed_bars() {
    let Some(harness) = Harness::start().await else {
        return;
    };
    let mut fields = vwap(
        json!({"kind": "plot", "plot": "VWAP", "operator": "greater_than",
                                "value": "0"}),
    );
    fields["sound"] = json!({"tone": "harp", "repeat": 2});
    let job = harness.save(fields).await;
    assert_eq!(job.title, "Anchored VWAP: VWAP greater than 0");
    let stored = serde_json::to_value(&job).unwrap();
    assert_eq!(
        stored["study"],
        json!({"kind": "plot", "plot": "VWAP", "operator": "greater_than", "value": "0"})
    );
    assert_eq!(stored["sound"], json!({"tone": "harp", "repeat": 2}));
    let never = harness
        .save(vwap(
            json!({"kind": "plot", "plot": "VWAP", "operator": "less_than",
                         "other_plot": "VWAP"}),
        ))
        .await;
    harness.advance(180_000);
    assert_eq!(jobs::run_once(&harness.v1).await, 3);
    let fired = harness.signals().await;
    assert_eq!(fired.len(), 3);
    for signal in &fired {
        assert_eq!(signal["condition"], "greater_than");
        assert_eq!(signal["message"], "VWAP greater than 0");
    }
    assert_eq!(harness.job(&job.job_id).await.emitted, 3);
    assert_eq!(harness.job(&never.job_id).await.emitted, 0);
}

/// Checks that a plot the study does not draw shows as the job's error,
/// on closed bars and live.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn missing_plot_is_the_jobs_error() {
    let Some(harness) = Harness::start().await else {
        return;
    };
    let study = json!({"kind": "plot", "plot": "EMA", "operator": "crossing", "value": "1"});
    let job = harness.save(vwap(study.clone())).await;
    harness.advance(120_000);
    assert_eq!(jobs::run_once(&harness.v1).await, 0);
    let stored = harness.job(&job.job_id).await;
    assert_eq!(
        stored.last_error.as_deref(),
        Some("the script has no plot named \"EMA\"")
    );
    assert_eq!(stored.emitted, 0);
    let mut fields = vwap(study);
    fields["frequency"] = json!("every_time");
    let live = harness.save(fields).await;
    let sender = harness.feed.stream();
    let engine = harness.engine();
    engine.refresh().await;
    push(&engine, &sender, &[candle("123.5", START_MS + 120_000)]).await;
    reach(&engine.stats.script_checks, 1).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        harness.job(&live.job_id).await.last_error.as_deref(),
        Some("the script has no plot named \"EMA\"")
    );
}

/// Checks that, live, an indicator's plot point on the forming bar counts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plot_condition_fires_on_the_forming_bar() {
    let Some(harness) = Harness::start().await else {
        return;
    };
    let mut fields = vwap(
        json!({"kind": "plot", "plot": "VWAP", "operator": "greater_than",
                                "value": "0"}),
    );
    fields["frequency"] = json!("once_per_bar");
    harness.save(fields).await;
    let sender = harness.feed.stream();
    let engine = harness.engine();
    engine.refresh().await;
    push(&engine, &sender, &[candle("123.5", START_MS)]).await;
    reach(&engine.stats.script_checks, 1).await;
    let fired = harness.signals().await;
    assert_eq!(fired.len(), 1, "{fired:?}");
    assert_eq!(fired[0]["bar_start_ms"], START_MS);
    assert_eq!(fired[0]["message"], "VWAP greater than 0");
    harness.advance(1_000);
    push(&engine, &sender, &[candle("124", START_MS)]).await;
    reach(&engine.stats.script_checks, 2).await;
    assert_eq!(harness.signals().await.len(), 1);
}

/// Measures price checks per update and the script runs of a hot series,
/// as recorded in docs/scripting/ALERTS.md (run with `--ignored
/// --nocapture`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "cost measurement"]
async fn live_alert_costs() {
    let Some(harness) = Harness::start().await else {
        return;
    };
    for index in 0..1_000 {
        let operator = ["greater_than", "less_than", "crossing"][index % 3];
        let value = if operator == "greater_than" {
            "1000000000"
        } else {
            "-1"
        };
        harness
            .save(json!({
                "condition": "price",
                "price": {"operator": operator, "value": value},
                "frequency": (["every_time", "once_per_bar"][index % 2]),
            }))
            .await;
    }
    let sender = harness.feed.stream();
    let engine = harness.engine();
    engine.refresh().await;
    let updates = 200;
    let started = Instant::now();
    for index in 0..updates {
        sender
            .send(Ok(candle(&format!("{}", 100 + index % 7), START_MS)))
            .await
            .unwrap();
    }
    while Stats::get(&engine.stats.price_checks) < 1_000 * updates {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let price = started.elapsed();
    engine.stop();
    let mut scripted = None;
    for _ in 0..20 {
        scripted = Some(
            harness
                .save(json!({
                    "script_id": "builtin:channel",
                    "version": 0,
                    "history_bars": 300,
                    "inputs": {"lower": 0, "upper": 1e12, "condition": "inside"},
                    "frequency": "every_time",
                }))
                .await,
        );
    }
    let host = harness.v1.scripts.as_ref().unwrap();
    let scripted = scripted.unwrap();
    let started = Instant::now();
    for _ in 0..5 {
        jobs::live_run(
            &harness.v1,
            host,
            TENANT,
            &scripted,
            &candle("100", START_MS),
        )
        .await
        .unwrap();
    }
    let run = started.elapsed() / 5;
    let sender = harness.feed.stream();
    let hot = LiveAlerts::new(
        harness.v1.clone(),
        Duration::from_secs(1),
        2,
        Duration::from_secs(30),
    );
    hot.refresh().await;
    let started = Instant::now();
    for index in 0..100 {
        harness.advance(20);
        sender
            .send(Ok(candle(&format!("{}", 100 + index), START_MS)))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let script = started.elapsed();
    println!(
        "price: {updates} updates x 1000 jobs in {:.2} s = {:.2} us per check\nscript run (300 \
         bars, forming bar): {:.1} ms\nscripts: 100 updates x 20 jobs in {:.2} s: {} rounds, {} \
         runs, {} checks (2000 without batching)",
        price.as_secs_f64(),
        price.as_secs_f64() * 1e6 / (1_000 * updates) as f64,
        run.as_secs_f64() * 1e3,
        script.as_secs_f64(),
        Stats::get(&hot.stats.script_rounds),
        Stats::get(&hot.stats.script_runs),
        Stats::get(&hot.stats.script_checks),
    );
}
