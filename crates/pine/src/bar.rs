// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! Bars and timeframes as the engine sees them.
//!
//! Ported from OpenTern `crates/core/src/model.rs` (`Bar`, `Unit`,
//! `Timeframe`) at commit `3b1e4d7c026f587837fbf769f6d52d188d778bd6`.
//! Changes: only the types the engine needs are kept (symbols, asset kinds
//! and the symbol lists stay with the host), they derive serde, and every
//! item is documented. Pine needs arbitrary intervals (`"7"`, `"3D"`,
//! `"15S"`), so the timeframe is `count × unit` rather than Joseph's fixed
//! contract enum; hosts convert at the boundary.

use serde::{Deserialize, Serialize};

/// One OHLCV bar. `time` is the bar's open time in UTC epoch milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bar {
    /// Bar open time in UTC epoch milliseconds.
    pub time: i64,
    /// Opening price.
    pub open: f64,
    /// Highest price.
    pub high: f64,
    /// Lowest price.
    pub low: f64,
    /// Closing or latest price.
    pub close: f64,
    /// Traded volume, `NaN` when the source has none.
    pub volume: f64,
}

impl Bar {
    /// Returns a bar opening at `time` with the given OHLCV values.
    pub const fn new(time: i64, open: f64, high: f64, low: f64, close: f64, volume: f64) -> Self {
        Self {
            time,
            open,
            high,
            low,
            close,
            volume,
        }
    }

    /// Returns a bar with every price missing, stamped 0 (no bar yet).
    pub const fn missing() -> Self {
        Self::new(0, f64::NAN, f64::NAN, f64::NAN, f64::NAN, f64::NAN)
    }
}

/// The unit of a [`Timeframe`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Unit {
    /// Seconds.
    Second,
    /// Minutes.
    Minute,
    /// Hours.
    Hour,
    /// Days.
    Day,
    /// Weeks.
    Week,
    /// Calendar months.
    Month,
}

/// A chart interval: `count × unit`, so custom intervals such as 7m, 3h or
/// 2D work like the standard ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Timeframe {
    /// How many units one bar spans (at least one).
    pub count: u32,
    /// The unit.
    pub unit: Unit,
}

impl Timeframe {
    /// Returns the interval of `count` × `unit`.
    pub const fn new(count: u32, unit: Unit) -> Self {
        Self { count, unit }
    }

    /// Parses interval text in the host's notation: "15", "15m", "4h", "1D",
    /// "D", "W", "3M", "30s". A bare number means minutes; letters are
    /// case-insensitive except `m` (minutes) and `M` (months).
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        let split = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
        let (num, suffix) = s.split_at(split);
        let count = if num.is_empty() { 1 } else { num.parse().ok()? };
        if count == 0 {
            return None;
        }
        let unit = match suffix {
            "" | "m" => Unit::Minute,
            "s" | "S" => Unit::Second,
            "h" | "H" => Unit::Hour,
            "d" | "D" => Unit::Day,
            "w" | "W" => Unit::Week,
            "M" => Unit::Month,
            _ => return None,
        };
        Some(Self { count, unit })
    }

    /// Returns the short label: "15m", "4h", "1D".
    pub fn label(&self) -> String {
        let u = match self.unit {
            Unit::Second => "s",
            Unit::Minute => "m",
            Unit::Hour => "h",
            Unit::Day => "D",
            Unit::Week => "W",
            Unit::Month => "M",
        };
        format!("{}{u}", self.count)
    }

    /// Returns whether the interval is shorter than a day.
    pub fn is_intraday(&self) -> bool {
        matches!(self.unit, Unit::Second | Unit::Minute | Unit::Hour)
    }

    /// Returns the length in milliseconds for fixed-length units, or `None`
    /// for months, whose length depends on the calendar.
    pub fn millis(&self) -> Option<i64> {
        let unit: i64 = match self.unit {
            Unit::Second => 1_000,
            Unit::Minute => 60_000,
            Unit::Hour => 3_600_000,
            Unit::Day => 86_400_000,
            Unit::Week => 7 * 86_400_000,
            Unit::Month => return None,
        };
        Some(unit * i64::from(self.count))
    }
}

/// Tests bars and timeframes.
#[cfg(test)]
mod tests {
    use super::*;

    /// Checks parsing and labelling of the interval notations.
    #[test]
    fn parses_and_labels_intervals() {
        assert_eq!(
            Timeframe::parse("15"),
            Some(Timeframe::new(15, Unit::Minute))
        );
        assert_eq!(Timeframe::parse("D"), Some(Timeframe::new(1, Unit::Day)));
        assert_eq!(Timeframe::parse("3M"), Some(Timeframe::new(3, Unit::Month)));
        assert_eq!(
            Timeframe::parse("30s"),
            Some(Timeframe::new(30, Unit::Second))
        );
        assert_eq!(Timeframe::parse("0"), None);
        assert_eq!(Timeframe::new(4, Unit::Hour).label(), "4h");
        assert_eq!(Timeframe::new(1, Unit::Month).millis(), None);
    }
}
