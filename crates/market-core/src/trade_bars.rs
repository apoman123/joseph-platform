// SPDX-License-Identifier: MIT
//! Seconds candles folded from public trades, ported from the Python
//! service's `joseph.market_data.domain.trade_bars` rule for rule.
//!
//! * OHLC come from the first, last and extreme trade prices of each bucket
//!   (venue time, then arrival order); base volume and quote turnover are
//!   sums (quote is `price * quantity` unless the venue publishes it);
//!   `trade_count` counts trade records and is None when a record
//!   aggregates fills; taker buy volume sums buyer-aggressor quantity and is
//!   None when any trade of the bar has an unknown aggressor.
//! * Bars exist only where trades are known to be complete. A coverage
//!   segment starts at a known instant or, for a stream without backfill,
//!   at the first trade received, whose bucket is then partial and never
//!   emitted.
//! * Empty buckets between two observed trades of one segment become flat,
//!   zero-volume final bars at the previous close. Nothing is filled across
//!   a segment break, before the first trade or after the last one.
//! * A bar becomes final when a trade of a later bucket arrives or when
//!   delivery is proven past its end ([`TradeBarBuilder::finalize_through`]).
//! * Duplicate trade IDs are ignored. A late trade for a final bar re-emits
//!   it with any flat bars whose previous close it changes. Trades older
//!   than the retention window or the segment's coverage are dropped.
//! * Exchange-listed instruments get bars only inside sessions; a print up
//!   to the calendar's closing grace after the close belongs to the
//!   session's last bar.

use crate::{
    calendar::{self, ExchangeCalendar},
    trades::{AggressorSide, RecentIds, Trade, TradeCoverage, sort_trades},
};
use joseph_contracts::{BuyVolumeMethod, Candle, FeedState, Instrument, Source, Timeframe};
use rust_decimal::Decimal;
use std::collections::{BTreeMap, HashMap};

/// Bars kept behind the newest one for late trades, as in Python.
pub const DEFAULT_RETENTION_BARS: u64 = 300;
/// Trade IDs remembered for de-duplication, as in Python.
pub const DEFAULT_DEDUPE_CAPACITY: usize = 50_000;

/// Bar arithmetic of one instrument: the UTC grid or a session calendar.
#[derive(Clone, Copy)]
pub(crate) enum Grid {
    /// A continuous market on the UTC grid.
    Utc(Timeframe),
    /// An exchange-listed instrument on its session calendar.
    Sessions(&'static ExchangeCalendar, Timeframe),
}

impl Grid {
    /// Returns the grid of `instrument` at `timeframe`.
    pub(crate) fn of(instrument: &Instrument, timeframe: Timeframe) -> Self {
        match calendar::for_instrument(instrument) {
            Some(calendar) => Self::Sessions(calendar, timeframe),
            None => Self::Utc(timeframe),
        }
    }

    /// Returns the start of the bar at or before `ts_ms`.
    pub(crate) fn floor(self, ts_ms: u64) -> Option<u64> {
        match self {
            Self::Utc(tf) => tf.floor(ts_ms),
            Self::Sessions(calendar, tf) => calendar.floor(tf, ts_ms),
        }
    }

    /// Returns the first bar start at or after `ts_ms`.
    pub(crate) fn ceil(self, ts_ms: u64) -> Option<u64> {
        match self {
            Self::Utc(tf) => tf.ceil(ts_ms),
            Self::Sessions(calendar, tf) => calendar.ceil(tf, ts_ms),
        }
    }

    /// Returns the exclusive end of the bar starting at `start_ms`.
    pub(crate) fn end_of(self, start_ms: u64) -> Option<u64> {
        match self {
            Self::Utc(tf) => tf.end_of(start_ms),
            Self::Sessions(calendar, tf) => calendar.end_of(tf, start_ms),
        }
    }

    /// Moves the bar start `start_ms` by `bars` bars.
    pub(crate) fn shift(self, start_ms: u64, bars: i64) -> Option<u64> {
        match self {
            Self::Utc(tf) => tf.shift(start_ms, bars),
            Self::Sessions(calendar, tf) => calendar.shift(tf, start_ms, bars),
        }
    }

    /// Counts the bar starts in `[start_ms, end_ms)`.
    pub(crate) fn bars_between(self, start_ms: u64, end_ms: u64) -> u64 {
        match self {
            Self::Utc(tf) => tf.count(start_ms, end_ms).unwrap_or(0),
            Self::Sessions(calendar, tf) => calendar.bars_between(tf, start_ms, end_ms),
        }
    }

    /// Returns the start of the bar holding a trade at `ts_ms`, or None
    /// between sessions outside the closing grace.
    fn bar_of(self, ts_ms: u64) -> Option<u64> {
        let Self::Sessions(calendar, _) = self else {
            return self.floor(ts_ms);
        };
        let start = self.floor(ts_ms)?;
        let end = self.end_of(start)?;
        if ts_ms < end {
            return Some(start);
        }
        let grace = calendar.close_grace_ms();
        (ts_ms < end + grace && !calendar.is_open(end)).then_some(start)
    }

    /// Returns when no further trade can belong to the bar at `start_ms`:
    /// its end, plus the closing grace for a session's last bar.
    fn settled_ms(self, start_ms: u64) -> u64 {
        let end = self.end_of(start_ms).unwrap_or(u64::MAX);
        match self {
            Self::Sessions(calendar, _)
                if calendar.close_grace_ms() > 0 && !calendar.is_open(end) =>
            {
                end.saturating_add(calendar.close_grace_ms())
            }
            _ => end,
        }
    }
}

/// Running aggregate of the trades of one bar.
struct Bucket {
    /// Ordering key (venue time, arrival sequence) of the opening trade.
    open_key: (u64, u64),
    /// Opening price.
    open: Decimal,
    /// Ordering key of the closing trade.
    close_key: (u64, u64),
    /// Closing price.
    close: Decimal,
    /// Highest price.
    high: Decimal,
    /// Lowest price.
    low: Decimal,
    /// Base volume.
    volume: Decimal,
    /// Quote turnover.
    quote: Decimal,
    /// Buyer-aggressor base volume.
    taker: Decimal,
    /// True when a trade had no published aggressor.
    unknown_side: bool,
    /// Trade records.
    count: u64,
    /// True when any record aggregates several fills.
    aggregated: bool,
    /// Newest venue time.
    last_ts: u64,
    /// True once the bar is closed.
    is_final: bool,
}

impl Bucket {
    /// Creates a bucket from its first `trade`, arrived as number `seq`.
    fn first(trade: &Trade, seq: u64) -> Self {
        let key = (trade.ts_ms, seq);
        let mut bucket = Self {
            open_key: key,
            open: trade.price,
            close_key: key,
            close: trade.price,
            high: trade.price,
            low: trade.price,
            volume: Decimal::ZERO,
            quote: Decimal::ZERO,
            taker: Decimal::ZERO,
            unknown_side: false,
            count: 0,
            aggregated: false,
            last_ts: trade.ts_ms,
            is_final: false,
        };
        bucket.add(trade, seq);
        bucket
    }

    /// Folds `trade`, arrived as number `seq`, into the aggregate.
    fn add(&mut self, trade: &Trade, seq: u64) {
        let key = (trade.ts_ms, seq);
        if key < self.open_key {
            self.open_key = key;
            self.open = trade.price;
        }
        if key > self.close_key {
            self.close_key = key;
            self.close = trade.price;
        }
        self.high = self.high.max(trade.price);
        self.low = self.low.min(trade.price);
        self.volume += trade.quantity;
        self.quote += trade.quote_quantity.unwrap_or(trade.price * trade.quantity);
        match trade.side {
            AggressorSide::Buy => self.taker += trade.quantity,
            AggressorSide::Unknown => self.unknown_side = true,
            AggressorSide::Sell => {}
        }
        self.count += 1;
        self.aggregated |= trade.aggregated;
        self.last_ts = self.last_ts.max(trade.ts_ms);
    }
}

/// Values of a bar whose change makes it worth re-emitting.
type EmitKey = (
    Decimal,
    Decimal,
    Decimal,
    Decimal,
    Decimal,
    Option<Decimal>,
    Option<u64>,
    Option<Decimal>,
    bool,
);

/// Returns the emit key of `candle`.
fn emit_key(candle: &Candle) -> EmitKey {
    (
        candle.open,
        candle.high,
        candle.low,
        candle.close,
        candle.base_volume,
        candle.quote_turnover,
        candle.trade_count,
        candle.taker_buy_base_volume,
        candle.is_final,
    )
}

/// Labels stamped on every bar a builder emits.
#[derive(Clone, Copy, Debug)]
pub struct BarLabels {
    /// Provenance label, such as `binance.trades`.
    pub source: Source,
    /// Provenance state.
    pub feed_state: FeedState,
    /// Origin of the aggressor side; None stands for a venue taker flag and
    /// is written `taker` on bars that carry a buy volume, as in Python.
    pub buy_volume_method: Option<BuyVolumeMethod>,
}

/// Incrementally folds one instrument's trades into seconds candles.
pub struct TradeBarBuilder {
    /// Instrument of every trade.
    instrument: Instrument,
    /// Seconds resolution.
    timeframe: Timeframe,
    /// Bar arithmetic of the instrument.
    grid: Grid,
    /// Labels of emitted bars.
    labels: BarLabels,
    /// Bars kept behind the newest one for late trades.
    retention: i64,
    /// Recently seen trade IDs.
    seen: RecentIds,
    /// Buckets by bar start.
    buckets: BTreeMap<u64, Bucket>,
    /// Emit keys of the bars already emitted, by bar start.
    emitted: HashMap<u64, EmitKey>,
    /// Arrival sequence number of the last folded trade.
    seq: u64,
    /// Venue time from which every trade is delivered.
    complete_from: Option<u64>,
    /// Start of the partial bucket of the segment, never emitted.
    partial: Option<u64>,
    /// Trades dropped as older than the coverage or the retention window.
    pub late_dropped: u64,
    /// Trades ignored as already seen.
    pub duplicates: u64,
    /// Trades dropped because no session bar holds them.
    pub out_of_session: u64,
}

impl TradeBarBuilder {
    /// Returns an empty builder of `instrument` at the seconds `timeframe`
    /// emitting bars with `labels`, keeping `retention_bars` (at least one)
    /// behind the newest bar and remembering `dedupe_capacity` trade IDs.
    pub fn new(
        instrument: Instrument,
        timeframe: Timeframe,
        labels: BarLabels,
        retention_bars: u64,
        dedupe_capacity: usize,
    ) -> Self {
        Self {
            grid: Grid::of(&instrument, timeframe),
            instrument,
            timeframe,
            labels,
            retention: i64::try_from(retention_bars.max(1)).unwrap_or(i64::MAX),
            seen: RecentIds::new(dedupe_capacity),
            buckets: BTreeMap::new(),
            emitted: HashMap::new(),
            seq: 0,
            complete_from: None,
            partial: None,
            late_dropped: 0,
            duplicates: 0,
            out_of_session: 0,
        }
    }

    /// Returns the seconds timeframe of the builder.
    pub fn timeframe(&self) -> Timeframe {
        self.timeframe
    }

    /// Starts a new coverage segment from `complete_from_ms`, or from the
    /// next trade when it is unknown, forgetting the previous segment.
    /// Returns the number of open bars discarded.
    pub fn start_segment(&mut self, complete_from_ms: Option<u64>) -> u64 {
        let discarded = self
            .buckets
            .iter()
            .filter(|(start, bucket)| !bucket.is_final && Some(**start) != self.partial)
            .count() as u64;
        self.buckets.clear();
        self.emitted.clear();
        self.complete_from = complete_from_ms;
        self.partial = None;
        if let Some(from) = complete_from_ms
            && let Some(aligned) = self.grid.bar_of(from)
            && aligned != from
        {
            self.partial = Some(aligned);
        }
        discarded
    }

    /// Returns the start of the oldest bar the retention window keeps.
    fn horizon(&self) -> Option<u64> {
        let newest = *self.buckets.keys().next_back()?;
        Some(self.grid.shift(newest, -self.retention).unwrap_or(0))
    }

    /// Folds `trades` in arrival order, stamping bars received at `now_ms`.
    /// Returns the bars whose values or finality changed, ascending; every
    /// bar before the newest one becomes final.
    pub fn add(&mut self, trades: &[Trade], now_ms: u64) -> Vec<Candle> {
        let mut touched = Vec::new();
        for trade in trades {
            if !self.seen.add(&trade.trade_id) {
                self.duplicates += 1;
                continue;
            }
            let bar_start = self.grid.bar_of(trade.ts_ms);
            if self.complete_from.is_none() {
                self.complete_from = Some(trade.ts_ms);
                self.partial = bar_start;
            }
            let Some(start) = bar_start else {
                self.out_of_session += 1;
                continue;
            };
            let too_old = self.horizon().is_some_and(|horizon| start < horizon);
            if self.complete_from.is_some_and(|from| trade.ts_ms < from) || too_old {
                self.late_dropped += 1;
                continue;
            }
            self.seq += 1;
            match self.buckets.get_mut(&start) {
                Some(bucket) => bucket.add(trade, self.seq),
                None => {
                    self.buckets.insert(start, Bucket::first(trade, self.seq));
                }
            }
            touched.push(start);
        }
        if touched.is_empty() {
            return Vec::new();
        }
        let newest = self.buckets.keys().next_back().copied();
        for (start, bucket) in &mut self.buckets {
            if Some(*start) != newest && !bucket.is_final {
                bucket.is_final = true;
                touched.push(*start);
            }
        }
        let emitted = self.emit(touched, now_ms);
        self.evict();
        emitted
    }

    /// Finalizes the bars whose trades are all delivered by venue time
    /// `proven_ms`, stamping them received at `now_ms`. Returns the newly
    /// final bars, ascending.
    pub fn finalize_through(&mut self, proven_ms: u64, now_ms: u64) -> Vec<Candle> {
        let grid = self.grid;
        let mut touched = Vec::new();
        for (start, bucket) in &mut self.buckets {
            if !bucket.is_final && grid.settled_ms(*start) <= proven_ms {
                bucket.is_final = true;
                touched.push(*start);
            }
        }
        if touched.is_empty() {
            return Vec::new();
        }
        self.emit(touched, now_ms)
    }

    /// Returns the real buckets strictly before and after `start`.
    fn neighbors(&self, start: u64) -> (Option<u64>, Option<u64>) {
        let previous = self.buckets.range(..start).next_back().map(|(s, _)| *s);
        let next = self
            .buckets
            .range((std::ops::Bound::Excluded(start), std::ops::Bound::Unbounded))
            .next()
            .map(|(s, _)| *s);
        (previous, next)
    }

    /// Builds the changed bars of the `touched` buckets and their flat runs,
    /// stamped received at `now_ms`.
    fn emit(&mut self, touched: Vec<u64>, now_ms: u64) -> Vec<Candle> {
        let horizon = self.horizon();
        let mut candidates: Vec<u64> = touched.clone();
        for start in touched {
            let (previous, _) = self.neighbors(start);
            for anchor in [previous, Some(start)].into_iter().flatten() {
                let (_, Some(next)) = self.neighbors(anchor) else {
                    continue;
                };
                let Some(mut cursor) = self.grid.shift(anchor, 1) else {
                    continue;
                };
                if let Some(horizon) = horizon
                    && cursor < horizon
                {
                    cursor = horizon;
                }
                while cursor < next {
                    candidates.push(cursor);
                    match self.grid.shift(cursor, 1) {
                        Some(following) if following > cursor => cursor = following,
                        _ => break,
                    }
                }
            }
        }
        candidates.sort_unstable();
        candidates.dedup();
        let mut out = Vec::new();
        for start in candidates {
            let Some(candle) = self.candle_at(start, now_ms) else {
                continue;
            };
            let key = emit_key(&candle);
            if self.emitted.get(&start) == Some(&key) {
                continue;
            }
            self.emitted.insert(start, key);
            out.push(candle);
        }
        out
    }

    /// Builds the bar at `start` from its bucket or as a flat bar, or None
    /// when it is partial or not between two real buckets.
    fn candle_at(&self, start: u64, now_ms: u64) -> Option<Candle> {
        let end = self.grid.end_of(start)?;
        let labels = self.labels;
        let candle = |open: Decimal, high: Decimal, low: Decimal, close: Decimal| Candle {
            instrument_id: self.instrument.clone(),
            timeframe: self.timeframe,
            start_ms: start,
            end_ms: end,
            open: open.normalize(),
            high: high.normalize(),
            low: low.normalize(),
            close: close.normalize(),
            base_volume: Decimal::ZERO,
            quote_turnover: Some(Decimal::ZERO),
            trade_count: Some(0),
            taker_buy_base_volume: Some(Decimal::ZERO),
            taker_buy_method: Some(labels.buy_volume_method.unwrap_or(BuyVolumeMethod::Taker)),
            is_final: true,
            revision: 0,
            source: labels.source,
            feed_state: labels.feed_state,
            received_at_ms: now_ms,
            event_ts_ms: None,
        };
        if let Some(bucket) = self.buckets.get(&start) {
            if Some(start) == self.partial {
                return None;
            }
            return Some(Candle {
                base_volume: bucket.volume.normalize(),
                quote_turnover: Some(bucket.quote.normalize()),
                trade_count: (!bucket.aggregated).then_some(bucket.count),
                taker_buy_base_volume: (!bucket.unknown_side).then(|| bucket.taker.normalize()),
                taker_buy_method: (!bucket.unknown_side)
                    .then(|| labels.buy_volume_method.unwrap_or(BuyVolumeMethod::Taker)),
                is_final: bucket.is_final,
                event_ts_ms: Some(bucket.last_ts),
                ..candle(bucket.open, bucket.high, bucket.low, bucket.close)
            });
        }
        let (Some(previous), Some(_)) = self.neighbors(start) else {
            return None;
        };
        let price = self.buckets.get(&previous)?.close;
        Some(candle(price, price, price, price))
    }

    /// Forgets the buckets and emit keys behind the retention window.
    fn evict(&mut self) {
        let Some(horizon) = self.horizon() else {
            return;
        };
        self.buckets = self.buckets.split_off(&horizon);
        self.emitted.retain(|start, _| *start >= horizon);
    }
}

/// Builds the bars of `coverage` for `instrument` at the seconds
/// `timeframe` with `labels`, received at `now_ms`. Bars ending at or before
/// the coverage end are final; the bar straddling it, if it has trades, is
/// not. An unaligned coverage start makes its bucket partial (omitted).
pub fn bars_from_coverage(
    coverage: &TradeCoverage,
    instrument: &Instrument,
    timeframe: Timeframe,
    labels: BarLabels,
    now_ms: u64,
) -> Vec<Candle> {
    let grid = Grid::of(instrument, timeframe);
    let first = grid.floor(coverage.from_ms).unwrap_or(coverage.from_ms);
    let span = grid.bars_between(first, coverage.to_ms);
    let mut builder = TradeBarBuilder::new(
        instrument.clone(),
        timeframe,
        labels,
        span + 1,
        coverage.trades.len().max(1),
    );
    builder.start_segment(Some(coverage.from_ms));
    let mut out: BTreeMap<u64, Candle> = BTreeMap::new();
    let trades = sort_trades(coverage.trades.clone());
    for candle in builder.add(&trades, now_ms) {
        out.insert(candle.start_ms, candle);
    }
    for candle in builder.finalize_through(coverage.to_ms, now_ms) {
        out.insert(candle.start_ms, candle);
    }
    out.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::str::FromStr;

    /// Parses a contract `Trade` object of the recorded vectors.
    fn trade(value: &Value) -> Trade {
        let decimal = |field: &str| Decimal::from_str(value[field].as_str().unwrap()).unwrap();
        Trade {
            trade_id: value["trade_id"].as_str().unwrap().to_owned(),
            ts_ms: value["venue_event_ts_ms"].as_u64().unwrap(),
            received_at_ms: value["received_at_ms"].as_u64().unwrap(),
            price: decimal("price"),
            quantity: decimal("base_quantity"),
            quote_quantity: value["quote_quantity"]
                .as_str()
                .map(|q| Decimal::from_str(q).unwrap()),
            side: match value["aggressor_side"].as_str().unwrap() {
                "buy" => AggressorSide::Buy,
                "sell" => AggressorSide::Sell,
                _ => AggressorSide::Unknown,
            },
            aggregated: value["is_aggregated"].as_bool().unwrap(),
        }
    }

    /// Returns the trades of a recorded step.
    fn trades(step: &Value) -> Vec<Trade> {
        step["trades"]
            .as_array()
            .unwrap()
            .iter()
            .map(trade)
            .collect()
    }

    /// Returns the labels recorded for `case`.
    fn labels(case: &Value) -> BarLabels {
        BarLabels {
            source: case["source"].as_str().unwrap().parse().unwrap(),
            feed_state: serde_json::from_value(case["feed_state"].clone())
                .unwrap_or(FeedState::Live),
            buy_volume_method: serde_json::from_value(case["buy_volume_method"].clone())
                .unwrap_or(None),
        }
    }

    /// Returns the recorded vectors.
    fn fixture() -> Value {
        serde_json::from_str(include_str!("../fixtures/trade-bars.json")).unwrap()
    }

    /// Replays every incremental case and emits Python's bars step by step.
    #[test]
    fn builds_bars_like_python() {
        for case in fixture()["stream_cases"].as_array().unwrap() {
            let instrument: Instrument =
                serde_json::from_value(case["instrument_id"].clone()).unwrap();
            let timeframe: Timeframe = serde_json::from_value(case["timeframe"].clone()).unwrap();
            let mut builder = TradeBarBuilder::new(
                instrument,
                timeframe,
                labels(case),
                case["retention_bars"].as_u64().unwrap(),
                DEFAULT_DEDUPE_CAPACITY,
            );
            for (index, step) in case["steps"].as_array().unwrap().iter().enumerate() {
                let emitted = match step["op"].as_str().unwrap() {
                    "start_segment" => {
                        let discarded = builder.start_segment(step["complete_from_ms"].as_u64());
                        assert_eq!(discarded, step["discarded"].as_u64().unwrap());
                        continue;
                    }
                    "add" => builder.add(&trades(step), step["now_ms"].as_u64().unwrap()),
                    _ => builder.finalize_through(
                        step["proven_ms"].as_u64().unwrap(),
                        step["now_ms"].as_u64().unwrap(),
                    ),
                };
                assert_eq!(
                    serde_json::to_value(&emitted).unwrap(),
                    step["emitted"],
                    "{} step {index}",
                    case["name"]
                );
            }
            assert_eq!(builder.late_dropped, case["late_dropped"].as_u64().unwrap());
            assert_eq!(builder.duplicates, case["duplicates"].as_u64().unwrap());
            assert_eq!(
                builder.out_of_session,
                case["out_of_session"].as_u64().unwrap()
            );
        }
    }

    /// Builds Python's bars from complete trade intervals.
    #[test]
    fn builds_coverage_bars_like_python() {
        for case in fixture()["coverage_cases"].as_array().unwrap() {
            let instrument: Instrument =
                serde_json::from_value(case["instrument_id"].clone()).unwrap();
            let timeframe: Timeframe = serde_json::from_value(case["timeframe"].clone()).unwrap();
            let coverage = TradeCoverage {
                trades: trades(case),
                from_ms: case["from_ms"].as_u64().unwrap(),
                to_ms: case["to_ms"].as_u64().unwrap(),
            };
            let bars = bars_from_coverage(
                &coverage,
                &instrument,
                timeframe,
                labels(case),
                case["now_ms"].as_u64().unwrap(),
            );
            assert_eq!(
                serde_json::to_value(&bars).unwrap(),
                case["bars"],
                "{}",
                case["name"]
            );
        }
    }
}
