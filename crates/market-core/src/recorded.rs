// SPDX-License-Identifier: MIT
//! Recorded public trades: coverage, archived seconds and true delta, ported
//! from the Python service's `joseph.market_data.domain.recorded_trades` rule
//! for rule.
//!
//! The engine records the venue's public trades as 1s aggregates (the candles
//! folded from trades, see [`crate::trade_bars`]) together with explicit
//! *coverage*: venue-time intervals in which every trade was recorded. Only
//! complete seconds are archived, so an aggregate never double counts or
//! misses a trade, and coverage intervals are whole seconds. From that
//! archive:
//!
//! * seconds bars of any seconds timeframe are rebuilt for buckets that lie
//!   wholly inside one coverage interval (same rules as the live builder:
//!   empty buckets after a recorded trade are flat at its close; nothing is
//!   filled before the first recorded trade of an interval);
//! * a 1m-and-above bar gets a true delta (`taker_buy_base_volume` with
//!   `taker_buy_method = taker`) only when its whole span lies inside one
//!   coverage interval, every recorded trade of the span has a published
//!   aggressor side, and the recorded volume equals the bar's volume (within
//!   [`VOLUME_TOLERANCE`], which absorbs venues' float rounding). Any other
//!   bar keeps no taker volume, so indicators use their labelled estimate.

use crate::{
    coverage::{self, Span},
    trade_bars::{BarLabels, TradeBarBuilder},
    trades::{TradeCoverage, sort_trades},
};
use joseph_contracts::{BuyVolumeMethod, Candle, FeedState, Instrument, Source, Timeframe};
use rust_decimal::Decimal;
use std::collections::BTreeMap;

/// One second in milliseconds.
const SECOND_MS: u64 = 1_000;
/// One minute in milliseconds.
const MINUTE_MS: u64 = 60_000;
/// Bars a sparse trade interval is folded with, so days of quiet stay cheap.
const ARCHIVE_RETENTION_BARS: u64 = 600;
/// Relative difference tolerated between recorded and kline volume.
pub const VOLUME_TOLERANCE: Decimal = Decimal::from_parts(1, 0, 0, false, 6);

/// Rounds a time up to a multiple of `unit_ms`.
///
/// Returns the smallest multiple of `unit_ms` not below `ts_ms`.
pub fn ceil_to(ts_ms: u64, unit_ms: u64) -> u64 {
    ts_ms.div_ceil(unit_ms) * unit_ms
}

/// Rounds a time down to a multiple of `unit_ms`.
///
/// Returns the largest multiple of `unit_ms` not above `ts_ms`.
pub fn floor_to(ts_ms: u64, unit_ms: u64) -> u64 {
    ts_ms - ts_ms % unit_ms
}

/// Shrinks a complete interval to the whole seconds inside it.
///
/// Returns `(start, end)` aligned to seconds, or None when no whole second
/// lies inside.
pub fn whole_seconds(from_ms: u64, to_ms: u64) -> Option<Span> {
    let start = ceil_to(from_ms, SECOND_MS);
    let end = floor_to(to_ms, SECOND_MS);
    (end > start).then_some((start, end))
}

/// Unites intervals that overlap or touch.
///
/// Empty ones are ignored; returns disjoint ascending intervals.
pub fn merge(intervals: &[Span]) -> Vec<Span> {
    coverage::merge_spans(intervals.iter().copied())
}

/// Checks whether one interval contains `[start_ms, end_ms)`.
///
/// `intervals` must be disjoint ascending.
pub fn covering(intervals: &[Span], start_ms: u64, end_ms: u64) -> bool {
    let count = intervals.partition_point(|&(low, _)| low <= start_ms);
    count > 0 && end_ms <= intervals[count - 1].1
}

/// Lists the parts of `[start_ms, end_ms)` outside the intervals.
///
/// `intervals` must be disjoint ascending; returns ascending holes.
pub fn uncovered(intervals: &[Span], start_ms: u64, end_ms: u64) -> Vec<Span> {
    let mut holes: Vec<Span> = Vec::new();
    let mut cursor = start_ms;
    for &(low, high) in intervals {
        if high <= cursor {
            continue;
        }
        if low >= end_ms {
            break;
        }
        if low > cursor {
            holes.push((cursor, low.min(end_ms)));
        }
        cursor = cursor.max(high);
        if cursor >= end_ms {
            break;
        }
    }
    if cursor < end_ms {
        holes.push((cursor, end_ms));
    }
    holes
}

/// Drops coverage before a retention cut-off.
///
/// `intervals` must be disjoint ascending; returns intervals restricted to
/// `[before_ms, inf)`.
pub fn clip(intervals: &[Span], before_ms: u64) -> Vec<Span> {
    coverage::clip_spans(intervals, before_ms, u64::MAX)
}

/// Checks whether a built 1s bar is stored as a recorded aggregate.
///
/// Flat (no-trade) seconds are not stored: coverage already proves them.
/// Returns True for a final 1s bar with traded volume.
pub fn archivable(bar: &Candle) -> bool {
    bar.timeframe == Timeframe::Second && bar.is_final && bar.base_volume > Decimal::ZERO
}

/// Folds a complete trade interval into archivable 1s aggregates.
///
/// The live seconds builder is used (with a short flat-run window, so a
/// sparse interval of days stays cheap); flat seconds are implied by the
/// returned coverage rather than stored. Returns
/// `(aggregates, whole-second coverage)`; the coverage is None when no whole
/// second lies inside the interval.
pub fn archivable_seconds(
    coverage: &TradeCoverage,
    instrument: &Instrument,
    source: Source,
    now_ms: u64,
) -> (Vec<Candle>, Option<Span>) {
    let Some(window) = whole_seconds(coverage.from_ms, coverage.to_ms) else {
        return (Vec::new(), None);
    };
    let (window_start, window_end) = window;
    let mut builder = TradeBarBuilder::new(
        instrument.clone(),
        Timeframe::Second,
        BarLabels {
            source,
            feed_state: FeedState::Live,
            buy_volume_method: None,
        },
        ARCHIVE_RETENTION_BARS,
        coverage.trades.len().max(1),
    );
    builder.start_segment(Some(coverage.from_ms));
    let mut bars: BTreeMap<u64, Candle> = BTreeMap::new();
    let ordered = sort_trades(coverage.trades.clone());
    for candle in builder.add(&ordered, now_ms) {
        bars.insert(candle.start_ms, candle);
    }
    for candle in builder.finalize_through(coverage.to_ms, now_ms) {
        bars.insert(candle.start_ms, candle);
    }
    let kept = bars
        .into_values()
        .filter(|bar| archivable(bar) && window_start <= bar.start_ms && bar.end_ms <= window_end)
        .collect();
    (kept, Some(window))
}

/// Builds a no-trade bar at the previous close.
///
/// `previous` is the last recorded 1s aggregate before the bar, `timeframe`
/// the seconds timeframe, `start_ms` the bar start and `now_ms` the receipt
/// time; returns a flat final candle (the live builder's convention).
fn flat(previous: &Candle, timeframe: Timeframe, start_ms: u64, now_ms: u64) -> Candle {
    let price = previous.close;
    Candle {
        instrument_id: previous.instrument_id.clone(),
        timeframe,
        start_ms,
        end_ms: timeframe
            .end_of(start_ms)
            .expect("a seconds bar start has an end"),
        open: price,
        high: price,
        low: price,
        close: price,
        base_volume: Decimal::ZERO,
        quote_turnover: Some(Decimal::ZERO),
        trade_count: Some(0),
        taker_buy_base_volume: Some(Decimal::ZERO),
        taker_buy_method: Some(BuyVolumeMethod::Taker),
        is_final: true,
        revision: 0,
        source: previous.source,
        feed_state: previous.feed_state,
        received_at_ms: now_ms,
        event_ts_ms: None,
    }
}

/// Sums `values` when every one is present, else returns None. Sums are
/// normalized, as Python writes every decimal without trailing zeros.
fn total(values: impl Iterator<Item = Option<Decimal>>) -> Option<Decimal> {
    values.sum::<Option<Decimal>>().map(|sum| sum.normalize())
}

/// Returns how the buy volume of `candle` was obtained: None without a buy
/// volume, its label, or taker for an unlabelled one.
fn buy_volume_method(candle: &Candle) -> Option<BuyVolumeMethod> {
    candle
        .taker_buy_base_volume
        .map(|_| candle.taker_buy_method.unwrap_or(BuyVolumeMethod::Taker))
}

/// Sums the buy volume of `children` when they share one method and keeps
/// their own label when they agree, so folding unlabelled bars yields an
/// unlabelled parent like a native one.
fn buy_volume(children: &[Candle]) -> (Option<Decimal>, Option<BuyVolumeMethod>) {
    let Some(taker) = total(children.iter().map(|c| c.taker_buy_base_volume)) else {
        return (None, None);
    };
    let first = &children[0];
    if children
        .iter()
        .any(|c| buy_volume_method(c) != buy_volume_method(first))
    {
        return (None, None);
    }
    if children
        .iter()
        .all(|c| c.taker_buy_method == first.taker_buy_method)
    {
        (Some(taker), first.taker_buy_method)
    } else {
        (Some(taker), buy_volume_method(first))
    }
}

/// Folds the non-empty, ascending `children` into one final `timeframe` bar
/// over `[start_ms, end_ms)`, keeping the newest child's source raw (no
/// `.agg` suffix), as the recorded archive labels its aggregates.
fn fold_with_source(
    children: &[Candle],
    timeframe: Timeframe,
    start_ms: u64,
    end_ms: u64,
) -> Candle {
    let (Some(first), Some(last)) = (children.first(), children.last()) else {
        unreachable!("a folded run of archived seconds is non-empty");
    };
    let (taker, method) = buy_volume(children);
    Candle {
        instrument_id: first.instrument_id.clone(),
        timeframe,
        start_ms,
        end_ms,
        open: first.open,
        high: children
            .iter()
            .map(|bar| bar.high)
            .max()
            .expect("a folded run is non-empty"),
        low: children
            .iter()
            .map(|bar| bar.low)
            .min()
            .expect("a folded run is non-empty"),
        close: last.close,
        base_volume: children
            .iter()
            .map(|bar| bar.base_volume)
            .sum::<Decimal>()
            .normalize(),
        quote_turnover: total(children.iter().map(|bar| bar.quote_turnover)),
        trade_count: children.iter().map(|bar| bar.trade_count).sum(),
        taker_buy_base_volume: taker,
        taker_buy_method: method,
        is_final: true,
        revision: children
            .iter()
            .map(|bar| bar.revision)
            .max()
            .expect("a folded run is non-empty"),
        source: last.source,
        feed_state: last.feed_state,
        received_at_ms: children
            .iter()
            .map(|bar| bar.received_at_ms)
            .max()
            .expect("a folded run is non-empty"),
        event_ts_ms: children.iter().filter_map(|bar| bar.event_ts_ms).max(),
    }
}

/// Rebuilds seconds bars from archived 1s aggregates.
///
/// `seconds` are the archived 1s aggregates in `[start_ms, end_ms)`,
/// ascending, `coverage` the disjoint ascending coverage intervals, and
/// `timeframe` the seconds timeframe to build. `previous` is the last
/// archived aggregate before `start_ms` (for the close of leading empty
/// buckets) and `now_ms` the receipt time stamped on flat bars. Returns the
/// final bars of every bucket wholly inside one coverage interval.
///
/// # Panics
///
/// For a timeframe that is not seconds.
pub fn rebuild_seconds(
    seconds: &[Candle],
    coverage: &[Span],
    timeframe: Timeframe,
    start_ms: u64,
    end_ms: u64,
    previous: Option<&Candle>,
    now_ms: u64,
) -> Vec<Candle> {
    assert!(
        timeframe.is_seconds(),
        "only seconds bars are rebuilt from 1s aggregates"
    );
    let starts: Vec<u64> = seconds.iter().map(|bar| bar.start_ms).collect();
    let mut out: Vec<Candle> = Vec::new();
    for &(low, high) in coverage {
        let begin = low.max(start_ms);
        let Some(floor) = timeframe.floor(begin) else {
            continue;
        };
        let mut cursor = if floor < begin {
            match timeframe.end_of(floor) {
                Some(next) => next,
                None => continue,
            }
        } else {
            floor
        };
        let stop = high.min(end_ms);
        while let Some(bucket_end) = timeframe.end_of(cursor).filter(|end| *end <= stop) {
            let lo = starts.partition_point(|&start| start < cursor);
            let hi = starts.partition_point(|&start| start < bucket_end);
            let inside = &seconds[lo..hi];
            if inside.is_empty() {
                let prior = if lo > 0 {
                    Some(&seconds[lo - 1])
                } else {
                    previous
                };
                // Flat only after a trade recorded in this coverage interval:
                // before it the price is unknown, so nothing is filled.
                if let Some(prior) = prior.filter(|bar| bar.start_ms >= low) {
                    out.push(flat(prior, timeframe, cursor, now_ms));
                }
            } else {
                out.push(fold_with_source(inside, timeframe, cursor, bucket_end));
            }
            cursor = bucket_end;
        }
    }
    out
}

/// Recorded trade totals of one minute (an archive roll-up).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MinuteFlow {
    /// Minute start, epoch milliseconds.
    pub start_ms: u64,
    /// Recorded base volume.
    pub base_volume: Decimal,
    /// Recorded buyer-aggressor volume, None when a trade of the minute had
    /// no published side.
    pub taker_buy_base_volume: Option<Decimal>,
}

/// Rolls archived 1s aggregates up into per-minute totals.
///
/// Returns ascending minute totals (minutes without trades are absent).
pub fn minute_flows(seconds: &[Candle]) -> Vec<MinuteFlow> {
    let mut volumes: BTreeMap<u64, Decimal> = BTreeMap::new();
    let mut takers: BTreeMap<u64, Option<Decimal>> = BTreeMap::new();
    for bar in seconds {
        let minute = floor_to(bar.start_ms, MINUTE_MS);
        *volumes.entry(minute).or_insert(Decimal::ZERO) += bar.base_volume;
        let held = takers.get(&minute).copied().unwrap_or(Some(Decimal::ZERO));
        let next = match (held, bar.taker_buy_base_volume) {
            (Some(held), Some(taker)) => Some(held + taker),
            _ => None,
        };
        takers.insert(minute, next);
    }
    volumes
        .into_iter()
        .map(|(minute, base_volume)| MinuteFlow {
            start_ms: minute,
            base_volume,
            taker_buy_base_volume: takers.get(&minute).and_then(|taker| *taker),
        })
        .collect()
}

/// Recorded trade totals of a fully covered span.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RecordedFlow {
    /// Recorded base volume.
    pub base_volume: Decimal,
    /// Recorded buyer-aggressor volume.
    pub taker_buy_base_volume: Decimal,
}

/// Sums the recorded trades of a span that coverage proves complete.
///
/// `flows` are the minute totals, ascending (they may extend beyond the
/// span), `coverage` the disjoint ascending coverage intervals, and
/// `[start_ms, end_ms)` the minute-aligned span. Returns the totals, or None
/// when the span is not wholly covered, is not minute aligned, or a trade of
/// it had no published side.
pub fn span_flow(
    flows: &[MinuteFlow],
    coverage: &[Span],
    start_ms: u64,
    end_ms: u64,
) -> Option<RecordedFlow> {
    if !start_ms.is_multiple_of(MINUTE_MS) || !end_ms.is_multiple_of(MINUTE_MS) {
        return None;
    }
    if !covering(coverage, start_ms, end_ms) {
        return None;
    }
    let lo = flows.partition_point(|flow| flow.start_ms < start_ms);
    let hi = flows.partition_point(|flow| flow.start_ms < end_ms);
    let mut volume = Decimal::ZERO;
    let mut taker = Decimal::ZERO;
    for flow in &flows[lo..hi] {
        let buy = flow.taker_buy_base_volume?;
        volume += flow.base_volume;
        taker += buy;
    }
    Some(RecordedFlow {
        base_volume: volume,
        taker_buy_base_volume: taker,
    })
}

/// Checks that recorded trades account for the whole kline volume.
///
/// `recorded` is the sum of recorded trade quantities and `kline` the venue
/// bar's base volume; returns True when they agree within
/// [`VOLUME_TOLERANCE`] (relative).
pub fn volumes_agree(recorded: Decimal, kline: Decimal) -> bool {
    let scale = recorded.abs().max(kline.abs());
    (recorded - kline).abs() <= scale * VOLUME_TOLERANCE
}

/// Attaches a recorded true delta to a fully covered final bar.
///
/// `candle` is a final 1m-and-above bar without taker volume and `flow` the
/// recorded totals of its span (None when not covered). Returns the bar with
/// `taker_buy_base_volume` (capped at the bar's volume) and
/// `taker_buy_method = taker` when the recorded volume matches the bar's,
/// otherwise `candle` unchanged.
pub fn with_true_delta(candle: Candle, flow: Option<RecordedFlow>) -> Candle {
    let Some(flow) = flow else {
        return candle;
    };
    if !candle.is_final
        || candle.timeframe.is_seconds()
        || candle.taker_buy_base_volume.is_some()
        || !volumes_agree(flow.base_volume, candle.base_volume)
    {
        return candle;
    }
    Candle {
        taker_buy_base_volume: Some(flow.taker_buy_base_volume.min(candle.base_volume)),
        taker_buy_method: Some(BuyVolumeMethod::Taker),
        ..candle
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trade_bars::{DEFAULT_DEDUPE_CAPACITY, DEFAULT_RETENTION_BARS};
    use crate::trades::{AggressorSide, Trade};
    use std::str::FromStr;

    /// A minute boundary (2026-11-22).
    const T0: u64 = 1_795_349_040_000;

    /// Parses a decimal string.
    fn dec(value: &str) -> Decimal {
        Decimal::from_str(value).unwrap()
    }

    /// The recorded instrument.
    fn id() -> Instrument {
        "bitget:perp:BTCUSDT".parse().unwrap()
    }

    /// Builds a trade `ts` at `price` and `qty` on `side`.
    fn trade(ts: u64, price: &str, qty: &str, side: AggressorSide) -> Trade {
        Trade {
            trade_id: format!("{ts}-{price}-{qty}"),
            ts_ms: ts,
            received_at_ms: ts,
            price: dec(price),
            quantity: dec(qty),
            quote_quantity: None,
            side,
            aggregated: false,
        }
    }

    /// Builds an archived 1s aggregate: a final single-price bar of one trade.
    fn second(start: u64, price: &str, qty: &str, taker: Option<&str>) -> Candle {
        let price = dec(price);
        let qty = dec(qty);
        Candle {
            instrument_id: id(),
            timeframe: Timeframe::Second,
            start_ms: start,
            end_ms: start + 1_000,
            open: price,
            high: price,
            low: price,
            close: price,
            base_volume: qty,
            quote_turnover: Some(price * qty),
            trade_count: Some(1),
            taker_buy_base_volume: taker.map(dec),
            taker_buy_method: None,
            is_final: true,
            revision: 0,
            source: "bitget.trades".parse().unwrap(),
            feed_state: FeedState::Live,
            received_at_ms: start + 1_000,
            event_ts_ms: None,
        }
    }

    /// Builds a 1m kline without taker volume, final, starting at `T0`.
    fn minute(volume: &str) -> Candle {
        Candle {
            instrument_id: id(),
            timeframe: Timeframe::Minute,
            start_ms: T0,
            end_ms: T0 + 60_000,
            open: dec("10"),
            high: dec("11"),
            low: dec("9"),
            close: dec("10"),
            base_volume: dec(volume),
            quote_turnover: None,
            trade_count: None,
            taker_buy_base_volume: None,
            taker_buy_method: None,
            is_final: true,
            revision: 0,
            source: "bitget.rest".parse().unwrap(),
            feed_state: FeedState::Live,
            received_at_ms: T0 + 60_000,
            event_ts_ms: None,
        }
    }

    /// Coverage helpers round, merge, test containment, find holes and clip.
    #[test]
    fn interval_helpers() {
        assert_eq!(ceil_to(1_001, 1_000), 2_000);
        assert_eq!(floor_to(1_999, 1_000), 1_000);
        assert_eq!(whole_seconds(1_001, 3_500), Some((2_000, 3_000)));
        assert_eq!(whole_seconds(1_001, 2_500), None);
        let merged = merge(&[(5, 7), (0, 2), (2, 3), (4, 4), (6, 9)]);
        assert_eq!(merged, vec![(0, 3), (5, 9)]);
        assert!(covering(&merged, 0, 3));
        assert!(covering(&merged, 6, 9));
        assert!(!covering(&merged, 2, 6));
        // Python asserts `not covering(merged, -1, 1)`; epoch milliseconds are
        // non-negative here and the first interval starts at 0, so the closest
        // negative-free span crossing an interval edge stays uncovered.
        assert!(!covering(&merged, 0, 4));
        // Python's vector is `uncovered(merged, -2, 12) == [(-2, 0), (3, 5),
        // (9, 12)]`; clamping the negative bound to 0 drops the empty (-2, 0)
        // hole.
        assert_eq!(uncovered(&merged, 0, 12), vec![(3, 5), (9, 12)]);
        assert_eq!(uncovered(&merged, 0, 3), vec![]);
        assert_eq!(uncovered(&[(0, 1)], 5, 6), vec![(5, 6)]);
        assert_eq!(uncovered(&[(10, 20)], 0, 5), vec![(0, 5)]);
        assert_eq!(clip(&merged, 6), vec![(6, 9)]);
    }

    /// Empty seconds after a recorded trade are flat; gaps stay gaps.
    #[test]
    fn rebuild_seconds_fills_only_inside_coverage() {
        let seconds = [
            second(T0, "10", "1", Some("1")),
            second(T0 + 3_000, "12", "1", Some("1")),
        ];
        let coverage = [(T0, T0 + 5_000), (T0 + 9_000, T0 + 11_000)];
        let bars = rebuild_seconds(
            &seconds,
            &coverage,
            Timeframe::Second,
            T0 - 2_000,
            T0 + 12_000,
            None,
            0,
        );
        let starts: Vec<u64> = bars.iter().map(|bar| bar.start_ms - T0).collect();
        assert_eq!(starts, vec![0, 1_000, 2_000, 3_000, 4_000]);
        let flat = &bars[1];
        assert_eq!(
            (flat.open, flat.base_volume, flat.trade_count),
            (dec("10"), dec("0"), Some(0))
        );
        assert_eq!(flat.taker_buy_base_volume, Some(dec("0")));
        assert_eq!(bars[4].close, dec("12"));
        assert!(bars.iter().all(|bar| bar.is_final));
    }

    /// 5s buckets fold 1s aggregates; a prior aggregate seeds flat bars.
    #[test]
    fn rebuild_seconds_folds_wider_buckets_and_uses_previous() {
        let seconds = [
            second(T0 + 6_000, "11", "2", Some("1")),
            second(T0 + 7_000, "13", "1", None),
        ];
        let coverage = [(T0 - 5_000, T0 + 13_000)];
        let previous = second(T0 - 4_000, "9", "1", Some("1"));
        let bars = rebuild_seconds(
            &seconds,
            &coverage,
            Timeframe::FiveSeconds,
            T0 + 1,
            T0 + 13_000,
            Some(&previous),
            7,
        );
        let starts: Vec<u64> = bars.iter().map(|bar| bar.start_ms - T0).collect();
        assert_eq!(starts, vec![5_000]);
        let folded = &bars[0];
        assert_eq!(
            (folded.open, folded.close, folded.high, folded.low),
            (dec("11"), dec("13"), dec("13"), dec("11"))
        );
        assert_eq!(folded.base_volume, dec("3"));
        assert_eq!(folded.taker_buy_base_volume, None);
        let early = rebuild_seconds(
            &[],
            &coverage,
            Timeframe::FiveSeconds,
            T0,
            T0 + 5_000,
            Some(&previous),
            7,
        );
        let early_pairs: Vec<(u64, Decimal)> =
            early.iter().map(|bar| (bar.start_ms, bar.close)).collect();
        assert_eq!(early_pairs, vec![(T0, dec("9"))]);
        let stale = rebuild_seconds(
            &[],
            &[(T0, T0 + 5_000)],
            Timeframe::FiveSeconds,
            T0,
            T0 + 5_000,
            Some(&previous),
            7,
        );
        assert!(stale.is_empty());
    }

    /// A non-seconds timeframe is rejected, as Python's ValueError is.
    #[test]
    #[should_panic(expected = "only seconds bars are rebuilt from 1s aggregates")]
    fn rebuild_seconds_rejects_non_seconds_timeframe() {
        rebuild_seconds(&[], &[], Timeframe::Minute, 0, 1, None, 0);
    }

    /// Only a fully covered bar whose volume matches gets a true delta.
    #[test]
    fn true_delta_needs_full_coverage_and_matching_volume() {
        let seconds = [
            second(T0 + 1_000, "10", "2", Some("2")),
            second(T0 + 30_000, "10", "3", Some("1")),
        ];
        let flows = minute_flows(&seconds);
        assert_eq!(
            flows,
            vec![MinuteFlow {
                start_ms: T0,
                base_volume: dec("5"),
                taker_buy_base_volume: Some(dec("3")),
            }]
        );
        let full = [(T0 - 1_000, T0 + 61_000)];
        let flow = span_flow(&flows, &full, T0, T0 + 60_000);
        assert_eq!(
            flow,
            Some(RecordedFlow {
                base_volume: dec("5"),
                taker_buy_base_volume: dec("3"),
            })
        );
        let enriched = with_true_delta(minute("5"), flow);
        assert_eq!(enriched.taker_buy_base_volume, Some(dec("3")));
        assert_eq!(enriched.taker_buy_method, Some(BuyVolumeMethod::Taker));
        let partial = [(T0 + 1_000, T0 + 61_000)];
        assert_eq!(span_flow(&flows, &partial, T0, T0 + 60_000), None);
        let bar = minute("5");
        assert_eq!(with_true_delta(bar.clone(), None), bar);
        assert_eq!(
            with_true_delta(minute("6"), flow).taker_buy_base_volume,
            None
        );
        let mut live = minute("5");
        live.is_final = false;
        assert_eq!(with_true_delta(live.clone(), flow), live);
        assert_eq!(span_flow(&flows, &full, T0 + 1, T0 + 60_000), None);
    }

    /// A recorded trade without a published side voids the span's delta.
    #[test]
    fn unknown_aggressor_side_blocks_the_delta() {
        let flows = minute_flows(&[
            second(T0, "10", "1", Some("1")),
            second(T0 + 1_000, "10", "1", None),
        ]);
        assert_eq!(flows[0].taker_buy_base_volume, None);
        let span = span_flow(&flows, &[(T0, T0 + 60_000)], T0, T0 + 60_000);
        assert_eq!(span, None);
    }

    /// Venue float artifacts pass; a missing trade does not.
    #[test]
    fn volumes_agree_within_float_rounding() {
        assert!(volumes_agree(dec("10.92266"), dec("10.922659999999")));
        assert!(!volumes_agree(dec("10.9"), dec("10.92266")));
        assert!(volumes_agree(dec("0"), dec("0")));
    }

    /// Only final traded seconds are stored as aggregates.
    #[test]
    fn flat_and_live_bars_are_not_archived() {
        let mut builder = TradeBarBuilder::new(
            id(),
            Timeframe::Second,
            BarLabels {
                source: "binance.trades".parse().unwrap(),
                feed_state: FeedState::Live,
                buy_volume_method: None,
            },
            DEFAULT_RETENTION_BARS,
            DEFAULT_DEDUPE_CAPACITY,
        );
        builder.start_segment(Some(T0));
        let bars = builder.add(
            &[
                trade(T0 + 100, "10", "1", AggressorSide::Buy),
                trade(T0 + 3_100, "11", "2", AggressorSide::Sell),
            ],
            T0 + 4_000,
        );
        let stored: Vec<u64> = bars
            .iter()
            .filter(|bar| archivable(bar))
            .map(|bar| bar.start_ms - T0)
            .collect();
        assert_eq!(stored, vec![0]);
        assert!(bars.iter().any(|bar| bar.base_volume == Decimal::ZERO));
    }
}
