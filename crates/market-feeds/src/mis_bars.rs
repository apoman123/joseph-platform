// SPDX-License-Identifier: MIT
//! One-minute bars built from periodic exchange snapshots (pure).
//!
//! Ported rule for rule from the Python service's
//! `joseph.market_data.domain.snapshot_bars`. Some exchanges (TWSE's MIS,
//! which also serves TPEx) publish no trade feed, only snapshots of the
//! day's cumulative volume, last price, day high/low and the best quotes.
//! Bars are reconstructed from consecutive snapshots of one trading day:
//!
//! * **Derived trades.** The increase of cumulative volume between two
//!   snapshots is one derived trade. It is *priced* when the newer snapshot
//!   shows a trade at its own data time (`last_price`) or a last trade
//!   stamped inside the interval (`trade_price`/`trade_ms`); otherwise its
//!   price is unknown.
//! * **Attribution.** A derived trade belongs to the bar containing the
//!   instant just before the newer snapshot's data time (the interval's
//!   trades happened before it), clamped to the session open.
//! * **Prices.** Bar open/close/high/low come from priced derived trades in
//!   data-time order. When the day high (low) rises (falls) between two
//!   snapshots of the same bar, that bar's high (low) is the new day
//!   extreme, which is exact; extremes printed between snapshots of
//!   *different* bars cannot be placed and may be missed.
//! * **Volume.** Every derived trade's volume counts, priced or not; a bar
//!   without any priced trade has no prices and is not emitted.
//! * **Buy volume** is classified (quote rule against the previous
//!   snapshot's best bid/ask, tick test fallback) and reported only when
//!   every derived trade of the bar was priced and classified.
//! * **Quiet bars.** When the cumulative volume did not change between two
//!   snapshots, the bars lying entirely between them provably had no trades
//!   and become flat zero-volume bars at the last known price.
//! * **Coverage.** Bars exist only inside coverage segments. A segment
//!   starts at a baseline snapshot (the first of a day, or the first after
//!   a gap longer than `max_gap_ms`), whose volume so far is not attributed;
//!   the bar containing a baseline is partial and omitted.
//! * **Finality.** A bar is final once a snapshot of its segment with a data
//!   time at or after its end has been applied (later volume belongs to
//!   later bars).
//! * **Recording coverage.** Inside a segment, every bar ending by its
//!   newest snapshot has its final attribution, so a minute there without a
//!   bar had no (attributed) trades. [`MisBarBuilder::coverage`] returns
//!   those spans, minus minutes whose volume has no known price (they
//!   traded but are not emitted) and minus bars dropped by the retention.

use crate::classification::LeeReadyClassifier;
use jiff::civil::Date;
use joseph_contracts::{BuyVolumeMethod, Candle, FeedState, Instrument, Source, Timeframe};
use joseph_market_core::{
    Span,
    calendar::{ExchangeCalendar, Session, for_instrument},
    trades::AggressorSide,
};
use rust_decimal::Decimal;
use std::collections::BTreeMap;

/// One-minute bars kept by default; the oldest are dropped past it.
const DEFAULT_RETENTION_BARS: usize = 2_000;
/// Silences between snapshots longer than this start a new coverage
/// segment instead of attributing their volume (five minutes).
const DEFAULT_MAX_GAP_MS: u64 = 300_000;

/// One exchange snapshot of an instrument's trading day.
///
/// Mirrors Python's `snapshot_bars.Snapshot`.
#[derive(Clone, Debug, PartialEq)]
pub struct MisSnapshot {
    /// Exchange-local trading date.
    pub day: Date,
    /// Time of the data, epoch milliseconds (exchange clock).
    pub data_ms: u64,
    /// Day volume so far, in base units (shares).
    pub cumulative_volume: Decimal,
    /// Price of a trade printed exactly at `data_ms`.
    pub last_price: Option<Decimal>,
    /// Price of the latest trade the source reports.
    pub trade_price: Option<Decimal>,
    /// Time of that trade, epoch milliseconds.
    pub trade_ms: Option<u64>,
    /// Official day open.
    pub day_open: Option<Decimal>,
    /// Official day high.
    pub day_high: Option<Decimal>,
    /// Official day low.
    pub day_low: Option<Decimal>,
    /// Best bid.
    pub best_bid: Option<Decimal>,
    /// Best ask.
    pub best_ask: Option<Decimal>,
}

/// Volume traded between two snapshots.
///
/// Mirrors Python's `snapshot_bars.DerivedTrade`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DerivedTrade {
    /// Data time of the newer snapshot, epoch milliseconds.
    pub data_ms: u64,
    /// Base volume.
    pub quantity: Decimal,
    /// Price when known.
    pub price: Option<Decimal>,
    /// Classified side (`Unknown` when unpriced or unclassified).
    pub side: AggressorSide,
}

/// Running state of one bar; mirrors Python's `snapshot_bars._Bar`.
#[derive(Default)]
struct MisBar {
    /// Bar start, epoch milliseconds.
    start_ms: u64,
    /// Open (first priced trade).
    open: Option<Decimal>,
    /// High.
    high: Option<Decimal>,
    /// Low.
    low: Option<Decimal>,
    /// Close (last priced trade).
    close: Option<Decimal>,
    /// Base volume of every derived trade.
    volume: Decimal,
    /// Classified buy volume.
    buy: Decimal,
    /// True when a derived trade was unpriced or unclassified.
    unknown: bool,
    /// Newest data time applied.
    last_data_ms: u64,
}

impl MisBar {
    /// Folds a trade price, as Python's `_Bar.price` does.
    fn price(&mut self, value: Decimal) {
        if self.open.is_none() {
            self.open = Some(value);
        }
        self.close = Some(value);
        self.high = Some(self.high.map_or(value, |high| high.max(value)));
        self.low = Some(self.low.map_or(value, |low| low.min(value)));
    }
}

/// Builds one-minute bars of one instrument from its MIS snapshots.
///
/// Mirrors Python's `snapshot_bars.SnapshotBarBuilder`; the instrument's
/// calendar sets the grid (the XTAI calendar for the two recording venues).
pub struct MisBarBuilder {
    /// Instrument whose sessions set the bar grid.
    instrument: Instrument,
    /// Provenance label of emitted bars.
    source: Source,
    /// Session calendar of the instrument's venue, when it has one.
    calendar: Option<&'static ExchangeCalendar>,
    /// One-minute bars kept; the oldest are dropped past it.
    retention: usize,
    /// Gap longer than this starts a new coverage segment.
    max_gap_ms: u64,
    /// Coverage segments as inclusive `(first, last)` data times.
    segments: Vec<(u64, u64)>,
    /// Bars by start, ascending.
    bars: BTreeMap<u64, MisBar>,
    /// Newest applied snapshot.
    previous: Option<MisSnapshot>,
    /// Last known price of flat quiet bars.
    last_price: Option<Decimal>,
    /// Lee-Ready classifier of the trade sequence.
    classifier: LeeReadyClassifier,
    /// Coverage clips to here after an eviction, when one happened.
    retained_from: Option<u64>,
    /// Snapshots applied.
    applied: u64,
    /// Snapshots ignored (stale, repeated or out of session).
    ignored: u64,
}

impl MisBarBuilder {
    /// Builds an empty builder stamping bars with `source`.
    pub fn new(instrument: Instrument, source: Source) -> Self {
        let calendar = for_instrument(&instrument);
        Self {
            instrument,
            source,
            calendar,
            retention: DEFAULT_RETENTION_BARS,
            max_gap_ms: DEFAULT_MAX_GAP_MS,
            segments: Vec::new(),
            bars: BTreeMap::new(),
            previous: None,
            last_price: None,
            classifier: LeeReadyClassifier::default(),
            retained_from: None,
            applied: 0,
            ignored: 0,
        }
    }

    /// Keeps `retention` one-minute bars, dropping the oldest past it.
    pub fn with_retention_bars(mut self, retention: usize) -> Self {
        self.retention = retention;
        self
    }

    /// Starts a new coverage segment after silences longer than `max_gap_ms`.
    pub fn with_max_gap_ms(mut self, max_gap_ms: u64) -> Self {
        self.max_gap_ms = max_gap_ms;
        self
    }

    /// Returns the instrument the bars are stamped with.
    pub fn instrument(&self) -> &Instrument {
        &self.instrument
    }

    /// Returns the newest applied snapshot (`None` before the first).
    pub fn latest(&self) -> Option<&MisSnapshot> {
        self.previous.as_ref()
    }

    /// Returns the snapshots applied.
    pub fn applied(&self) -> u64 {
        self.applied
    }

    /// Returns the snapshots ignored (stale, repeated or out of session).
    pub fn ignored(&self) -> u64 {
        self.ignored
    }

    /// Returns the coverage segment containing an instant.
    ///
    /// # Args
    ///
    /// - `ts_ms`: instant, epoch milliseconds (typically a bar start).
    ///
    /// # Returns
    ///
    /// `(first, last)` data times of the segment, both inclusive, or None
    /// when no segment contains `ts_ms`.
    pub fn segment_at(&self, ts_ms: u64) -> Option<(u64, u64)> {
        self.segments
            .iter()
            .rev()
            .find(|&&(first, last)| first <= ts_ms && ts_ms <= last)
            .copied()
    }

    /// Returns the spans in which every one-minute bar is known.
    ///
    /// Disjoint ascending spans: the coverage segments, without the minutes
    /// holding volume of unknown price and without the time before the
    /// oldest retained bar (after an eviction). Mirrors Python's
    /// `SnapshotBarBuilder.coverage`.
    pub fn coverage(&self) -> Vec<Span> {
        let calendar = self.calendar;
        let unpriced: Vec<Span> = self
            .bars
            .iter()
            .filter(|(_, bar)| bar.open.is_none())
            .filter_map(|(start, _)| {
                calendar
                    .and_then(|calendar| calendar.end_of(Timeframe::Minute, *start))
                    .map(|end| (*start, end))
            })
            .collect();
        let spans =
            joseph_market_core::coverage::subtract_spans(self.segments.iter().copied(), unpriced);
        match self.retained_from {
            Some(retained_from) => {
                joseph_market_core::coverage::clip_spans(&spans, retained_from, u64::MAX)
            }
            None => spans,
        }
    }

    /// Applies the next snapshot of the instrument.
    ///
    /// Snapshots older than or equal to the newest one (by data time), or
    /// with a falling cumulative volume on the same day, are ignored. A new
    /// trading day starts afresh (its first snapshot is a baseline).
    /// Mirrors Python's `SnapshotBarBuilder.apply`.
    ///
    /// # Args
    ///
    /// - `snapshot`: the snapshot.
    ///
    /// # Returns
    ///
    /// The derived trade when the volume increased inside a session; empty
    /// for an ignored or baseline snapshot, or when no volume was added.
    pub fn apply(&mut self, snapshot: &MisSnapshot) -> Vec<DerivedTrade> {
        let previous = self.previous.clone();
        if let Some(previous) = previous.as_ref()
            && previous.day == snapshot.day
            && (snapshot.data_ms <= previous.data_ms
                || snapshot.cumulative_volume < previous.cumulative_volume)
        {
            self.ignored += 1;
            return Vec::new();
        }
        let Some(previous) = previous else {
            self.baseline(snapshot, true);
            return Vec::new();
        };
        if previous.day != snapshot.day
            || snapshot.data_ms.saturating_sub(previous.data_ms) > self.max_gap_ms
        {
            self.baseline(snapshot, previous.day != snapshot.day);
            return Vec::new();
        }
        let start = self.bar_start(snapshot.data_ms);
        self.previous = Some(snapshot.clone());
        if let Some(last) = self.segments.last_mut() {
            last.1 = snapshot.data_ms;
        }
        self.applied += 1;
        let Some(start) = start else {
            return Vec::new();
        };
        let traded = snapshot.cumulative_volume - previous.cumulative_volume;
        let mut out = Vec::new();
        if traded > Decimal::ZERO {
            out.push(self.trade(&previous, snapshot, start, traded));
        } else {
            self.quiet(&previous, snapshot);
        }
        self.extremes(&previous, snapshot, start);
        self.evict();
        out
    }

    /// Returns the one-minute bars starting in `[start_ms, end_ms)`.
    ///
    /// Ascending candles (bars without a priced trade, or starting before
    /// their coverage segment, are omitted); a bar is final once a snapshot
    /// of its segment at or after its end was applied. Mirrors Python's
    /// `SnapshotBarBuilder.bars`.
    ///
    /// # Args
    ///
    /// - `start_ms`: inclusive start, epoch milliseconds.
    /// - `end_ms`: exclusive end, epoch milliseconds.
    /// - `now_ms`: receipt time stamped on the candles, epoch milliseconds.
    ///
    /// # Returns
    ///
    /// The candles in ascending order.
    pub fn bars(&self, start_ms: u64, end_ms: u64, now_ms: u64) -> Vec<Candle> {
        let mut out = Vec::new();
        for (key, bar) in &self.bars {
            if !(start_ms..end_ms).contains(key) || bar.open.is_none() {
                continue;
            }
            // A priced bar always carries all four prices: `MisBar::price`
            // folds them together. Python raises AssertionError instead;
            // the skip below is unreachable.
            let (Some(open), Some(high), Some(low), Some(close)) =
                (bar.open, bar.high, bar.low, bar.close)
            else {
                continue;
            };
            let Some((_, segment_last)) = self.segment_at(*key) else {
                continue;
            };
            // A bar start is always on the grid, so the end exists; Python's
            // `session_bars.candle` raises ValueError otherwise.
            let Some(calendar) = self.calendar else {
                continue;
            };
            let Some(end) = calendar.end_of(Timeframe::Minute, *key) else {
                continue;
            };
            // Mirrors `session_bars.candle`: the extremes widen to contain
            // open and close, volume clamps at zero, and the taker-buy
            // volume clamps into `[0, volume]` only when every derived trade
            // was priced and classified.
            let volume = bar.volume.max(Decimal::ZERO);
            let taker = if bar.unknown {
                None
            } else {
                Some(bar.buy.max(Decimal::ZERO).min(volume))
            };
            out.push(Candle {
                instrument_id: self.instrument.clone(),
                timeframe: Timeframe::Minute,
                start_ms: *key,
                end_ms: end,
                open,
                high: high.max(open).max(close),
                low: low.min(open).min(close),
                close,
                base_volume: volume,
                quote_turnover: None,
                trade_count: None,
                taker_buy_base_volume: taker,
                taker_buy_method: taker.map(|_| BuyVolumeMethod::Classified),
                is_final: end <= segment_last,
                revision: 0,
                source: self.source,
                feed_state: FeedState::Live,
                received_at_ms: now_ms,
                event_ts_ms: (bar.last_data_ms != 0).then_some(bar.last_data_ms),
            });
        }
        out
    }

    /// Starts a coverage segment at a snapshot; its volume so far is not
    /// attributed to any bar. Mirrors Python's `_baseline`.
    fn baseline(&mut self, snapshot: &MisSnapshot, new_day: bool) {
        if new_day {
            self.classifier.reset();
        }
        self.last_price = snapshot
            .last_price
            .filter(|_| snapshot.cumulative_volume > Decimal::ZERO);
        self.previous = Some(snapshot.clone());
        self.segments.push((snapshot.data_ms, snapshot.data_ms));
        self.applied += 1;
    }

    /// Returns the known price of the trades between two snapshots.
    /// Mirrors Python's `_price`.
    fn price_of(previous: &MisSnapshot, snapshot: &MisSnapshot) -> Option<Decimal> {
        if let Some(price) = snapshot.last_price {
            return Some(price);
        }
        if let (Some(trade_price), Some(trade_ms)) = (snapshot.trade_price, snapshot.trade_ms)
            && previous.data_ms < trade_ms
            && trade_ms <= snapshot.data_ms
        {
            return Some(trade_price);
        }
        None
    }

    /// Returns the session a data time belongs to (with close grace).
    /// Mirrors Python's `_session_of`.
    fn session_of(&self, data_ms: u64) -> Option<Session> {
        let calendar = self.calendar?;
        let session = calendar.session_at_or_before(data_ms)?;
        if data_ms > session.close_ms.saturating_add(calendar.close_grace_ms()) {
            return None;
        }
        Some(session)
    }

    /// Returns the bar of the trades just before `data_ms`. Mirrors
    /// Python's `_bar_start`.
    fn bar_start(&self, data_ms: u64) -> Option<u64> {
        let session = self.session_of(data_ms)?;
        let moment = data_ms.saturating_sub(1).max(session.open_ms);
        self.calendar?.floor(Timeframe::Minute, moment)
    }

    /// Folds a derived trade into its bar. Mirrors Python's `_trade`.
    fn trade(
        &mut self,
        previous: &MisSnapshot,
        snapshot: &MisSnapshot,
        start: u64,
        quantity: Decimal,
    ) -> DerivedTrade {
        let bar = self.bars.entry(start).or_default();
        bar.start_ms = start;
        bar.volume += quantity;
        bar.last_data_ms = snapshot.data_ms;
        let price = Self::price_of(previous, snapshot);
        let mut side = AggressorSide::Unknown;
        if let Some(price) = price {
            side = self
                .classifier
                .classify(price, previous.best_bid, previous.best_ask);
            bar.price(price);
            self.last_price = Some(price);
            if side == AggressorSide::Buy {
                bar.buy += quantity;
            } else if side == AggressorSide::Unknown {
                bar.unknown = true;
            }
        } else {
            bar.unknown = true;
            self.last_price = None;
        }
        DerivedTrade {
            data_ms: snapshot.data_ms,
            quantity,
            price,
            side,
        }
    }

    /// Creates flat bars proven to have had no trades. Mirrors Python's
    /// `_quiet`.
    fn quiet(&mut self, previous: &MisSnapshot, snapshot: &MisSnapshot) {
        let Some(price) = self.last_price else {
            return;
        };
        let Some(calendar) = self.calendar else {
            return;
        };
        // Python guards the first shift (ValueError returns) and lets a move
        // that leaves the calendar propagate; inside a session neither can
        // happen, so the Rust None ends the walk.
        let Some(mut cursor) = calendar.shift(Timeframe::Minute, previous.data_ms, 0) else {
            return;
        };
        while cursor < snapshot.data_ms {
            let Some(end) = calendar.end_of(Timeframe::Minute, cursor) else {
                break;
            };
            if end > snapshot.data_ms {
                break;
            }
            // Python creates the flat bar only when the minute has none.
            self.bars.entry(cursor).or_insert_with(|| {
                let mut bar = MisBar {
                    start_ms: cursor,
                    last_data_ms: snapshot.data_ms,
                    ..Default::default()
                };
                bar.price(price);
                bar
            });
            match calendar.shift(Timeframe::Minute, cursor, 1) {
                Some(next) => cursor = next,
                None => break,
            }
        }
    }

    /// Places new day extremes reached inside one bar. Mirrors Python's
    /// `_extremes`.
    fn extremes(&mut self, previous: &MisSnapshot, snapshot: &MisSnapshot, start: u64) {
        let priced = self.bars.get(&start).is_some_and(|bar| bar.open.is_some());
        if !priced || self.bar_start(previous.data_ms.saturating_add(1)) != Some(start) {
            return;
        }
        let Some(bar) = self.bars.get_mut(&start) else {
            return;
        };
        if let Some(high) = snapshot.day_high
            && previous.day_high.is_none_or(|previous| high > previous)
        {
            bar.high = Some(bar.high.map_or(high, |current| current.max(high)));
        }
        if let Some(low) = snapshot.day_low
            && previous.day_low.is_none_or(|previous| low < previous)
        {
            bar.low = Some(bar.low.map_or(low, |current| current.min(low)));
        }
    }

    /// Drops the oldest bars beyond the retention (and old segments).
    /// Mirrors Python's `_evict`.
    fn evict(&mut self) {
        while self.bars.len() > self.retention {
            let Some((&dropped, _)) = self.bars.iter().next() else {
                break;
            };
            self.bars.remove(&dropped);
            if let Some(calendar) = self.calendar
                && let Some(end) = calendar.end_of(Timeframe::Minute, dropped)
            {
                self.retained_from = Some(end);
            }
        }
        if let Some(oldest) = self.bars.keys().next().copied() {
            while self.segments.len() > 1 && self.segments[0].1 < oldest {
                self.segments.remove(0);
            }
        }
    }
}

/// Returns the MIS provenance label of a recording venue.
#[cfg(test)]
fn recording_source(venue: joseph_contracts::Venue) -> Source {
    Source::new(venue, joseph_contracts::Transport::Mis)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mis::parse_mis_record;
    use joseph_contracts::Venue;
    use joseph_market_core::calendar::XTAI;
    use serde_json::Value;

    /// 2026-11-23, the trading day the MIS fixtures stamp.
    fn fixture_day() -> Date {
        Date::new(2026, 11, 23).unwrap()
    }

    /// Session of the fixture day.
    fn session() -> Session {
        XTAI.session(fixture_day()).unwrap()
    }

    /// Open of the fixture day, epoch milliseconds.
    fn open() -> u64 {
        session().open_ms
    }

    /// Builds a snapshot relative to the open, as Python's `_snap` does
    /// (its keyword arguments become positional here).
    #[allow(clippy::too_many_arguments)]
    fn snap(
        offset_s: i64,
        lots: i64,
        z: Option<&str>,
        trade: Option<(i64, &str)>,
        high: &str,
        low: &str,
        bid: &str,
        ask: &str,
        day: Date,
    ) -> MisSnapshot {
        let base = if day == fixture_day() {
            open()
        } else {
            XTAI.session(day).unwrap().open_ms
        };
        MisSnapshot {
            day,
            data_ms: shift_ms(base, offset_s),
            cumulative_volume: Decimal::from(lots * 1000),
            last_price: z.map(|z| z.parse().unwrap()),
            trade_price: trade.map(|(_, price)| price.parse().unwrap()),
            trade_ms: trade.map(|(offset, _)| shift_ms(base, offset)),
            day_open: None,
            day_high: Some(high.parse().unwrap()),
            day_low: Some(low.parse().unwrap()),
            best_bid: Some(bid.parse().unwrap()),
            best_ask: Some(ask.parse().unwrap()),
        }
    }

    /// Snapshot with the default day extremes and quotes.
    fn snap_at(offset_s: i64, lots: i64, day: Date) -> MisSnapshot {
        snap(
            offset_s, lots, None, None, "100", "100", "99.5", "100.5", day,
        )
    }

    /// Returns `base` plus `offset_s` seconds, clamped at zero.
    fn shift_ms(base: u64, offset_s: i64) -> u64 {
        let shifted = i128::from(base) + i128::from(offset_s) * 1000;
        u64::try_from(shifted.max(0)).unwrap()
    }

    /// Parses a decimal string.
    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    /// Builds the builder of the 2330 test instrument.
    fn builder() -> MisBarBuilder {
        MisBarBuilder::new(
            "twse:stock:2330".parse().unwrap(),
            recording_source(Venue::Twse),
        )
    }

    /// Derived trades are priced, attributed and classified.
    #[test]
    fn prices_volumes_and_classifies() {
        let open = open();
        let today = fixture_day();
        let mut builder = builder();
        assert!(builder.apply(&snap_at(-60, 0, today)).is_empty()); // Pre-open baseline.
        let opening = builder.apply(&snap(
            0,
            10,
            Some("100"),
            None,
            "100",
            "100",
            "99.5",
            "100.5",
            today,
        ));
        assert_eq!(opening[0].quantity, Decimal::from(10_000));
        assert_eq!(opening[0].price, Some(dec("100")));
        builder.apply(&snap(
            20,
            12,
            None,
            Some((18, "100.5")),
            "100.5",
            "100",
            "99.5",
            "100.5",
            today,
        ));
        let unpriced = builder.apply(&snap(
            40,
            13,
            None,
            Some((5, "101")),
            "100",
            "100",
            "99.5",
            "100.5",
            today,
        ));
        assert_eq!(unpriced[0].price, None);
        assert_eq!(unpriced[0].side, AggressorSide::Unknown);
        builder.apply(&snap(
            65,
            15,
            Some("99.5"),
            None,
            "100",
            "99.5",
            "99.5",
            "100",
            today,
        ));
        assert!(builder.apply(&snap_at(64, 16, today)).is_empty()); // Older data is ignored.
        assert!(builder.apply(&snap_at(70, 14, today)).is_empty()); // Falling volume is ignored.
        assert_eq!(builder.ignored(), 2);
        let bars = builder.bars(open, open + 3_600_000, open + 70_000);
        assert_eq!(bars.len(), 2);
        let (first, second) = (&bars[0], &bars[1]);
        assert_eq!(first.start_ms, open);
        assert!(first.is_final);
        assert_eq!(
            (first.open, first.high, first.close),
            (dec("100"), dec("100.5"), dec("100.5"))
        );
        assert_eq!(first.base_volume, Decimal::from(13_000));
        assert_eq!(first.taker_buy_base_volume, None); // One unpriced increment.
        assert_eq!(second.start_ms, open + 60_000);
        assert!(!second.is_final);
        assert_eq!(second.low, dec("99.5"));
        assert_eq!(second.taker_buy_base_volume, Some(Decimal::ZERO));
    }

    /// Quiet minutes are flat; in-bar extremes are exact; gaps segment.
    #[test]
    fn quiet_bars_extremes_and_gaps() {
        let open = open();
        let today = fixture_day();
        let mut builder = builder().with_max_gap_ms(600_000).with_retention_bars(50);
        builder.apply(&snap_at(-30, 0, today));
        builder.apply(&snap(
            5,
            1,
            Some("100"),
            None,
            "100",
            "100",
            "99.5",
            "100.5",
            today,
        ));
        builder.apply(&snap(
            10,
            2,
            Some("100"),
            None,
            "102",
            "100",
            "99.5",
            "100.5",
            today,
        ));
        builder.apply(&snap_at(190, 2, today)); // Two quiet minutes in between.
        let bars = builder.bars(open, open + 600_000, open + 200_000);
        assert_eq!(bars.len(), 3);
        assert_eq!(bars[0].high, dec("102")); // The day high moved inside bar 0.
        assert_eq!(bars[1].base_volume, Decimal::ZERO);
        assert_eq!(bars[2].base_volume, Decimal::ZERO);
        assert_eq!(bars[1].close, dec("100"));
        assert!(bars[1].is_final);
        builder.apply(&snap(
            1_000,
            5,
            Some("101"),
            None,
            "100",
            "100",
            "99.5",
            "100.5",
            today,
        )); // A 13-minute gap.
        let later = builder.bars(open + 900_000, open + 1_200_000, open);
        assert!(later.is_empty()); // The baseline's minute is partial.
        builder.apply(&snap(
            1_030,
            6,
            Some("101"),
            None,
            "100",
            "100",
            "99.5",
            "100.5",
            today,
        ));
        assert_eq!(
            builder.segment_at(open + 1_020_000),
            Some((open + 1_000_000, open + 1_030_000))
        );
        builder.apply(&snap(
            16_210,
            9,
            Some("102"),
            None,
            "100",
            "100",
            "99.5",
            "100.5",
            today,
        )); // Closing auction, in grace.
        let tail = builder.bars(session().close_ms - 60_000, session().close_ms, open);
        assert!(tail.is_empty()); // Separated from the earlier segment by the gap.
        builder.apply(&snap(
            16_300,
            10,
            Some("102"),
            None,
            "100",
            "100",
            "99.5",
            "100.5",
            today,
        )); // Past the close grace.
        let tomorrow = snap_at(-10, 0, Date::new(2026, 11, 24).unwrap());
        builder.apply(&tomorrow);
        assert_eq!(builder.latest(), Some(&tomorrow));
    }

    /// Segments are coverage, minus unpriced minutes and evicted bars.
    #[test]
    fn coverage_is_the_recording() {
        let open = open();
        let today = fixture_day();
        let mut builder = builder().with_retention_bars(3);
        assert!(builder.coverage().is_empty());
        builder.apply(&snap_at(-30, 0, today)); // Pre-open baseline.
        builder.apply(&snap(
            5,
            1,
            Some("100"),
            None,
            "100",
            "100",
            "99.5",
            "100.5",
            today,
        )); // Minute 0, priced.
        builder.apply(&snap(
            130,
            2,
            None,
            Some((1, "100")),
            "100",
            "100",
            "99.5",
            "100.5",
            today,
        )); // Minute 2, unpriced.
        builder.apply(&snap_at(190, 2, today)); // No volume: nothing provable to add.
        assert_eq!(
            builder.coverage(),
            vec![
                (open - 30_000, open + 120_000),
                (open + 180_000, open + 190_000)
            ]
        );
        let minute = 60_000;
        for (offset, lots) in [(250, 3), (310, 4), (370, 5)] {
            builder.apply(&snap(
                offset,
                lots,
                Some("101"),
                None,
                "100",
                "100",
                "99.5",
                "100.5",
                today,
            ));
        }
        let covered = builder.coverage();
        assert_eq!(covered[0].0, open + 3 * minute); // Minutes 0-2 were dropped.
        assert_eq!(covered.last().unwrap().1, open + 370_000);
    }

    /// Parses the fixture `name` as JSON.
    fn fixture(name: &str) -> Value {
        let text = match name {
            "mis_recorded" => {
                include_str!("../../../joseph-market-engine/fixtures/venues/twse/mis_recorded.json")
            }
            "mis_close" => {
                include_str!("../../../joseph-market-engine/fixtures/venues/twse/mis_close.json")
            }
            _ => unreachable!("unknown fixture {name}"),
        };
        serde_json::from_str(text).unwrap()
    }

    /// Applies the fixture records of `code`, returning the derived trades.
    fn apply_fixture(builder: &mut MisBarBuilder, name: &str, code: &str) -> Vec<DerivedTrade> {
        let mut trades = Vec::new();
        for item in fixture(name)["responses"].as_array().unwrap() {
            let received = item.get("received_ms").and_then(Value::as_u64).unwrap_or(0);
            for record in item["response"]["msgArray"].as_array().unwrap() {
                if let Some(quote) = parse_mis_record(record, received)
                    && quote.code == code
                {
                    trades.extend(builder.apply(&quote.snapshot));
                }
            }
        }
        trades
    }

    /// The 13:30 auction print belongs to the session's last 1m bar.
    #[test]
    fn closing_auction_lands_in_the_last_bar() {
        let session = session();
        let mut builder = builder();
        let trades = apply_fixture(&mut builder, "mis_close", "2330");
        let auction = trades.last().unwrap();
        assert_eq!(auction.data_ms, session.close_ms);
        assert_eq!(auction.quantity, Decimal::from(5897) * Decimal::from(1000)); // One print, in lots.
        assert_eq!(auction.price, Some(dec("2030")));
        let last = builder.bars(session.close_ms - 60_000, session.close_ms, 0);
        assert_eq!(last.len(), 1);
        assert!(last[0].is_final);
        assert_eq!(last[0].close, dec("2030"));
        assert_eq!(last[0].base_volume, Decimal::from(5_897_000));
    }

    /// Recorded MIS snapshots attribute exactly the observed volume.
    #[test]
    fn on_recorded_mis_data() {
        let session = session();
        let mut builder = MisBarBuilder::new(
            "twse:etf:0050".parse().unwrap(),
            recording_source(Venue::Twse),
        );
        let mut quotes = Vec::new();
        for item in fixture("mis_recorded")["responses"].as_array().unwrap() {
            let received = item.get("received_ms").and_then(Value::as_u64).unwrap_or(0);
            for record in item["response"]["msgArray"].as_array().unwrap() {
                if let Some(quote) = parse_mis_record(record, received)
                    && quote.code == "0050"
                {
                    quotes.push(quote);
                }
            }
        }
        let mut trades = Vec::new();
        for quote in &quotes {
            trades.extend(builder.apply(&quote.snapshot));
        }
        let baseline = &quotes[0].snapshot;
        let latest = builder.latest().unwrap();
        let traded: Decimal = trades.iter().map(|trade| trade.quantity).sum();
        assert_eq!(
            traded,
            latest.cumulative_volume - baseline.cumulative_volume
        );
        assert!(builder.ignored() > 0); // Cached and stale responses repeat data.
        let bars = builder.bars(open(), session.close_ms, latest.data_ms);
        let emitted: Decimal = bars.iter().map(|bar| bar.base_volume).sum();
        assert!(emitted <= traded);
    }
}
