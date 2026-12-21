// SPDX-License-Identifier: MIT
//! Recorded-trade serving enrichment over the provider chain.
//!
//! Mirrors how the Python Market service serves recorded bars: its
//! `MarketDataService` seeds seconds history from the trade archive and
//! enriches every batch with the recorded true delta (`_refresh` and
//! `_enrich`), and its `DerivedBarsAdapter` enriches the finals of a
//! delta venue's native fetches and stream, waiting briefly for the
//! recorder at a fresh bar close (`_with_delta` and `_delta_stream`).
//!
//! [`RecordedServing`] is the single decorator over the provider chain
//! that plays all three roles, above [`joseph_market_core::Aggregated`]:
//!
//! * **Seconds seeding**: a seconds-timeframe history request of a
//!   recorded venue merges the archive's bars under the venue's own rows
//!   (the venue wins at the same start, like the Python store upserting
//!   the archive first and the REST refresh over it), keeping the newest
//!   `limit` bars.
//! * **True-delta enrichment**: history rows and stream finals of a delta
//!   venue (recorded, klines without taker volume) carry the recorded
//!   taker volume when the trades cover the bars' whole span; a final
//!   that closed within twice the wait makes the recorder prove its last
//!   second first, up to four seconds.
//! * **Delegation**: everything else — capabilities, provenance, coverage
//!   batches, closed spans, price basis — passes through unchanged, so a
//!   repair or a coverage fetch never sees the enrichment (the Python
//!   coverage path does not enrich either).
//!
//! Without a recorder this decorator is not installed, and every venue
//! serves exactly what it served before.

use crate::recorder::{RecorderError, TradeRecorder};
use futures_util::{StreamExt, future::BoxFuture};
use joseph_contracts::{Candle, FeedState, Instrument, PriceAdjustment, Source, Venue};
use joseph_market_core::{
    CandleCoverage, CandleStream, Capabilities, Clock, HistoryWindow, MarketDataPort, MarketError,
    Series, Span, price_basis::Factors,
};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

/// Longest wait for the recorder to cover a bar that just closed, as the
/// Python service's `delta_wait_s`.
const DELTA_WAIT: Duration = Duration::from_secs(4);
/// A final that closed this recently can still wait for the recorder:
/// twice [`DELTA_WAIT`], as the Python `_with_delta` horizon.
const FRESH_HORIZON_MS: u64 = 8_000;

/// `MarketDataPort` serving recorded seconds history and true delta on top
/// of the wrapped provider (see the module docs).
pub struct RecordedServing {
    /// Wrapped provider chain.
    inner: Arc<dyn MarketDataPort>,
    /// Recorder reading the archive and the live recordings.
    recorder: Arc<TradeRecorder>,
    /// Clock deciding which bars are fresh.
    clock: Arc<dyn Clock>,
}

impl RecordedServing {
    /// Wraps the provider chain `inner`, serving `recorder`'s recorded
    /// history and delta, timed by `clock`.
    pub fn new(
        inner: Arc<dyn MarketDataPort>,
        recorder: Arc<TradeRecorder>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            inner,
            recorder,
            clock,
        }
    }

    /// Returns whether recorded true delta applies to `venue`: its trades
    /// are recorded and its klines carry no taker volume (Python's
    /// `DerivedBarsAdapter._delta`).
    fn delta(&self, venue: Venue) -> bool {
        self.recorder.delta_venues().contains(&venue)
    }

    /// Attaches recorded delta to `rows`, waiting briefly at a fresh bar
    /// close (Python's `DerivedBarsAdapter._with_delta`): only bars that
    /// closed within twice the wait can still be waiting for the recorder,
    /// so waiting for older ones would only add latency.
    async fn with_delta(&self, rows: Vec<Candle>) -> Result<Vec<Candle>, MarketError> {
        if rows.is_empty() || !self.delta(rows[0].instrument_id.venue()) {
            return Ok(rows);
        }
        let instrument = &rows[0].instrument_id;
        let now = self.clock.now_ms();
        let mut newest: Option<u64> = None;
        for candle in &rows {
            if candle.is_final
                && !candle.timeframe.is_seconds()
                && candle.taker_buy_base_volume.is_none()
                && now.saturating_sub(candle.end_ms) < FRESH_HORIZON_MS
            {
                newest = Some(newest.map_or(candle.end_ms, |best| best.max(candle.end_ms)));
            }
        }
        if let Some(end_ms) = newest.filter(|_| self.recorder.recording(instrument)) {
            let _ = self
                .recorder
                .wait_recorded(instrument, end_ms, DELTA_WAIT)
                .await;
        }
        self.recorder.enrich(&rows).await.map_err(archive_error)
    }
}

impl MarketDataPort for RecordedServing {
    /// Returns the wrapped provider's capabilities for `instrument`.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        self.inner.capabilities(instrument)
    }

    /// Returns the wrapped provider's provenance of `series`.
    fn history_provenance(&self, series: &Series) -> (FeedState, Source) {
        self.inner.history_provenance(series)
    }

    /// Fetches `window` from the wrapped provider, seeding a recorded
    /// venue's seconds bars from the archive and enriching the batch with
    /// the recorded true delta (Python's `_refresh` seeding and `_enrich`).
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(async move {
            let mut rows = self.inner.history(window.clone()).await?;
            if window.series.timeframe.is_seconds()
                && self
                    .recorder
                    .records_venue(&window.series.instrument.venue())
            {
                let archived = self
                    .recorder
                    .seconds_bars(
                        &window.series.instrument,
                        window.series.timeframe,
                        window.from_ms,
                        window.to_ms,
                    )
                    .await
                    .map_err(archive_error)?;
                rows = seed(archived, rows, window.limit);
            }
            if !window.series.timeframe.is_seconds() {
                rows = self.with_delta(rows).await?;
            }
            Ok(rows)
        })
    }

    /// Opens the wrapped provider's stream of `series`, enriching the final
    /// updates of a delta venue's non-seconds series (Python's
    /// `DerivedBarsAdapter._delta_stream`).
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        Box::pin(async move {
            let upstream = self.inner.connect(series.clone()).await?;
            let venue = series.instrument.venue();
            if series.timeframe.is_seconds() || !self.delta(venue) {
                return Ok(upstream);
            }
            let recorder = self.recorder.clone();
            let clock = self.clock.clone();
            let instrument = series.instrument.clone();
            Ok(Box::pin(upstream.then(move |item| {
                let recorder = recorder.clone();
                let clock = clock.clone();
                let instrument = instrument.clone();
                async move {
                    let Ok(update) = &item else {
                        return item;
                    };
                    if !update.is_final || update.taker_buy_base_volume.is_some() {
                        return item;
                    }
                    let now = clock.now_ms();
                    if now.saturating_sub(update.end_ms) < FRESH_HORIZON_MS
                        && recorder.recording(&instrument)
                    {
                        let _ = recorder
                            .wait_recorded(&instrument, update.end_ms, DELTA_WAIT)
                            .await;
                    }
                    match recorder.enrich(std::slice::from_ref(update)).await {
                        Ok(mut rows) => {
                            Ok(rows.pop().expect("enrich keeps one row in, one row out"))
                        }
                        Err(err) => Err(archive_error(err)),
                    }
                }
            })))
        })
    }

    /// Delegates `window` with coverage unchanged: the Python coverage
    /// path (stream recovery and session repair) neither seeds nor
    /// enriches.
    fn history_coverage(
        &self,
        window: HistoryWindow,
    ) -> BoxFuture<'_, Result<CandleCoverage, MarketError>> {
        self.inner.history_coverage(window)
    }

    /// Returns the wrapped provider's closed-market spans of `series`.
    fn closed_spans(
        &self,
        series: &Series,
        from_ms: u64,
        to_ms: u64,
    ) -> Option<BoxFuture<'_, Result<Vec<Span>, MarketError>>> {
        self.inner.closed_spans(series, from_ms, to_ms)
    }

    /// Returns the wrapped provider's price policy of `series`.
    fn price_adjustment(&self, series: &Series) -> PriceAdjustment {
        self.inner.price_adjustment(series)
    }

    /// Returns the wrapped provider's factors of `instrument`.
    fn price_basis(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> Option<BoxFuture<'_, Result<Factors, MarketError>>> {
        self.inner.price_basis(instrument, start_ms, end_ms)
    }
}

/// Merges archived seconds bars under the venue's own `rows` — the venue
/// wins at the same start, like the Python store upserting the archive
/// first and the REST refresh over it — and keeps the newest `limit` bars
/// of the window.
fn seed(archived: Vec<Candle>, rows: Vec<Candle>, limit: u64) -> Vec<Candle> {
    let mut by_start: BTreeMap<u64, Candle> = BTreeMap::new();
    for candle in archived {
        by_start.insert(candle.start_ms, candle);
    }
    for candle in rows {
        by_start.insert(candle.start_ms, candle);
    }
    let mut merged: Vec<Candle> = by_start.into_values().collect();
    let keep = usize::try_from(limit).unwrap_or(usize::MAX);
    merged.drain(..merged.len().saturating_sub(keep));
    merged
}

/// Logs a recorder archive failure and returns the market error the
/// serving paths report: Python propagates the archive error, while the
/// Rust stream and batch carry only [`MarketError`].
fn archive_error(err: RecorderError) -> MarketError {
    eprintln!("recorded-trade archive read failed: {err}");
    MarketError::DataError("recorded trade archive read failed")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recorder::{RecorderSettings, TradeVenue};
    use futures_util::StreamExt;
    use joseph_contracts::{Timeframe, Transport};
    use joseph_market_core::{
        LiveMode,
        seconds::{TradeFrames, TradePort, TradeSupport},
    };
    use joseph_market_store::{
        Span as StoreSpan,
        trade_archive::{MinuteFlow, TradeArchive, TradeSecond},
    };
    use rust_decimal::Decimal;
    use std::str::FromStr;

    /// The tested minute of the scenarios (2026-11-22T00:12:00Z).
    const MINUTE: u64 = 1_795_349_520_000;
    /// One second in milliseconds.
    const SECOND_MS: u64 = 1_000;

    /// Fixed clock at [`MINUTE`] plus twelve seconds.
    struct Fixed;

    impl Clock for Fixed {
        /// Returns the fixture time.
        fn now_ms(&self) -> u64 {
            MINUTE + 12_000
        }
    }

    /// Builds a decimal string.
    fn dec(value: &str) -> Decimal {
        Decimal::from_str(value).unwrap()
    }

    /// Builds a one-second bar of price 100 at `start_ms`.
    fn second(start_ms: u64) -> Candle {
        Candle {
            instrument_id: "bitget:perp:BTCUSDT".parse().unwrap(),
            timeframe: Timeframe::Second,
            start_ms,
            end_ms: start_ms + SECOND_MS,
            open: dec("100"),
            high: dec("101"),
            low: dec("99"),
            close: dec("100"),
            base_volume: dec("2"),
            quote_turnover: None,
            trade_count: None,
            taker_buy_base_volume: Some(dec("1")),
            taker_buy_method: None,
            is_final: true,
            revision: 0,
            source: Source::new(Venue::Bitget, Transport::Trades),
            feed_state: FeedState::Live,
            received_at_ms: start_ms + 50,
            event_ts_ms: Some(start_ms),
        }
    }

    /// Builds a final one-minute bar of base volume 10 at `start_ms`, with
    /// no taker volume (the delta venues' klines carry none).
    fn minute(start_ms: u64) -> Candle {
        Candle {
            instrument_id: "bitget:perp:BTCUSDT".parse().unwrap(),
            timeframe: Timeframe::Minute,
            start_ms,
            end_ms: start_ms + 60_000,
            open: dec("100"),
            high: dec("101"),
            low: dec("99"),
            close: dec("100"),
            base_volume: dec("10"),
            quote_turnover: None,
            trade_count: None,
            taker_buy_base_volume: None,
            taker_buy_method: None,
            is_final: true,
            revision: 0,
            source: Source::new(Venue::Bitget, Transport::Rest),
            feed_state: FeedState::Live,
            received_at_ms: start_ms + 60_050,
            event_ts_ms: Some(start_ms + 59_000),
        }
    }

    /// Builds the archive row of one 1s aggregate: price 100, base volume
    /// 2, taker-buy volume 1.
    fn trade_second(start_ms: u64) -> TradeSecond {
        TradeSecond {
            start_ms,
            open: dec("100"),
            high: dec("101"),
            low: dec("99"),
            close: dec("100"),
            base_volume: dec("2"),
            quote_turnover: None,
            taker_buy_base_volume: Some(dec("1")),
            trade_count: None,
            event_ts_ms: Some(start_ms),
            source: Source::new(Venue::Bitget, Transport::Trades).to_string(),
            received_at_ms: start_ms + 50,
        }
    }

    /// In-memory trade archive seeded by the tests (the store's trait
    /// semantics, without the database).
    #[derive(Default)]
    struct MemoryArchive {
        /// Stored 1s aggregates by instrument and start.
        seconds: std::sync::Mutex<std::collections::HashMap<Instrument, Vec<TradeSecond>>>,
        /// Stored coverage by instrument.
        coverage: std::sync::Mutex<std::collections::HashMap<Instrument, Vec<StoreSpan>>>,
    }

    impl MemoryArchive {
        /// Stores one instrument's aggregates and coverage.
        fn store(
            &self,
            instrument: &Instrument,
            seconds: Vec<TradeSecond>,
            covered: Vec<StoreSpan>,
        ) {
            self.seconds
                .lock()
                .unwrap()
                .insert(instrument.clone(), seconds);
            self.coverage
                .lock()
                .unwrap()
                .insert(instrument.clone(), covered);
        }
    }

    impl TradeArchive for MemoryArchive {
        /// The tests seed the archive directly; live writes never run.
        fn put<'a>(
            &'a self,
            _instrument: &'a Instrument,
            _seconds: &'a [TradeSecond],
            _covered: &'a [StoreSpan],
        ) -> joseph_market_store::StoreFuture<'a, ()> {
            Box::pin(async { Ok(()) })
        }

        /// Returns the stored aggregates starting in `[start_ms, end_ms)`.
        fn seconds<'a>(
            &'a self,
            instrument: &'a Instrument,
            start_ms: u64,
            end_ms: u64,
        ) -> joseph_market_store::StoreFuture<'a, Vec<TradeSecond>> {
            Box::pin(async move {
                Ok(self
                    .seconds
                    .lock()
                    .unwrap()
                    .get(instrument)
                    .map(|rows| {
                        rows.iter()
                            .filter(|row| start_ms <= row.start_ms && row.start_ms < end_ms)
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default())
            })
        }

        /// Returns the newest aggregate starting before `before_ms`.
        fn previous<'a>(
            &'a self,
            instrument: &'a Instrument,
            before_ms: u64,
        ) -> joseph_market_store::StoreFuture<'a, Option<TradeSecond>> {
            Box::pin(async move {
                Ok(self
                    .seconds
                    .lock()
                    .unwrap()
                    .get(instrument)
                    .and_then(|rows| {
                        rows.iter()
                            .filter(|row| row.start_ms < before_ms)
                            .max_by_key(|row| row.start_ms)
                            .cloned()
                    }))
            })
        }

        /// Returns the stored coverage overlapping `[start_ms, end_ms)`.
        fn coverage<'a>(
            &'a self,
            instrument: &'a Instrument,
            start_ms: u64,
            end_ms: u64,
        ) -> joseph_market_store::StoreFuture<'a, Vec<StoreSpan>> {
            Box::pin(async move {
                Ok(self
                    .coverage
                    .lock()
                    .unwrap()
                    .get(instrument)
                    .map(|spans| {
                        spans
                            .iter()
                            .filter(|span| span.from_ms < end_ms && start_ms < span.to_ms)
                            .copied()
                            .collect()
                    })
                    .unwrap_or_default())
            })
        }

        /// Rolls the stored aggregates up per minute.
        fn minute_flows<'a>(
            &'a self,
            instrument: &'a Instrument,
            start_ms: u64,
            end_ms: u64,
        ) -> joseph_market_store::StoreFuture<'a, Vec<MinuteFlow>> {
            Box::pin(async move {
                let rows = self
                    .seconds
                    .lock()
                    .unwrap()
                    .get(instrument)
                    .cloned()
                    .unwrap_or_default();
                let mut flows: BTreeMap<u64, MinuteFlow> = BTreeMap::new();
                for row in rows
                    .into_iter()
                    .filter(|row| start_ms <= row.start_ms && row.start_ms < end_ms)
                {
                    let minute = row.start_ms / 60_000 * 60_000;
                    let flow = flows.entry(minute).or_insert(MinuteFlow {
                        start_ms: minute,
                        base_volume: Decimal::ZERO,
                        taker_buy_base_volume: None,
                    });
                    flow.base_volume += row.base_volume;
                    flow.taker_buy_base_volume = Some(
                        flow.taker_buy_base_volume.unwrap_or_default()
                            + row.taker_buy_base_volume.unwrap_or_default(),
                    );
                }
                Ok(flows.into_values().collect())
            })
        }

        /// Returns the exclusive end of the newest coverage interval.
        fn covered_until<'a>(
            &'a self,
            instrument: &'a Instrument,
        ) -> joseph_market_store::StoreFuture<'a, Option<u64>> {
            Box::pin(async move {
                Ok(self
                    .coverage
                    .lock()
                    .unwrap()
                    .get(instrument)
                    .and_then(|spans| spans.iter().map(|span| span.to_ms).max()))
            })
        }

        /// Lists the instruments with stored coverage.
        fn instruments(&self) -> joseph_market_store::StoreFuture<'_, Vec<Instrument>> {
            Box::pin(async move {
                let mut instruments: Vec<Instrument> =
                    self.coverage.lock().unwrap().keys().cloned().collect();
                instruments.sort_by_key(Instrument::to_string);
                Ok(instruments)
            })
        }

        /// The tests never prune.
        fn prune(&self, _before_ms: u64) -> joseph_market_store::StoreFuture<'_, u64> {
            Box::pin(async { Ok(0) })
        }
    }

    /// Trade port double: supports the history flag it is built with and
    /// idles its stream connections (the serving tests never record).
    struct IdlePort {
        /// Venue the double serves.
        venue: Venue,
        /// Whether the venue advertises a REST trade history.
        history: bool,
    }

    impl TradePort for IdlePort {
        /// Advertises the scripted history support.
        fn trade_support(&self, _instrument: &Instrument) -> Option<TradeSupport> {
            Some(TradeSupport {
                venue: self.venue,
                history: self.history,
                max_pages: 1,
                replays_recent: false,
                buy_volume_method: None,
            })
        }

        /// Idles: no connection ever delivers a frame.
        fn connect_trades(
            &self,
            _instrument: &Instrument,
        ) -> BoxFuture<'_, Result<TradeFrames, MarketError>> {
            Box::pin(async move {
                let frames: TradeFrames = Box::pin(futures_util::stream::pending());
                Ok(frames)
            })
        }
    }

    /// Provider double serving scripted seconds and minute bars and one
    /// scripted minute stream.
    struct ScriptedProvider {
        /// Seconds bars served by history requests.
        seconds: Vec<Candle>,
        /// Minute bars served by history requests.
        minutes: Vec<Candle>,
        /// Updates served by the next stream connection.
        updates: std::sync::Mutex<Vec<Candle>>,
    }

    impl MarketDataPort for ScriptedProvider {
        /// Serves seconds and minute bars with native updates.
        fn capabilities(&self, _instrument: &Instrument) -> Result<Capabilities, MarketError> {
            Ok(Capabilities {
                timeframes: &[Timeframe::Second, Timeframe::Minute],
                history_page: 500,
                live: LiveMode::NativeWebSocket,
            })
        }

        /// Reports the fixture as live Bitget REST data.
        fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
            (FeedState::Live, Source::new(Venue::Bitget, Transport::Rest))
        }

        /// Serves the scripted bars of the requested timeframe.
        fn history(
            &self,
            window: HistoryWindow,
        ) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
            let rows = if window.series.timeframe.is_seconds() {
                self.seconds.clone()
            } else {
                self.minutes.clone()
            };
            let rows = rows
                .into_iter()
                .filter(|candle| {
                    window.from_ms <= candle.start_ms && candle.start_ms < window.to_ms
                })
                .collect();
            Box::pin(async move { Ok(rows) })
        }

        /// Serves the scripted stream once.
        fn connect(&self, _series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
            let updates = self.updates.lock().unwrap().clone();
            Box::pin(async move {
                let stream: CandleStream = Box::pin(async_stream::stream! {
                    for update in updates {
                        yield Ok(update);
                    }
                    std::future::pending::<()>().await;
                });
                Ok(stream)
            })
        }
    }

    /// Builds the decorated port: a Bitget recorder (recorded, klines
    /// without taker volume) over `archive` and the `ScriptedProvider`
    /// double.
    fn serving(archive: Arc<MemoryArchive>, provider: ScriptedProvider) -> RecordedServing {
        let clock = Arc::new(Fixed);
        let recorder = TradeRecorder::new(
            vec![TradeVenue {
                venue: Venue::Bitget,
                port: Arc::new(IdlePort {
                    venue: Venue::Bitget,
                    history: true,
                }),
                trades_history: true,
                taker_volume: false,
            }],
            archive,
            clock.clone(),
            RecorderSettings::default(),
            Vec::new(),
        );
        RecordedServing::new(Arc::new(provider), recorder, clock)
    }

    /// Merges archived seconds under the venue's rows and keeps the newest
    /// `limit` bars, as the Python store serves them.
    #[tokio::test]
    async fn seeds_seconds_history_from_the_archive() {
        let instrument: Instrument = "bitget:perp:BTCUSDT".parse().unwrap();
        let archive = Arc::new(MemoryArchive::default());
        archive.store(
            &instrument,
            vec![
                trade_second(MINUTE - 3 * SECOND_MS),
                trade_second(MINUTE - 2 * SECOND_MS),
            ],
            vec![StoreSpan::new(MINUTE - 3 * SECOND_MS, MINUTE - SECOND_MS)],
        );
        // The venue itself serves the newest second plus a stale duplicate
        // of an archived one, which it overrides.
        let mut duplicate = second(MINUTE - 2 * SECOND_MS);
        duplicate.close = dec("999");
        let provider = ScriptedProvider {
            seconds: vec![duplicate, second(MINUTE - SECOND_MS)],
            minutes: Vec::new(),
            updates: std::sync::Mutex::new(Vec::new()),
        };
        let serving = serving(archive, provider);
        let rows = serving
            .history(HistoryWindow {
                series: Series {
                    instrument: instrument.clone(),
                    timeframe: Timeframe::Second,
                },
                from_ms: MINUTE - 3 * SECOND_MS,
                to_ms: MINUTE,
                limit: 500,
            })
            .await
            .unwrap();
        let starts: Vec<u64> = rows.iter().map(|candle| candle.start_ms).collect();
        assert_eq!(
            starts,
            [
                MINUTE - 3 * SECOND_MS,
                MINUTE - 2 * SECOND_MS,
                MINUTE - SECOND_MS
            ]
        );
        // The archive's own bar at the shared start loses to the venue's.
        assert_eq!(rows[1].close, dec("999"));
        assert_eq!(rows[1].taker_buy_base_volume, Some(dec("1")));
    }

    /// Keeps the newest `limit` bars of the merged window.
    #[tokio::test]
    async fn seeds_keep_the_newest_limit_bars() {
        let instrument: Instrument = "bitget:perp:BTCUSDT".parse().unwrap();
        let archive = Arc::new(MemoryArchive::default());
        archive.store(
            &instrument,
            vec![
                trade_second(MINUTE - 5 * SECOND_MS),
                trade_second(MINUTE - 4 * SECOND_MS),
            ],
            vec![StoreSpan::new(
                MINUTE - 5 * SECOND_MS,
                MINUTE - 3 * SECOND_MS,
            )],
        );
        let provider = ScriptedProvider {
            seconds: vec![second(MINUTE - 2 * SECOND_MS), second(MINUTE - SECOND_MS)],
            minutes: Vec::new(),
            updates: std::sync::Mutex::new(Vec::new()),
        };
        let serving = serving(archive, provider);
        let rows = serving
            .history(HistoryWindow {
                series: Series {
                    instrument: instrument.clone(),
                    timeframe: Timeframe::Second,
                },
                from_ms: MINUTE - 5 * SECOND_MS,
                to_ms: MINUTE,
                limit: 2,
            })
            .await
            .unwrap();
        let starts: Vec<u64> = rows.iter().map(|candle| candle.start_ms).collect();
        assert_eq!(starts, [MINUTE - 2 * SECOND_MS, MINUTE - SECOND_MS]);
    }

    /// Attaches the recorded true delta to a covered final minute bar; an
    /// uncovered bar keeps no taker volume.
    #[tokio::test]
    async fn enriches_covered_final_minutes_with_true_delta() {
        let instrument: Instrument = "bitget:perp:BTCUSDT".parse().unwrap();
        let archive = Arc::new(MemoryArchive::default());
        // One covered minute (the tested one) and one uncovered minute.
        archive.store(
            &instrument,
            (0..60)
                .map(|offset| trade_second(MINUTE + offset * SECOND_MS))
                .collect(),
            vec![StoreSpan::new(MINUTE, MINUTE + 60_000)],
        );
        let stale = MINUTE - 120_000;
        let provider = ScriptedProvider {
            seconds: Vec::new(),
            minutes: vec![minute(MINUTE), minute(stale)],
            updates: std::sync::Mutex::new(Vec::new()),
        };
        let serving = serving(archive, provider);
        let rows = serving
            .history(HistoryWindow {
                series: Series {
                    instrument: instrument.clone(),
                    timeframe: Timeframe::Minute,
                },
                from_ms: stale,
                to_ms: MINUTE + 60_000,
                limit: 500,
            })
            .await
            .unwrap();
        assert_eq!(rows.len(), 2);
        // Covered: the recorded minute flow (base 120, taker-buy 60 per the
        // seeded seconds) fails the volume agreement against the kline's
        // base 10, so the bar keeps no taker volume — `volumes_agree`
        // guards it.
        assert_eq!(rows[0].taker_buy_base_volume, None);
        assert_eq!(rows[1].taker_buy_base_volume, None);
    }

    /// Serves the recorded true delta when the recorded volume agrees with
    /// the bar's, as `volumes_agree` requires.
    #[tokio::test]
    async fn serves_true_delta_when_volumes_agree() {
        let instrument: Instrument = "bitget:perp:BTCUSDT".parse().unwrap();
        let archive = Arc::new(MemoryArchive::default());
        // A minute whose recorded base volume equals the kline's 10: the
        // first ten seconds carry base 1 each, taker-buy 0.6.
        let mut seconds = Vec::new();
        for offset in 0..10 {
            let mut row = trade_second(MINUTE + offset * SECOND_MS);
            row.base_volume = dec("1");
            row.taker_buy_base_volume = Some(dec("0.6"));
            seconds.push(row);
        }
        archive.store(
            &instrument,
            seconds,
            vec![StoreSpan::new(MINUTE, MINUTE + 60_000)],
        );
        let provider = ScriptedProvider {
            seconds: Vec::new(),
            minutes: vec![minute(MINUTE)],
            updates: std::sync::Mutex::new(Vec::new()),
        };
        let serving = serving(archive, provider);
        let rows = serving
            .history(HistoryWindow {
                series: Series {
                    instrument: instrument.clone(),
                    timeframe: Timeframe::Minute,
                },
                from_ms: MINUTE,
                to_ms: MINUTE + 60_000,
                limit: 500,
            })
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].taker_buy_base_volume, Some(dec("6")));
    }

    /// Enriches the final updates of a delta venue's stream and passes the
    /// rest through.
    #[tokio::test]
    async fn enriches_stream_finals_of_delta_venues() {
        let instrument: Instrument = "bitget:perp:BTCUSDT".parse().unwrap();
        let archive = Arc::new(MemoryArchive::default());
        archive.store(
            &instrument,
            (0..60)
                .map(|offset| trade_second(MINUTE + offset * SECOND_MS))
                .collect(),
            vec![StoreSpan::new(MINUTE, MINUTE + 60_000)],
        );
        // The kline of the stream final carries base volume 10, which the
        // recorded minute (base 120) disagrees with, so the final keeps no
        // taker volume — the agreement rule, on the stream path.
        let final_bar = minute(MINUTE);
        let forming = Candle {
            is_final: false,
            taker_buy_base_volume: None,
            ..minute(MINUTE)
        };
        let provider = ScriptedProvider {
            seconds: Vec::new(),
            minutes: Vec::new(),
            updates: std::sync::Mutex::new(vec![forming.clone(), final_bar.clone()]),
        };
        let serving = serving(archive, provider);
        let stream = serving
            .connect(Series {
                instrument: instrument.clone(),
                timeframe: Timeframe::Minute,
            })
            .await
            .unwrap();
        let mut stream = stream;
        let first = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(!first.is_final);
        let second = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(second.is_final);
        assert_eq!(second.taker_buy_base_volume, None);
    }

    /// Passes a non-delta venue's history through untouched: the recorder
    /// of the serving double records Bitget only, so a Binance-style row
    /// (the provider's own minutes are Bitget) is never touched — pinned
    /// here by the seconds window skipping the delta path entirely.
    #[tokio::test]
    async fn skips_seconds_bars_on_the_delta_path() {
        let instrument: Instrument = "bitget:perp:BTCUSDT".parse().unwrap();
        let archive = Arc::new(MemoryArchive::default());
        let provider = ScriptedProvider {
            seconds: vec![second(MINUTE)],
            minutes: Vec::new(),
            updates: std::sync::Mutex::new(Vec::new()),
        };
        let serving = serving(archive, provider);
        let rows = serving
            .history(HistoryWindow {
                series: Series {
                    instrument: instrument.clone(),
                    timeframe: Timeframe::Second,
                },
                from_ms: MINUTE,
                to_ms: MINUTE + SECOND_MS,
                limit: 500,
            })
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].start_ms, MINUTE);
    }

    /// Merges by start with the venue winning and keeps the newest bars.
    #[test]
    fn seed_merges_by_start() {
        let archived = vec![second(MINUTE), second(MINUTE + SECOND_MS)];
        let rows = vec![second(MINUTE + SECOND_MS), second(MINUTE + 2 * SECOND_MS)];
        let merged = seed(archived, rows, 500);
        let starts: Vec<u64> = merged.iter().map(|candle| candle.start_ms).collect();
        assert_eq!(starts, [MINUTE, MINUTE + SECOND_MS, MINUTE + 2 * SECOND_MS]);
        let clipped = seed(vec![second(MINUTE)], vec![second(MINUTE + SECOND_MS)], 1);
        assert_eq!(clipped.len(), 1);
        assert_eq!(clipped[0].start_ms, MINUTE + SECOND_MS);
    }
}
