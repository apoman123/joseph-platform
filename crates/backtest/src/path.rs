// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! The intrabar price path TradingView's broker emulator assumes.
//!
//! Ported from OpenTern `crates/engine/src/broker.rs` (`Broker::path`,
//! `Broker::trigger`, `PriceHit`) at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes in the port: the
//! path is a list of points instead of four, so the bar magnifier can chain
//! lower-timeframe bars (OpenTern logged `use_bar_magnifier` and ignored
//! it). The jump from one lower bar's close to the next one's open is a
//! gap: price is not assumed to trade between them, so a level crossed
//! there fills at the next open, as between chart bars.

use crate::bar::Bar;

/// The price that triggers a fill, and the price the fill gets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PriceHit {
    /// Where on the path the order triggers.
    pub(crate) tick: f64,
    /// The price credited to the fill.
    pub(crate) fill: f64,
}

/// The points price visits within one chart bar.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Path {
    /// Prices in the order they are visited.
    pub(crate) points: Vec<f64>,
    /// Whether the segment from point `i` to `i + 1` is a gap.
    pub(crate) gaps: Vec<bool>,
}

/// Returns the four points of `bar`: open, then the nearer of high and low
/// (high on a tie), then the other, then close.
fn ohlc(bar: &Bar) -> [f64; 4] {
    if (bar.high - bar.open).abs() <= (bar.open - bar.low).abs() {
        [bar.open, bar.high, bar.low, bar.close]
    } else {
        [bar.open, bar.low, bar.high, bar.close]
    }
}

impl Path {
    /// Returns the standard four-point path of `bar`.
    pub(crate) fn of(bar: &Bar) -> Self {
        Self {
            points: ohlc(bar).to_vec(),
            gaps: vec![false; 3],
        }
    }

    /// Returns the path through `intrabar`, the bar's lower-timeframe bars,
    /// or the standard path of `bar` when there are none.
    pub(crate) fn magnified(bar: &Bar, intrabar: &[Bar]) -> Self {
        if intrabar.is_empty() {
            return Self::of(bar);
        }
        let mut points = Vec::with_capacity(intrabar.len() * 4);
        let mut gaps = Vec::with_capacity(intrabar.len() * 4);
        for (i, lower) in intrabar.iter().enumerate() {
            if i > 0 {
                gaps.push(true);
            }
            points.extend_from_slice(&ohlc(lower));
            gaps.extend_from_slice(&[false; 3]);
        }
        Self { points, gaps }
    }

    /// Returns the number of segments.
    pub(crate) fn segments(&self) -> usize {
        self.points.len().saturating_sub(1)
    }

    /// Returns segment `i` as its start and end; a gap segment starts at its
    /// end, so only the price after the jump is traded.
    pub(crate) fn segment(&self, i: usize) -> (f64, f64) {
        let end = self.points[i + 1];
        if self.gaps[i] {
            (end, end)
        } else {
            (self.points[i], end)
        }
    }
}

/// Returns where a stop or limit triggers on the way from `a` to `b`, if it
/// does, for an order that buys when `buy`.
///
/// A price already through the level at `a` fills at `a` (a gap). A buy
/// limit or sell stop fills when price falls to its level; a buy stop or
/// sell limit when it rises to it. A stop-limit triggers on its stop.
pub(crate) fn trigger(
    limit: Option<f64>,
    stop: Option<f64>,
    buy: bool,
    a: f64,
    b: f64,
) -> Option<f64> {
    let (lo, hi) = (a.min(b), a.max(b));
    let at = |level: f64, falling: bool| -> Option<f64> {
        if falling {
            if a <= level {
                Some(a)
            } else if lo <= level {
                Some(level)
            } else {
                None
            }
        } else if a >= level {
            Some(a)
        } else if hi >= level {
            Some(level)
        } else {
            None
        }
    };
    match (limit, stop) {
        (Some(limit), None) => at(limit, buy),
        (_, Some(stop)) => at(stop, !buy),
        (None, None) => Some(a),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that the path goes to the nearer extreme first.
    #[test]
    fn path_visits_the_nearer_extreme_first() {
        let up = Bar::new(0, 100.0, 103.0, 90.0, 95.0, 0.0);
        assert_eq!(Path::of(&up).points, [100.0, 103.0, 90.0, 95.0]);
        let down = Bar::new(0, 100.0, 110.0, 97.0, 105.0, 0.0);
        assert_eq!(Path::of(&down).points, [100.0, 97.0, 110.0, 105.0]);
        let tie = Bar::new(0, 100.0, 105.0, 95.0, 100.0, 0.0);
        assert_eq!(Path::of(&tie).points, [100.0, 105.0, 95.0, 100.0]);
    }

    /// Checks that lower-timeframe bars chain with gaps between them.
    #[test]
    fn magnified_path_chains_lower_bars_with_gaps() {
        let bar = Bar::new(0, 100.0, 104.0, 96.0, 101.0, 0.0);
        let lower = [
            Bar::new(0, 100.0, 104.0, 99.0, 103.0, 0.0),
            Bar::new(1, 102.0, 103.0, 96.0, 101.0, 0.0),
        ];
        let path = Path::magnified(&bar, &lower);
        assert_eq!(
            path.points,
            [100.0, 99.0, 104.0, 103.0, 102.0, 103.0, 96.0, 101.0]
        );
        assert_eq!(path.gaps, [false, false, false, true, false, false, false]);
        assert_eq!(path.segments(), 7);
        assert_eq!(path.segment(3), (102.0, 102.0));
        assert_eq!(path.segment(4), (102.0, 103.0));
        assert_eq!(Path::magnified(&bar, &[]), Path::of(&bar));
    }

    /// Checks stop and limit triggers, including gaps through the level.
    #[test]
    fn triggers_fill_at_the_level_or_the_gap() {
        assert_eq!(trigger(Some(95.0), None, true, 100.0, 90.0), Some(95.0));
        assert_eq!(trigger(Some(95.0), None, true, 94.0, 90.0), Some(94.0));
        assert_eq!(trigger(Some(95.0), None, true, 100.0, 96.0), None);
        assert_eq!(trigger(None, Some(105.0), true, 100.0, 110.0), Some(105.0));
        assert_eq!(trigger(None, Some(105.0), true, 106.0, 110.0), Some(106.0));
        assert_eq!(trigger(None, Some(95.0), false, 100.0, 90.0), Some(95.0));
        assert_eq!(trigger(Some(105.0), None, false, 100.0, 110.0), Some(105.0));
        assert_eq!(
            trigger(Some(90.0), Some(105.0), true, 100.0, 110.0),
            Some(105.0)
        );
        assert_eq!(trigger(None, None, true, 100.0, 110.0), Some(100.0));
    }
}
