// SPDX-License-Identifier: MIT
//! Shared harness of the v1 contract tests: a fixed clock, a scripted
//! provider, a local server and the contract JSON Schemas.

#![allow(dead_code)]

use axum::Router;
use futures_util::future::BoxFuture;
use joseph_contracts::{Candle, FeedState, Instrument, MarketType, Source, Timeframe, Venue};
use joseph_market_core::{
    CandleStream, Capabilities, Clock, HistoryWindow, LiveMode, MarketDataPort, MarketError, Series,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};
use tokio::{net::TcpListener, sync::mpsc, task::JoinHandle};

/// Fixed service time of the Python goldens.
pub const NOW_MS: u64 = 1_795_277_530_000;

/// Adjustable UTC clock.
pub struct TestClock(pub AtomicU64);

impl TestClock {
    /// Creates a clock reading `now_ms`.
    pub fn at(now_ms: u64) -> Arc<Self> {
        Arc::new(Self(AtomicU64::new(now_ms)))
    }
}

impl Clock for TestClock {
    /// Returns the stored UTC epoch milliseconds.
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// Provider of Binance series that serves stored bars and scripted streams.
#[derive(Default)]
pub struct ScriptedProvider {
    /// Bars returned by history requests, filtered to each window.
    pub bars: Mutex<Vec<Candle>>,
    /// Windows requested so far, as `(from_ms, to_ms)`.
    pub requests: Mutex<Vec<(u64, u64)>>,
    /// Streams handed out by `connect`, by `{instrument}@{timeframe}`.
    pub streams: Mutex<HashMap<String, mpsc::Receiver<Result<Candle, MarketError>>>>,
    /// Number of upstream connections opened.
    pub connections: AtomicUsize,
}

impl ScriptedProvider {
    /// Queues a live stream for the next connection to the series
    /// `{instrument}@{timeframe}` named by `series` and returns its sender.
    pub fn stream(&self, series: &str) -> mpsc::Sender<Result<Candle, MarketError>> {
        let (sender, receiver) = mpsc::channel(64);
        self.streams
            .lock()
            .unwrap()
            .insert(series.to_owned(), receiver);
        sender
    }
}

impl MarketDataPort for ScriptedProvider {
    /// Serves Binance spot and perpetual series at every timeframe.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        if instrument.venue() != Venue::Binance
            || !matches!(
                instrument.market_type(),
                MarketType::Spot | MarketType::Perp
            )
        {
            return Err(MarketError::InvalidRequest("unrouted venue"));
        }
        Ok(Capabilities {
            timeframes: &Timeframe::KLINES,
            history_page: 5_000,
            live: LiveMode::NativeWebSocket,
        })
    }

    /// Reports live Binance REST provenance.
    fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
        (FeedState::Live, Source::BINANCE_REST)
    }

    /// Returns the stored bars of the window's series inside the window.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        self.requests
            .lock()
            .unwrap()
            .push((window.from_ms, window.to_ms));
        let rows: Vec<Candle> = self
            .bars
            .lock()
            .unwrap()
            .iter()
            .filter(|bar| {
                bar.instrument_id == window.series.instrument
                    && bar.timeframe == window.series.timeframe
                    && bar.start_ms >= window.from_ms
                    && bar.start_ms < window.to_ms
            })
            .cloned()
            .collect();
        let keep = usize::try_from(window.limit).unwrap();
        let skip = rows.len().saturating_sub(keep);
        Box::pin(async move { Ok(rows.into_iter().skip(skip).collect()) })
    }

    /// Hands out the scripted stream of `series`, or one that never yields.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        self.connections.fetch_add(1, Ordering::SeqCst);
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

/// Builds a Binance bar of `instrument` at `timeframe` starting at
/// `start_ms` with `close`, closed when `is_final`.
pub fn bar(
    instrument: &str,
    timeframe: Timeframe,
    start_ms: u64,
    close: &str,
    is_final: bool,
) -> Candle {
    Candle {
        instrument_id: instrument.parse().unwrap(),
        timeframe,
        start_ms,
        end_ms: timeframe.end_of(start_ms).unwrap(),
        open: "100.5".parse().unwrap(),
        high: "101".parse().unwrap(),
        low: "99.25".parse().unwrap(),
        close: close.parse().unwrap(),
        base_volume: "12.5".parse().unwrap(),
        quote_turnover: Some("1256.25".parse().unwrap()),
        trade_count: Some(42),
        taker_buy_base_volume: None,
        taker_buy_method: None,
        is_final,
        revision: 0,
        source: Source::BINANCE_REST,
        feed_state: FeedState::Live,
        received_at_ms: start_ms + 1,
        event_ts_ms: None,
    }
}

/// Serves `app` on an ephemeral loopback port.
pub async fn serve(app: Router) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, task)
}

/// The contract JSON Schemas, registered under their `$id`s.
pub struct Contracts {
    /// Registry of the common, market, stream, scripts, signal and watchlist
    /// schemas.
    registry: jsonschema::Registry<'static>,
}

impl Contracts {
    /// Loads the schemas from `joseph-terminal/packages/contracts/schemas`.
    pub fn load() -> Self {
        let dir = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../joseph-terminal/packages/contracts/schemas"
        );
        let mut builder = jsonschema::Registry::new();
        for name in [
            "common",
            "market",
            "stream",
            "python-scripts",
            "signal",
            "watchlist",
            "screener",
        ] {
            let text = std::fs::read_to_string(format!("{dir}/{name}.schema.json")).unwrap();
            let schema: Value = serde_json::from_str(&text).unwrap();
            let id = schema["$id"].as_str().unwrap().to_owned();
            builder = builder.add(id, schema).unwrap();
        }
        Self {
            registry: builder.prepare().unwrap(),
        }
    }

    /// Asserts that `value` is a valid `definition` of the `schema` file
    /// (`common`, `market`, `stream`, `python-scripts`, `signal`,
    /// `watchlist` or `screener`),
    /// reporting every violation.
    pub fn assert_valid(&self, schema: &str, definition: &str, value: &Value) {
        let reference =
            format!("https://schemas.joseph.local/v1/{schema}.schema.json#/$defs/{definition}");
        let validator = jsonschema::options()
            .with_registry(&self.registry)
            .build(&json!({"$ref": reference}))
            .unwrap();
        let errors: Vec<String> = validator
            .iter_errors(value)
            .map(|err| format!("{} at {}", err, err.instance_path()))
            .collect();
        assert!(
            errors.is_empty(),
            "{definition} violations: {errors:?}\n{value:#}"
        );
    }
}

/// Removes the random `trace_id` from an error `body`, checking it exists.
pub fn without_trace(mut body: Value) -> Value {
    if let Some(object) = body.as_object_mut()
        && object.contains_key("code")
    {
        assert!(object.remove("trace_id").is_some_and(|id| id.is_string()));
    }
    body
}
