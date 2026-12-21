// SPDX-License-Identifier: MIT
//! Seconds bars from US consolidated-tape trades, ported rule for rule from
//! the Python service's `joseph.market_data.domain.us_trade_bars`.
//!
//! US trades carry sale conditions that decide which parts of a bar a trade
//! may update. The table below is the one Alpaca documents for its own minute
//! bars (https://docs.alpaca.markets/docs/market-data-faq, "How are bars
//! aggregated?", rules for bar type ``M``), derived from the CTS (Consolidated
//! Tape System, tapes A/B) and UTP (Unlisted Trading Privileges, tape C)
//! specifications:
//!
//! ```text
//! =====  ===============================  =====  ====  =====  ======
//! Cond.  Meaning                          Tape   O/C   H/L    Volume
//! =====  ===============================  =====  ====  =====  ======
//! " "    Regular sale                     A B    yes   yes    yes
//! ``@``  Regular sale                     C O    yes   yes    yes
//! A      Acquisition                      C      yes   yes    yes
//! B      Average price trade              A B    no    no     yes
//! B      Bunched trade                    C      yes   yes    yes
//! C      Cash sale                        all    no    no     yes
//! D      Distribution                     C      yes   yes    yes
//! E      Automatic execution              A B    yes   yes    yes
//! F      Intermarket sweep                A B C  yes   yes    yes
//! G      Bunched sold trade               C      no    no     yes
//! H      Price variation trade            A B C  no    no     yes
//! I      Odd lot trade                    all    no    no     yes
//! K      Rule 127 / Rule 155              A B C  yes   yes    yes
//! L      Sold last                        A B C  yes   yes    yes
//! M      Market center official close     A B C  no    no     no
//! N      Next day                         all    no    no     yes
//! O      Market center opening trade      A B C  yes   yes    yes
//! P      Prior reference price            all    no    no     yes
//! Q      Market center official open      A B C  no    no     no
//! R      Seller                           all    no    no     yes
//! T      Extended hours trade             all    yes   yes    yes
//! U      Extended trading hours (sold OOS) all   no    no     yes
//! V      Contingent trade                 A B C  no    no     yes
//! W      Average price trade              C O    no    no     yes
//! X      Cross trade                      A B C  yes   yes    yes
//! Y      Yellow flag regular trade        C      yes   yes    yes
//! Z      Sold out of sequence             A B C  no    no     yes
//! 4      Derivatively priced              A B C  no    no     yes
//! 5      Market center reopening trade    A B C  yes   yes    yes
//! 6      Market center closing trade      A B C  yes   yes    yes
//! 7      Qualified contingent trade       A B C  no    no     yes
//! 9      Corrected consolidated close     A B C  no    no     no
//! =====  ===============================  =====  ====  =====  ======
//! ```
//!
//! A trade with several conditions gets the strictest combination; unknown
//! conditions are treated as regular. Only trades inside a session of the
//! instrument's calendar are folded (extended-hours trades are outside), so a
//! bar exists only for an interval with at least one price-updating trade and
//! never spans a session boundary; quiet intervals have no bar (the Alpaca
//! minute-bar convention). Buy volume sums the volume of trades classified as
//! buys (Lee-Ready, [`crate::classification`]) and is reported only when every
//! volume-updating trade of the bar was classified.
//!
//! The one exception is the official closing print: the closing cross is
//! stamped just after the close, so a trade with condition [`CLOSING_TRADE`]
//! (market center closing trade) stamped in `[close, close +
//! CLOSING_WINDOW_MS)` joins the session's last bar. Every other after-close
//! trade (Form T ``T``, late reports, ...) stays out. The XNYS calendar itself
//! keeps no close grace because Alpaca's 16:00 minute bar also holds
//! post-market trades. The session's last seconds bar therefore settles
//! (becomes final) only once its closing window has been delivered.

use joseph_contracts::{BuyVolumeMethod, Candle, FeedState, Instrument, Source, Timeframe};
use joseph_market_core::{
    MarketError, Span,
    calendar::{ExchangeCalendar, Session},
    trades::AggressorSide,
};
use rust_decimal::Decimal;
use std::collections::{BTreeMap, HashSet};

/// Sale condition of the market center closing trade (table above).
pub(crate) const CLOSING_TRADE: &str = "6";
/// A closing trade stamped this soon after the close joins the last bar.
pub(crate) const CLOSING_WINDOW_MS: u64 = 60_000;
/// Multiple of the retention window at which the de-duplication set is
/// cleared, bounding its memory as Python's unbounded set does.
const DEDUPE_GROWTH: u64 = 50;

/// Which bar fields a trade updates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct UpdateRule {
    /// Open and close.
    pub open_close: bool,
    /// High and low.
    pub high_low: bool,
    /// Volume (and trade count).
    pub volume: bool,
}

/// A trade updating every field.
pub(crate) const ALL: UpdateRule = UpdateRule {
    open_close: true,
    high_low: true,
    volume: true,
};
/// A trade updating volume only.
pub(crate) const VOLUME: UpdateRule = UpdateRule {
    open_close: false,
    high_low: false,
    volume: true,
};
/// A trade updating nothing.
pub(crate) const NONE: UpdateRule = UpdateRule {
    open_close: false,
    high_low: false,
    volume: false,
};

impl UpdateRule {
    /// Combines two rules, keeping only what both allow.
    ///
    /// # Args
    ///
    /// - `other`: rule of another condition.
    ///
    /// # Returns
    ///
    /// The combined rule.
    pub(crate) const fn strictest(self, other: UpdateRule) -> UpdateRule {
        UpdateRule {
            open_close: self.open_close && other.open_close,
            high_low: self.high_low && other.high_low,
            volume: self.volume && other.volume,
        }
    }
}

/// Returns the update rule of sale condition `code` on `tape`, from the table
/// above; unknown conditions are treated as regular sales.
///
/// # Args
///
/// - `code`: sale condition code.
/// - `tape`: tape (`A`, `B`, `C`, `O`), or None when unknown.
///
/// # Returns
///
/// The condition's update rule.
pub(crate) fn condition_rule(code: &str, tape: Option<&str>) -> UpdateRule {
    match code {
        "B" if matches!(tape, Some("A" | "B")) => VOLUME,
        "C" | "G" | "H" | "I" | "N" | "P" | "R" | "U" | "V" | "W" | "Z" | "4" | "7" => VOLUME,
        "M" | "Q" | "9" => NONE,
        _ => ALL,
    }
}

/// Returns the combined update rule of a trade's conditions.
///
/// # Args
///
/// - `conditions`: sale condition codes.
/// - `tape`: tape (`A`, `B`, `C`, `O`), or None when unknown (tape-specific
///   rules then do not apply).
///
/// # Returns
///
/// The strictest rule over the conditions (regular when none apply).
pub(crate) fn update_rule(conditions: &[String], tape: Option<&str>) -> UpdateRule {
    conditions
        .iter()
        .fold(ALL, |rule, code| rule.strictest(condition_rule(code, tape)))
}

/// A consolidated-tape trade with its classification.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TapeTrade {
    /// Unique id (exchange code and trade id).
    pub trade_id: String,
    /// Trade time in UTC epoch milliseconds.
    pub ts_ms: u64,
    /// Price.
    pub price: Decimal,
    /// Shares.
    pub size: Decimal,
    /// Sale conditions.
    pub conditions: Vec<String>,
    /// Tape (`A`, `B`, `C`, `O`), or None when unknown.
    pub tape: Option<String>,
    /// Classified side.
    pub side: AggressorSide,
}

/// Returns the session whose closing window contains an instant.
///
/// # Args
///
/// - `calendar`: instrument calendar, None on a continuous market.
/// - `ts_ms`: instant, epoch milliseconds.
///
/// # Returns
///
/// The session when `close <= ts_ms < close + CLOSING_WINDOW_MS`, else None.
pub(crate) fn closing_session(calendar: Option<&ExchangeCalendar>, ts_ms: u64) -> Option<Session> {
    let calendar = calendar?;
    let found = calendar.session_at_or_before(ts_ms)?;
    (found.close_ms <= ts_ms && ts_ms < found.close_ms.saturating_add(CLOSING_WINDOW_MS))
        .then_some(found)
}

/// Extends a trade window that ends inside a closing window.
///
/// A window ending at a session close must also read the closing window, or
/// the session's last bar would miss its closing print.
///
/// # Args
///
/// - `calendar`: instrument calendar, None on a continuous market.
/// - `end_ms`: exclusive end of a trade window, epoch milliseconds.
///
/// # Returns
///
/// The end of the closing window containing `end_ms`, else `end_ms`.
pub(crate) fn closing_window_end(calendar: Option<&ExchangeCalendar>, end_ms: u64) -> u64 {
    match closing_session(calendar, end_ms) {
        None => end_ms,
        Some(found) => found.close_ms.saturating_add(CLOSING_WINDOW_MS),
    }
}

/// Returns the time before which bars are settled by delivered trades.
///
/// Trades are delivered completely before `delivered_ms`. Inside a closing
/// window the session's last bar can still receive the closing print, so the
/// settled time stops at that bar's start.
///
/// # Args
///
/// - `calendar`: instrument calendar, None on a continuous market.
/// - `timeframe`: seconds resolution.
/// - `delivered_ms`: exclusive end of the complete trades, epoch milliseconds.
///
/// # Returns
///
/// Settled time in epoch milliseconds (bars ending by it are final).
pub(crate) fn settled_until(
    calendar: Option<&ExchangeCalendar>,
    timeframe: Timeframe,
    delivered_ms: u64,
) -> u64 {
    match closing_session(calendar, delivered_ms) {
        None => delivered_ms,
        Some(found) => calendar
            .and_then(|calendar| calendar.floor(timeframe, found.close_ms.saturating_sub(1)))
            .unwrap_or(delivered_ms),
    }
}

/// Bar arithmetic of one instrument: the UTC grid or a session calendar, as
/// Python's `sessions.for_instrument` yields one or the other.
#[derive(Clone, Copy)]
enum BarGrid {
    /// A continuous market on the UTC grid.
    Utc(Timeframe),
    /// An exchange-listed instrument on its session calendar.
    Sessions(&'static ExchangeCalendar, Timeframe),
}

impl BarGrid {
    /// Returns the grid of `instrument` at the seconds `timeframe`.
    fn of(instrument: &Instrument, timeframe: Timeframe) -> Self {
        match joseph_market_core::calendar::for_instrument(instrument) {
            Some(calendar) => Self::Sessions(calendar, timeframe),
            None => Self::Utc(timeframe),
        }
    }

    /// Returns the session calendar of the grid, None on a continuous one.
    fn calendar(self) -> Option<&'static ExchangeCalendar> {
        match self {
            Self::Sessions(calendar, _) => Some(calendar),
            Self::Utc(_) => None,
        }
    }

    /// Returns the seconds timeframe of the grid.
    fn timeframe(self) -> Timeframe {
        match self {
            Self::Utc(timeframe) => timeframe,
            Self::Sessions(_, timeframe) => timeframe,
        }
    }

    /// Returns the start of the bar at or before `ts_ms`.
    fn floor(self, ts_ms: u64) -> Option<u64> {
        match self {
            Self::Utc(timeframe) => timeframe.floor(ts_ms),
            Self::Sessions(calendar, timeframe) => calendar.floor(timeframe, ts_ms),
        }
    }

    /// Returns the exclusive end of the bar starting at `start_ms`.
    fn end_of(self, start_ms: u64) -> Option<u64> {
        match self {
            Self::Utc(timeframe) => timeframe.end_of(start_ms),
            Self::Sessions(calendar, timeframe) => calendar.end_of(timeframe, start_ms),
        }
    }

    /// Returns whether the market is in session at `ts_ms`.
    fn is_open(self, ts_ms: u64) -> bool {
        match self {
            Self::Utc(_) => true,
            Self::Sessions(calendar, _) => calendar.is_open(ts_ms),
        }
    }
}

/// Running aggregate of one seconds bar.
#[derive(Default)]
struct Bucket {
    /// Open.
    open: Option<Decimal>,
    /// High.
    high: Option<Decimal>,
    /// Low.
    low: Option<Decimal>,
    /// Close.
    close: Option<Decimal>,
    /// Volume.
    volume: Decimal,
    /// Classified buy volume.
    buy: Decimal,
    /// True when a volume trade was unclassified.
    unknown: bool,
    /// Volume-updating trades.
    count: u64,
    /// Newest trade time, epoch milliseconds.
    last_ts: u64,
    /// Ordering key of the open.
    open_key: (u64, u64),
    /// Ordering key of the close.
    close_key: (u64, u64),
    /// True once closed.
    final_: bool,
}

/// Folds one instrument's tape trades into session seconds bars, as Python's
/// `SecondsBarBuilder`.
///
/// Bars exist only for intervals with at least one price-updating trade: a
/// volume-only bucket is folded but never emitted, quiet intervals have no
/// bar, and no bar spans a session boundary. Every bar before the newest one
/// becomes final when a trade arrives; a bar settles at its end, except a
/// session's last bar, which settles at the end of its closing window because
/// the closing print is stamped after the close.
pub(crate) struct SecondsBarBuilder {
    /// Instrument of every trade.
    instrument: Instrument,
    /// Bar arithmetic of the instrument.
    grid: BarGrid,
    /// Provenance label of emitted bars.
    source: Source,
    /// Provenance state of emitted bars.
    feed_state: FeedState,
    /// Buckets kept behind the newest one.
    retention: usize,
    /// Recently seen trade IDs.
    seen: HashSet<String>,
    /// Buckets by bar start.
    buckets: BTreeMap<u64, Bucket>,
    /// Arrival sequence number of the last folded trade.
    seq: u64,
    /// Venue time from which every trade is delivered.
    complete_from: Option<u64>,
    /// Start of the partial bucket of the segment, never emitted.
    partial: Option<u64>,
    /// Trades skipped as outside every session.
    pub outside_session: u64,
    /// Trades ignored as already seen.
    pub duplicates: u64,
}

impl SecondsBarBuilder {
    /// Returns an empty builder of `instrument` at the seconds `timeframe`,
    /// emitting bars with `source` and `feed_state` and keeping
    /// `retention_bars` (at least one) buckets.
    ///
    /// # Args
    ///
    /// - `instrument`: instrument.
    /// - `timeframe`: seconds resolution.
    /// - `source`: provenance label.
    /// - `feed_state`: provenance state of emitted bars.
    /// - `retention_bars`: buckets kept.
    ///
    /// # Returns
    ///
    /// The builder, or InvalidRequest for a non-seconds timeframe.
    pub fn new(
        instrument: &Instrument,
        timeframe: Timeframe,
        source: Source,
        feed_state: FeedState,
        retention_bars: u64,
    ) -> Result<Self, MarketError> {
        if !timeframe.is_seconds() {
            return Err(MarketError::InvalidRequest(
                "seconds bars need a seconds timeframe",
            ));
        }
        Ok(Self {
            grid: BarGrid::of(instrument, timeframe),
            instrument: instrument.clone(),
            source,
            feed_state,
            retention: usize::try_from(retention_bars.max(1)).unwrap_or(usize::MAX),
            seen: HashSet::new(),
            buckets: BTreeMap::new(),
            seq: 0,
            complete_from: None,
            partial: None,
            outside_session: 0,
            duplicates: 0,
        })
    }

    /// Starts a new coverage segment, forgetting open bars.
    ///
    /// # Args
    ///
    /// - `complete_from_ms`: time, epoch milliseconds, from which every trade
    ///   will be delivered, or None when unknown (the first trade's bar is
    ///   then partial and never emitted).
    pub fn start_segment(&mut self, complete_from_ms: Option<u64>) {
        self.buckets.retain(|_, bucket| bucket.final_);
        self.complete_from = complete_from_ms;
        self.partial = None;
        if let Some(from) = complete_from_ms {
            // Python aligns the segment start on the UTC grid, as
            // `timeframe.floor` does; the session grid only places trades.
            let aligned = self.grid.timeframe().floor(from);
            if aligned.is_some_and(|aligned| aligned != from) {
                self.partial = aligned;
            }
        }
    }

    /// Returns the bar of a trade, or None outside sessions.
    ///
    /// # Args
    ///
    /// - `trade`: trade.
    ///
    /// # Returns
    ///
    /// Bar start: the bar containing the trade, or the session's last bar for
    /// a closing trade stamped in the closing window.
    fn bucket_start(&self, trade: &TapeTrade) -> Option<u64> {
        if self.grid.is_open(trade.ts_ms) {
            return self.grid.floor(trade.ts_ms);
        }
        if !trade.conditions.iter().any(|code| code == CLOSING_TRADE) {
            return None;
        }
        let found = closing_session(self.grid.calendar(), trade.ts_ms)?;
        self.grid.floor(found.close_ms.saturating_sub(1))
    }

    /// Returns the time after which no trade can join a bar.
    ///
    /// # Args
    ///
    /// - `grid`: bar arithmetic of the instrument.
    /// - `start`: bar start.
    ///
    /// # Returns
    ///
    /// The bar end, or for a session's last bar the end of its closing window.
    fn settles_at(grid: BarGrid, start: u64) -> u64 {
        let end = grid.end_of(start).unwrap_or(u64::MAX);
        if grid.is_open(end) {
            return end;
        }
        end.saturating_add(CLOSING_WINDOW_MS)
    }

    /// Folds trades in arrival order.
    ///
    /// # Args
    ///
    /// - `trades`: trades of the instrument, ascending.
    /// - `now_ms`: receipt time, epoch milliseconds.
    ///
    /// # Returns
    ///
    /// Bars whose values or finality changed, ascending; every bar before the
    /// newest one becomes final.
    pub fn add(&mut self, trades: &[TapeTrade], now_ms: u64) -> Vec<Candle> {
        let mut touched: Vec<u64> = Vec::new();
        for trade in trades {
            if !self.seen.insert(trade.trade_id.clone()) {
                self.duplicates += 1;
                continue;
            }
            let Some(start) = self.bucket_start(trade) else {
                self.outside_session += 1;
                continue;
            };
            if self.complete_from.is_none() {
                self.complete_from = Some(trade.ts_ms);
                self.partial = Some(start);
            }
            if trade.ts_ms < self.complete_from.unwrap_or(u64::MAX) {
                continue;
            }
            let rule = update_rule(&trade.conditions, trade.tape.as_deref());
            if !(rule.volume || rule.open_close || rule.high_low) {
                continue;
            }
            self.seq += 1;
            let key = (trade.ts_ms, self.seq);
            let bucket = self.buckets.entry(start).or_default();
            Self::fold(bucket, trade, rule, key);
            if !touched.contains(&start) {
                touched.push(start);
            }
        }
        if touched.is_empty() {
            return Vec::new();
        }
        let newest = self.buckets.keys().next_back().copied();
        for (start, bucket) in &mut self.buckets {
            if Some(*start) != newest && !bucket.final_ {
                bucket.final_ = true;
                touched.push(*start);
            }
        }
        let out = self.emit(&touched, now_ms);
        self.evict();
        out
    }

    /// Applies one trade to a bucket.
    ///
    /// # Args
    ///
    /// - `bucket`: bucket.
    /// - `trade`: trade.
    /// - `rule`: its update rule.
    /// - `key`: ordering key (venue time, arrival sequence).
    fn fold(bucket: &mut Bucket, trade: &TapeTrade, rule: UpdateRule, key: (u64, u64)) {
        if rule.open_close {
            if bucket.open.is_none() || key < bucket.open_key {
                bucket.open = Some(trade.price);
                bucket.open_key = key;
            }
            if bucket.close.is_none() || key >= bucket.close_key {
                bucket.close = Some(trade.price);
                bucket.close_key = key;
            }
        }
        if rule.high_low {
            bucket.high = Some(
                bucket
                    .high
                    .map_or(trade.price, |high| high.max(trade.price)),
            );
            bucket.low = Some(bucket.low.map_or(trade.price, |low| low.min(trade.price)));
        }
        if rule.volume {
            bucket.volume += trade.size;
            bucket.count += 1;
            match trade.side {
                AggressorSide::Buy => bucket.buy += trade.size,
                AggressorSide::Unknown => bucket.unknown = true,
                AggressorSide::Sell => {}
            }
        }
        bucket.last_ts = bucket.last_ts.max(trade.ts_ms);
    }

    /// Finalizes bars that no undelivered trade can join any more.
    ///
    /// A bar settles at its end; a session's last bar at the end of its
    /// closing window (the closing print is stamped after the close).
    ///
    /// # Args
    ///
    /// - `proven_ms`: trades before this time, epoch milliseconds, have all
    ///   been delivered.
    /// - `now_ms`: receipt time, epoch milliseconds.
    ///
    /// # Returns
    ///
    /// Newly final bars, ascending.
    pub fn finalize_through(&mut self, proven_ms: u64, now_ms: u64) -> Vec<Candle> {
        let grid = self.grid;
        let mut touched = Vec::new();
        for (start, bucket) in &mut self.buckets {
            if !bucket.final_ && Self::settles_at(grid, *start) <= proven_ms {
                bucket.final_ = true;
                touched.push(*start);
            }
        }
        if touched.is_empty() {
            return Vec::new();
        }
        self.emit(&touched, now_ms)
    }

    /// Returns the span whose every bar the current segment delivered.
    ///
    /// Every trade from the segment's start up to `delivered_ms` has been
    /// folded, so a slot there without a bar had no trades. The bar of the
    /// segment's first trade is partial and not covered, and a session's last
    /// bar only once its closing window was delivered.
    ///
    /// # Args
    ///
    /// - `delivered_ms`: trades before this time, epoch milliseconds, have all
    ///   been delivered.
    ///
    /// # Returns
    ///
    /// `(from_ms, to_ms)`, or None before the segment's first trade or while
    /// nothing after the partial bar is settled.
    ///
    /// The live consumer of the proven spans is Python's
    /// `stream_candle_coverage`, whose Rust counterpart is the engine's
    /// stream-coverage seam; the REST path reports the settled span through
    /// [`settled_until`] instead.
    #[allow(dead_code)]
    pub fn coverage(&self, delivered_ms: u64) -> Option<Span> {
        let mut start = self.complete_from?;
        if let Some(partial) = self.partial {
            start = start.max(self.grid.end_of(partial).unwrap_or(partial));
        }
        let end = settled_until(self.grid.calendar(), self.grid.timeframe(), delivered_ms);
        (end > start).then_some((start, end))
    }

    /// Builds the candles of touched buckets.
    ///
    /// # Args
    ///
    /// - `starts`: bucket starts.
    /// - `now_ms`: receipt time, epoch milliseconds.
    ///
    /// # Returns
    ///
    /// Candles, ascending (buckets without a price or partial are skipped).
    fn emit(&self, starts: &[u64], now_ms: u64) -> Vec<Candle> {
        let mut starts: Vec<u64> = starts.to_vec();
        starts.sort_unstable();
        starts.dedup();
        let mut out = Vec::new();
        for start in starts {
            let Some(bucket) = self.buckets.get(&start) else {
                continue;
            };
            if Some(start) == self.partial || bucket.open.is_none() {
                continue;
            }
            let open = bucket.open.unwrap_or_default();
            let close = bucket.close.unwrap_or(open);
            let high = bucket.high.unwrap_or(open);
            let low = bucket.low.unwrap_or(open);
            let volume = bucket.volume.max(Decimal::ZERO);
            let taker = if bucket.unknown {
                None
            } else {
                Some(bucket.buy.max(Decimal::ZERO).min(volume))
            };
            out.push(Candle {
                instrument_id: self.instrument.clone(),
                timeframe: self.grid.timeframe(),
                start_ms: start,
                end_ms: self.grid.end_of(start).unwrap_or(start),
                open,
                high: high.max(open).max(close),
                low: low.min(open).min(close),
                close,
                base_volume: volume,
                quote_turnover: None,
                trade_count: Some(bucket.count),
                taker_buy_base_volume: taker,
                taker_buy_method: taker.map(|_| BuyVolumeMethod::Classified),
                is_final: bucket.final_,
                revision: 0,
                source: self.source,
                feed_state: self.feed_state,
                received_at_ms: now_ms,
                event_ts_ms: Some(bucket.last_ts),
            });
        }
        out
    }

    /// Forgets buckets and IDs behind the retention window.
    fn evict(&mut self) {
        if self.buckets.len() <= self.retention {
            return;
        }
        let excess = self.buckets.len() - self.retention;
        let behind: Vec<u64> = self.buckets.keys().take(excess).copied().collect();
        for start in behind {
            self.buckets.remove(&start);
        }
        // Bounds the ID memory; a duplicate arriving just after the clear is
        // not detected.
        let threshold = self.retention.saturating_mul(DEDUPE_GROWTH as usize);
        if self.seen.len() > threshold {
            self.seen.clear();
        }
    }
}

/// Builds the bars of a complete trade interval `[from_ms, to_ms)`.
///
/// Bars ending by `to_ms` are final, except a session's last bar, which is
/// final only once `to_ms` passed its closing window (read the window with
/// [`closing_window_end`]); a bar straddling `to_ms` is returned non-final,
/// and a non-aligned `from_ms` makes its bar partial (omitted).
///
/// # Args
///
/// - `trades`: every trade of the interval, ascending.
/// - `instrument`: instrument.
/// - `timeframe`: seconds resolution.
/// - `from_ms`: inclusive start of the complete interval, epoch milliseconds.
/// - `to_ms`: exclusive end of the complete interval, epoch milliseconds.
/// - `source`: provenance label.
/// - `now_ms`: receipt time, epoch milliseconds.
///
/// # Returns
///
/// Ascending bars, or InvalidRequest for a non-seconds timeframe.
pub(crate) fn bars_from_trades(
    trades: &[TapeTrade],
    instrument: &Instrument,
    timeframe: Timeframe,
    from_ms: u64,
    to_ms: u64,
    source: Source,
    now_ms: u64,
) -> Result<Vec<Candle>, MarketError> {
    let mut builder =
        SecondsBarBuilder::new(instrument, timeframe, source, FeedState::Live, 1_000_000)?;
    builder.start_segment(Some(from_ms));
    let inside: Vec<TapeTrade> = trades
        .iter()
        .filter(|trade| from_ms <= trade.ts_ms && trade.ts_ms < to_ms)
        .cloned()
        .collect();
    let mut out: BTreeMap<u64, Candle> = BTreeMap::new();
    for candle in builder.add(&inside, now_ms) {
        out.insert(candle.start_ms, candle);
    }
    for candle in builder.finalize_through(to_ms, now_ms) {
        out.insert(candle.start_ms, candle);
    }
    Ok(out.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use joseph_contracts::{Provider, Transport};
    use joseph_market_core::calendar::XNYS;

    /// One second in milliseconds.
    const SECOND: u64 = 1_000;
    /// The buy side of the Python vectors.
    const BUY: AggressorSide = AggressorSide::Buy;
    /// The sell side of the Python vectors.
    const SELL: AggressorSide = AggressorSide::Sell;

    /// Returns the XNYS session on a trading day.
    fn session(day: &str) -> Session {
        XNYS.session(day.parse().unwrap()).unwrap()
    }

    /// The 2026-11-20 session, as the Python vectors use.
    fn trading_session() -> Session {
        session("2026-11-20")
    }

    /// Parses a decimal string.
    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    /// Builds the `nasdaq:stock:AAPL` instrument.
    fn aapl() -> Instrument {
        "nasdaq:stock:AAPL".parse().unwrap()
    }

    /// Returns the XNYS calendar of the instrument.
    fn calendar() -> Option<&'static ExchangeCalendar> {
        joseph_market_core::calendar::for_instrument(&aapl())
    }

    /// Returns the Alpaca REST trade label the Python service writes.
    fn source() -> Source {
        Source::provider(Provider::Alpaca, Transport::TradesRest)
    }

    /// Builds a new builder over AAPL with the test labels.
    fn builder(timeframe: Timeframe, retention: u64) -> SecondsBarBuilder {
        SecondsBarBuilder::new(&aapl(), timeframe, source(), FeedState::Live, retention).unwrap()
    }

    /// Builds a tape trade at an absolute time, as the Python vectors do.
    fn tape(
        trade_id: &str,
        ts_ms: u64,
        price: &str,
        size: u64,
        conditions: &[&str],
        side: AggressorSide,
    ) -> TapeTrade {
        TapeTrade {
            trade_id: trade_id.to_owned(),
            ts_ms,
            price: dec(price),
            size: Decimal::from(size),
            conditions: conditions.iter().map(|code| (*code).to_owned()).collect(),
            tape: Some("C".to_owned()),
            side,
        }
    }

    /// Builds a tape-C trade relative to the open.
    fn at_open(trade_id: &str, offset_ms: u64, price: &str, size: u64) -> TapeTrade {
        tape(
            trade_id,
            trading_session().open_ms + offset_ms,
            price,
            size,
            &["@"],
            BUY,
        )
    }

    /// The strictest documented rule applies; unknown codes are regular.
    #[test]
    fn update_rules_follow_the_condition_table() {
        let codes = |list: &[&str]| {
            list.iter()
                .map(|code| (*code).to_owned())
                .collect::<Vec<_>>()
        };
        let rule = |conditions: &[&str], tape: Option<&str>| update_rule(&codes(conditions), tape);
        assert_eq!(rule(&["@"], Some("C")), ALL);
        assert_eq!(rule(&["@", "I"], Some("C")), VOLUME);
        assert_eq!(rule(&["B"], Some("A")), VOLUME);
        assert_eq!(rule(&["B"], Some("C")), ALL);
        assert_eq!(rule(&["M"], Some("C")), NONE);
        assert_eq!(rule(&["@", "4", "I"], Some("C")), VOLUME);
        assert_eq!(rule(&["?"], Some("C")), ALL);
        assert_eq!(rule(&[], None), ALL);
    }

    /// Odd lots add volume only; buy volume is classified.
    #[test]
    fn seconds_bars_apply_conditions_and_classified_volume() {
        let trades = [
            at_open("1", 0, "10.00", 100),
            tape(
                "2",
                trading_session().open_ms + 400,
                "10.50",
                5,
                &["@", "I"],
                BUY,
            ),
            at_open("3", 1_100, "10.20", 200),
            tape(
                "4",
                trading_session().open_ms + 1_900,
                "10.10",
                100,
                &["@"],
                SELL,
            ),
            tape(
                "5",
                trading_session().open_ms + 2_300,
                "10.10",
                50,
                &["@", "I"],
                SELL,
            ),
            tape(
                "6",
                trading_session().open_ms + 3_200,
                "10.30",
                10,
                &["@"],
                AggressorSide::Unknown,
            ),
            tape(
                "7",
                trading_session().open_ms + 3_300,
                "10.40",
                10,
                &["M"],
                BUY,
            ),
        ];
        let open = trading_session().open_ms;
        let bars = bars_from_trades(
            &trades,
            &aapl(),
            Timeframe::Second,
            open,
            open + 5_000,
            source(),
            open + 5_000,
        )
        .unwrap();
        let by_start: BTreeMap<u64, Candle> = bars
            .into_iter()
            .map(|bar| (bar.start_ms - open, bar))
            .collect();
        assert_eq!(
            by_start.keys().copied().collect::<Vec<_>>(),
            [0, 1_000, 3_000]
        );
        let zero = &by_start[&0];
        assert_eq!(
            (zero.open, zero.high, zero.close),
            (dec("10"), dec("10"), dec("10"))
        );
        assert_eq!(zero.base_volume, Decimal::from(105));
        assert_eq!(zero.taker_buy_base_volume, Some(Decimal::from(105)));
        assert_eq!(zero.trade_count, Some(2));
        let one = &by_start[&1_000];
        assert_eq!(
            (one.open, one.high, one.low, one.close),
            (dec("10.2"), dec("10.2"), dec("10.1"), dec("10.1"))
        );
        assert_eq!(one.taker_buy_base_volume, Some(Decimal::from(200)));
        assert_eq!(by_start[&3_000].taker_buy_base_volume, None);
        for bar in by_start.values() {
            assert!(bar.is_final);
            if bar.taker_buy_base_volume.is_some() {
                assert_eq!(bar.taker_buy_method, Some(BuyVolumeMethod::Classified));
            }
        }
    }

    /// Outside-session, duplicate and pre-coverage trades are skipped.
    #[test]
    fn seconds_builder_segments_sessions_and_duplicates() {
        let open = trading_session().open_ms;
        let mut builder = builder(Timeframe::FiveSeconds, 2);
        builder.start_segment(None);
        // One minute before the open is outside the session.
        let pre = at_open("0", 0, "9.00", 100);
        let mut pre = pre;
        pre.ts_ms = open - 60_000;
        let first = at_open("1", 2_000, "10.00", 100);
        assert!(builder.add(&[pre, first.clone()], open).is_empty());
        assert_eq!(builder.outside_session, 1);
        let out = builder.add(
            &[tape("2", open + 6_000, "10.10", 100, &["@"], BUY), first],
            open,
        );
        assert_eq!(builder.duplicates, 1);
        assert_eq!(
            out.iter().map(|bar| bar.start_ms).collect::<Vec<_>>(),
            [open + 5_000]
        );
        assert!(!out[0].is_final);
        let finals = builder.finalize_through(open + 10_000, open + 10_000);
        assert_eq!(
            finals.iter().map(|bar| bar.is_final).collect::<Vec<_>>(),
            [true]
        );
        let late: Vec<TapeTrade> = (3..8)
            .map(|index| {
                tape(
                    &index.to_string(),
                    open + 10_000 + index * 5_000,
                    "10.2",
                    1,
                    &["@"],
                    BUY,
                )
            })
            .collect();
        builder.add(&late, open);
        assert_eq!(builder.buckets.len(), 2);
        builder.start_segment(Some(open + 61_500));
        assert!(
            builder
                .add(&[tape("x", open + 61_000, "11", 1, &["@"], BUY)], open)
                .is_empty()
        );
        assert!(
            SecondsBarBuilder::new(&aapl(), Timeframe::Minute, source(), FeedState::Live, 600)
                .is_err()
        );
    }

    /// Condition 6 is the market center closing trade, updating everything.
    #[test]
    fn closing_print_condition_is_the_tables_closing_trade() {
        assert_eq!(CLOSING_TRADE, "6");
        let codes = vec![CLOSING_TRADE.to_owned()];
        assert_eq!(update_rule(&codes, Some("A")), ALL);
        assert_eq!(CLOSING_WINDOW_MS, 60_000);
    }

    /// The closing cross after 16:00 sets the last bar; Form T does not.
    #[test]
    fn closing_print_joins_the_last_seconds_bar() {
        let close = trading_session().close_ms;
        let last = close - 1_000;
        let mut builder = builder(Timeframe::Second, 600);
        builder.start_segment(Some(close - 5_000));
        let out = builder.add(
            &[
                tape("r", close - 500, "10.00", 100, &["@"], BUY),
                tape("x", close + 400, "10.05", 5_000, &["@", "6"], BUY),
                tape("t", close + 5_000, "10.20", 50, &["@", "T"], BUY),
                tape("late", close + 61_000, "10.30", 70, &["6"], BUY),
            ],
            close + 61_000,
        );
        // Form T and the late print stay out.
        assert_eq!(builder.outside_session, 2);
        let bar = out.last().unwrap();
        assert_eq!(bar.start_ms, last);
        assert_eq!(bar.end_ms, close);
        assert_eq!(
            (bar.open, bar.high, bar.low, bar.close),
            (dec("10.00"), dec("10.05"), dec("10.00"), dec("10.05"))
        );
        assert_eq!(bar.base_volume, Decimal::from(5_100));
        assert_eq!(bar.trade_count, Some(2));
        assert!(!bar.is_final);
        // The last bar settles only once its closing window was delivered.
        assert!(
            builder
                .finalize_through(close + 59_999, close + 60_000)
                .is_empty()
        );
        let final_bars = builder.finalize_through(close + 60_000, close + 60_000);
        assert_eq!(
            final_bars
                .iter()
                .map(|bar| bar.start_ms)
                .collect::<Vec<_>>(),
            [last]
        );
        assert!(final_bars[0].is_final);
        assert_eq!(
            builder.coverage(close + 30_000),
            Some((close - 5_000, last))
        );
        assert_eq!(
            builder.coverage(close + 60_000),
            Some((close - 5_000, close + 60_000))
        );
    }

    /// On a 13:00 close the window is 13:00-13:01 and joins the 12:59 bar.
    #[test]
    fn closing_print_on_an_early_close_day() {
        let close = session("2026-11-27").close_ms;
        let mut builder = builder(Timeframe::FiveSeconds, 600);
        builder.start_segment(Some(close - 10_000));
        let bars = builder.add(
            &[
                tape("r", close - 3_000, "20.00", 10, &["@"], BUY),
                tape("x", close + 300, "20.40", 900, &["6"], BUY),
                tape("t", close + 1_000, "21.00", 10, &["T"], BUY),
            ],
            close + 2_000,
        );
        assert_eq!(
            bars.iter().map(|bar| bar.start_ms).collect::<Vec<_>>(),
            [close - 5_000]
        );
        assert_eq!(bars[0].close, dec("20.40"));
        assert_eq!(bars[0].base_volume, Decimal::from(910));
        assert_eq!(closing_window_end(calendar(), close), close + 60_000);
        assert_eq!(
            settled_until(calendar(), Timeframe::FiveSeconds, close + 1),
            close - 5_000
        );
    }

    /// A REST window read through the closing window gets the print.
    #[test]
    fn bars_from_trades_fold_the_closing_print_when_read() {
        let close = trading_session().close_ms;
        let trades = [
            tape("r", close - 1_500, "10.00", 100, &["@"], BUY),
            tape("x", close + 800, "10.10", 4_000, &["@", "6"], BUY),
            tape("t", close + 2_000, "10.50", 10, &["@", "T"], BUY),
        ];
        let to_ms = closing_window_end(calendar(), close);
        let bars = bars_from_trades(
            &trades,
            &aapl(),
            Timeframe::Second,
            close - 2_000,
            to_ms,
            source(),
            to_ms,
        )
        .unwrap();
        assert_eq!(
            bars.iter().map(|bar| bar.start_ms).collect::<Vec<_>>(),
            [close - 2_000, close - 1_000]
        );
        assert_eq!(bars.last().unwrap().close, dec("10.10"));
        assert!(bars.last().unwrap().is_final);
        assert_eq!(bars.last().unwrap().base_volume, Decimal::from(4_000));
        // Read only up to the close, the print is missing and nothing settles.
        let early = bars_from_trades(
            &trades,
            &aapl(),
            Timeframe::Second,
            close - 2_000,
            close,
            source(),
            close,
        )
        .unwrap();
        assert_eq!(early.last().unwrap().start_ms, close - 2_000);
        assert!(early.last().unwrap().is_final);
    }

    /// Outside closing windows and on 24x7 venues nothing moves.
    #[test]
    fn closing_window_helpers_leave_other_times_alone() {
        let close = trading_session().close_ms;
        let crypto: Instrument = "binance:perp:BTCUSDT".parse().unwrap();
        let no_calendar = joseph_market_core::calendar::for_instrument(&crypto);
        assert_eq!(closing_window_end(calendar(), close - 1), close - 1);
        assert_eq!(
            closing_window_end(calendar(), close + 60_000),
            close + 60_000
        );
        assert_eq!(
            closing_window_end(calendar(), close + 59_999),
            close + 60_000
        );
        assert_eq!(closing_window_end(no_calendar, close), close);
        // Before the calendar's first session.
        assert_eq!(closing_window_end(calendar(), 0), 0);
        assert_eq!(
            settled_until(calendar(), Timeframe::Second, close + 10_000),
            close - 1_000
        );
        assert_eq!(
            settled_until(calendar(), Timeframe::Second, close + 60_000),
            close + 60_000
        );
        assert_eq!(
            settled_until(no_calendar, Timeframe::Second, close + 10_000),
            close + 10_000
        );
        // A volume-only trade never emits, but still moves the newest bar.
        let open = trading_session().open_ms;
        let mut builder = builder(Timeframe::Second, 600);
        builder.start_segment(Some(open - 10_000));
        let bars = builder.add(
            &[
                at_open("a", 0, "10", 1),
                tape("b", open + SECOND, "99", 5, &["I"], BUY),
            ],
            open,
        );
        assert_eq!(bars.len(), 1);
        assert_eq!(bars[0].base_volume, Decimal::ONE);
    }

    /// Nothing is covered before the first trade, nor its partial bar.
    #[test]
    fn seconds_builder_coverage_starts_after_the_partial_bar() {
        let open = trading_session().open_ms;
        let mut builder = builder(Timeframe::Second, 600);
        builder.start_segment(None);
        assert!(builder.coverage(open + 10_000).is_none());
        builder.add(&[at_open("1", 2_500, "10", 1)], open + 3_000);
        assert_eq!(
            builder.coverage(open + 10_000),
            Some((open + 3_000, open + 10_000))
        );
        assert!(builder.coverage(open + 3_000).is_none());
        builder.start_segment(Some(open + 20_000));
        assert_eq!(
            builder.coverage(open + 25_000),
            Some((open + 20_000, open + 25_000))
        );
    }
}
