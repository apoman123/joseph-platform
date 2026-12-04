// SPDX-License-Identifier: AGPL-3.0-only
//! Proven coverage spans and calendar-aware gap detection.
//!
//! Sparse-bar sources (Alpaca, Fugle, the Taiwan official reports) publish
//! no bar for an interval without trades. A fetch states the spans it
//! delivered completely, so a slot there without a bar had no trades and is
//! no gap, while an uncovered missing bar stays a reported gap. Bars follow
//! the instrument's session calendar: time between sessions belongs to no bar
//! and is never a gap. Nothing here synthesizes or interpolates OHLC.

use crate::{calendar::ExchangeCalendar, merge};
use joseph_contracts::{Candle, Timeframe};
use std::collections::BTreeMap;

/// Half-open `[from_ms, to_ms)` interval in UTC epoch milliseconds.
pub type Span = (u64, u64);

/// Candles of one fetch and the spans it proved complete.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CandleCoverage {
    /// Ascending candles.
    pub candles: Vec<Candle>,
    /// Spans in which every bar of the series was delivered; empty for
    /// dense sources, which prove nothing about missing bars.
    pub covered: Vec<Span>,
    /// True when no page or size cap truncated the fetch, so repeating it
    /// now cannot return more bars.
    pub complete: bool,
}

impl CandleCoverage {
    /// Wraps `candles` of a dense source, which proves no coverage.
    pub fn dense(candles: Vec<Candle>) -> Self {
        Self {
            candles,
            covered: Vec::new(),
            complete: false,
        }
    }
}

/// Unites the overlapping or touching `spans`, ignoring empty ones.
pub fn merge_spans(spans: impl IntoIterator<Item = Span>) -> Vec<Span> {
    let mut sorted: Vec<Span> = spans.into_iter().filter(|(low, high)| high > low).collect();
    sorted.sort_unstable();
    let mut out: Vec<Span> = Vec::with_capacity(sorted.len());
    for (low, high) in sorted {
        match out.last_mut() {
            Some(last) if low <= last.1 => last.1 = last.1.max(high),
            _ => out.push((low, high)),
        }
    }
    out
}

/// Restricts disjoint ascending `spans` to `[from_ms, to_ms)`.
pub fn clip_spans(spans: &[Span], from_ms: u64, to_ms: u64) -> Vec<Span> {
    spans
        .iter()
        .map(|&(low, high)| (low.max(from_ms), high.min(to_ms)))
        .filter(|(low, high)| high > low)
        .collect()
}

/// Removes `holes` from `spans`, returning the disjoint ascending remainder.
pub fn subtract_spans(
    spans: impl IntoIterator<Item = Span>,
    holes: impl IntoIterator<Item = Span>,
) -> Vec<Span> {
    let mut remainder = merge_spans(spans);
    for (hole_low, hole_high) in merge_spans(holes) {
        let mut cut = Vec::with_capacity(remainder.len() + 1);
        for (low, high) in remainder {
            if high <= hole_low || low >= hole_high {
                cut.push((low, high));
                continue;
            }
            if low < hole_low {
                cut.push((low, hole_low));
            }
            if high > hole_high {
                cut.push((hole_high, high));
            }
        }
        remainder = cut;
    }
    remainder
}

/// Keeps the bars of `gap` at `timeframe` on `calendar` whose slots are not
/// wholly inside the disjoint ascending coverage `spans`.
fn uncovered_bars(
    gap: Span,
    spans: &[Span],
    timeframe: Timeframe,
    calendar: &ExchangeCalendar,
) -> Vec<Span> {
    let (low, high) = gap;
    let mut holes = Vec::new();
    let mut cursor = low;
    let first = spans.partition_point(|&(_, end)| end <= low);
    for &(span_low, span_high) in &spans[first..] {
        if span_low >= high {
            break;
        }
        if span_low > cursor {
            holes.push((cursor, span_low));
        }
        cursor = cursor.max(span_high);
        if cursor >= high {
            break;
        }
    }
    if cursor < high {
        holes.push((cursor, high));
    }
    let mut pieces: Vec<Span> = Vec::new();
    for (hole_low, hole_high) in holes {
        let floor = calendar.floor(timeframe, hole_low);
        let start = match floor {
            Some(start)
                if calendar
                    .end_of(timeframe, start)
                    .is_some_and(|end| end > hole_low) =>
            {
                Some(start)
            }
            _ => calendar.ceil(timeframe, hole_low),
        };
        let Some(start) = start.filter(|start| *start < hole_high) else {
            // No bar overlaps the hole (time between sessions).
            continue;
        };
        let end = if hole_high >= high {
            high
        } else {
            calendar
                .ceil(timeframe, hole_high)
                .map_or(high, |next| next.min(high))
        };
        match pieces.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => pieces.push((start, end)),
        }
    }
    pieces
}

/// Finds missing `timeframe` bars on `calendar` in `[from_ms, to_ms)`.
///
/// `starts` lists the bar starts present, in any order. A missing bar whose
/// slot lies wholly inside the `covered` spans had no trades and is not a
/// gap. Each gap starts at the first missing bar and ends at the next bar
/// that is present or covered, or at `to_ms`. The time between sessions is
/// never a gap.
pub fn find_gaps(
    starts: impl IntoIterator<Item = u64>,
    timeframe: Timeframe,
    from_ms: u64,
    to_ms: u64,
    calendar: &ExchangeCalendar,
    covered: &[Span],
) -> Vec<Span> {
    let Some(first) = calendar.ceil(timeframe, from_ms) else {
        return Vec::new();
    };
    let mut present: Vec<u64> = starts
        .into_iter()
        .filter(|start| first <= *start && *start < to_ms && calendar.is_aligned(timeframe, *start))
        .collect();
    present.sort_unstable();
    present.dedup();
    let mut gaps = Vec::new();
    let mut cursor = first;
    for start in present {
        if start > cursor {
            gaps.push((cursor, start));
        }
        cursor = calendar.shift(timeframe, start, 1).unwrap_or(to_ms);
    }
    if cursor < to_ms {
        gaps.push((cursor, to_ms));
    }
    let spans = merge_spans(covered.iter().copied());
    if spans.is_empty() {
        return gaps;
    }
    gaps.into_iter()
        .flat_map(|gap| uncovered_bars(gap, &spans, timeframe, calendar))
        .collect()
}

/// Keeps `rows` starting in `[start_ms, end_ms)`, one per start with the
/// later observation winning, and only the newest `limit` bars.
pub fn clip_range(
    rows: Vec<Candle>,
    start_ms: u64,
    end_ms: u64,
    limit: Option<u64>,
) -> Vec<Candle> {
    let mut by_start = BTreeMap::new();
    for row in rows {
        if start_ms <= row.start_ms && row.start_ms < end_ms {
            by_start.insert(row.start_ms, row);
        }
    }
    let ordered: Vec<Candle> = by_start.into_values().collect();
    match limit.and_then(|limit| usize::try_from(limit).ok()) {
        Some(limit) => {
            let skip = ordered.len().saturating_sub(limit);
            ordered.into_iter().skip(skip).collect()
        }
        None => ordered,
    }
}

/// Clips fetched `rows` and the spans they `covered` to a request of
/// `[start_ms, end_ms)` and at most `limit` newest bars. Coverage is kept
/// only where the returned candles are: when the limit dropped older bars,
/// from the oldest bar returned, and nowhere when it kept none.
pub fn candle_coverage(
    rows: Vec<Candle>,
    start_ms: u64,
    end_ms: u64,
    limit: Option<u64>,
    covered: impl IntoIterator<Item = Span>,
    complete: bool,
) -> CandleCoverage {
    let all = clip_range(rows, start_ms, end_ms, None);
    let total = all.len();
    let kept = clip_range(all, start_ms, end_ms, limit);
    let low = if kept.len() < total {
        kept.first().map_or(end_ms, |bar| bar.start_ms)
    } else {
        start_ms
    };
    CandleCoverage {
        covered: clip_spans(&merge_spans(covered), low, end_ms),
        candles: kept,
        complete,
    }
}

/// Sorts `candles` of one series by start, merging duplicate observations of
/// each bar with the stream rules: a closed bar never reopens and a stale or
/// identical observation is dropped.
pub fn sort_unique(candles: impl IntoIterator<Item = Candle>) -> Vec<Candle> {
    let mut ordered: Vec<Candle> = candles.into_iter().collect();
    ordered.sort_by_key(|candle| (candle.start_ms, candle.received_at_ms));
    let mut by_start: BTreeMap<u64, Candle> = BTreeMap::new();
    for candle in ordered {
        let start = candle.start_ms;
        if let Some(merged) = merge(by_start.get(&start), candle) {
            by_start.insert(start, merged);
        }
    }
    by_start.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar::XNYS;
    use joseph_contracts::{FeedState, Source};

    /// 2026-11-20 09:30 New York (EST) in epoch milliseconds.
    const OPEN: u64 = 1_795_185_000_000;
    /// One minute in milliseconds.
    const MINUTE: u64 = 60_000;

    /// Builds a final NYSE minute bar of AAPL starting at `start`.
    fn bar(start: u64) -> Candle {
        Candle {
            instrument_id: "nasdaq:stock:AAPL".parse().unwrap(),
            timeframe: Timeframe::Minute,
            start_ms: start,
            end_ms: start + MINUTE,
            open: 1.into(),
            high: 1.into(),
            low: 1.into(),
            close: 1.into(),
            base_volume: 1.into(),
            quote_turnover: None,
            trade_count: None,
            taker_buy_base_volume: None,
            taker_buy_method: None,
            is_final: true,
            revision: 0,
            source: Source::MOCK_REST,
            feed_state: FeedState::Live,
            received_at_ms: start + MINUTE,
            event_ts_ms: None,
        }
    }

    /// Merges, clips and subtracts spans as half-open intervals.
    #[test]
    fn combines_spans() {
        assert_eq!(
            merge_spans([(5, 7), (1, 3), (3, 4), (6, 9), (2, 2)]),
            [(1, 4), (5, 9)]
        );
        assert_eq!(clip_spans(&[(1, 4), (5, 9)], 2, 6), [(2, 4), (5, 6)]);
        assert_eq!(
            subtract_spans([(0, 10)], [(2, 3), (5, 12)]),
            [(0, 2), (3, 5)]
        );
        assert_eq!(subtract_spans([(0, 10)], []), [(0, 10)]);
    }

    /// A quiet minute in a covered window is neither a gap nor refetched,
    /// while an uncovered outage stays a gap.
    #[test]
    fn separates_quiet_minutes_from_outages() {
        let starts = [OPEN, OPEN + 2 * MINUTE, OPEN + 5 * MINUTE];
        let end = OPEN + 6 * MINUTE;
        let dense = find_gaps(starts, Timeframe::Minute, OPEN, end, &XNYS, &[]);
        assert_eq!(
            dense,
            [
                (OPEN + MINUTE, OPEN + 2 * MINUTE),
                (OPEN + 3 * MINUTE, OPEN + 5 * MINUTE)
            ]
        );
        let covered = [(OPEN, OPEN + 4 * MINUTE)];
        let sparse = find_gaps(starts, Timeframe::Minute, OPEN, end, &XNYS, &covered);
        assert_eq!(sparse, [(OPEN + 4 * MINUTE, OPEN + 5 * MINUTE)]);
        let all = [(OPEN, end)];
        assert!(find_gaps(starts, Timeframe::Minute, OPEN, end, &XNYS, &all).is_empty());
    }

    /// Never reports nights, weekends or holidays as gaps.
    #[test]
    fn excludes_closed_market_time() {
        let close = OPEN + 390 * MINUTE;
        // Friday's last minute and the next Monday's first minute.
        let monday = 1_795_444_200_000;
        let gaps = find_gaps(
            [close - MINUTE, monday],
            Timeframe::Minute,
            close - MINUTE,
            monday + MINUTE,
            &XNYS,
            &[],
        );
        assert!(gaps.is_empty(), "{gaps:?}");
        let hours = find_gaps([OPEN], Timeframe::Hour, OPEN, close + 3_600_000, &XNYS, &[]);
        assert_eq!(hours, [(OPEN + 3_600_000, close + 3_600_000)]);
    }

    /// Keeps coverage only where the limited candles are.
    #[test]
    fn clips_coverage_to_the_returned_candles() {
        let rows = vec![bar(OPEN), bar(OPEN + MINUTE), bar(OPEN + 2 * MINUTE)];
        let end = OPEN + 3 * MINUTE;
        let all = candle_coverage(rows.clone(), OPEN, end, None, [(OPEN, end)], true);
        assert_eq!(all.covered, [(OPEN, end)]);
        let newest = candle_coverage(rows.clone(), OPEN, end, Some(2), [(OPEN, end)], true);
        assert_eq!(newest.candles.len(), 2);
        assert_eq!(newest.covered, [(OPEN + MINUTE, end)]);
        let none = candle_coverage(rows, OPEN, end, Some(0), [(OPEN, end)], true);
        assert!(none.candles.is_empty() && none.covered.is_empty());
    }

    /// Keeps a final observation over a later provisional one.
    #[test]
    fn sorts_and_merges_duplicates() {
        let mut open = bar(OPEN);
        open.is_final = false;
        open.received_at_ms += 1;
        let merged = sort_unique([bar(OPEN + MINUTE), open, bar(OPEN)]);
        assert_eq!(merged.len(), 2);
        assert!(merged[0].is_final);
    }
}
