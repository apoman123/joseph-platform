// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Price bars the broker fills against, and what the host knows about each.
//!
//! The broker never fetches data: the host hands it each chart bar, and
//! optionally the bar's lower-timeframe bars (the bar magnifier), whether
//! the bar starts a new trading session, and the rate that converts the
//! symbol's currency into the account's.

use serde::{Deserialize, Serialize};

/// One OHLCV bar in the analysis domain.
///
/// Prices are `f64`: the emulator reproduces TradingView's floating-point
/// arithmetic, and nothing it computes reaches an order path.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bar {
    /// Inclusive bar start in UTC epoch milliseconds.
    pub time_ms: i64,
    /// Opening price.
    pub open: f64,
    /// Highest price.
    pub high: f64,
    /// Lowest price.
    pub low: f64,
    /// Closing price.
    pub close: f64,
    /// Traded volume (unused by the emulator; kept for round trips).
    #[serde(default)]
    pub volume: f64,
}

impl Bar {
    /// Returns a bar starting at `time_ms` with the given OHLCV values.
    pub const fn new(
        time_ms: i64,
        open: f64,
        high: f64,
        low: f64,
        close: f64,
        volume: f64,
    ) -> Self {
        Self {
            time_ms,
            open,
            high,
            low,
            close,
            volume,
        }
    }
}

/// Returns the exchange rate a bar uses when the host gives none.
fn one() -> f64 {
    1.0
}

/// A chart bar with what the host knows about it, for [`crate::run`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BarInput {
    /// The chart bar.
    pub bar: Bar,
    /// The bar's lower-timeframe bars, oldest first, for the bar magnifier
    /// (`use_bar_magnifier`). Empty means the standard four-point path.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub intrabar: Vec<Bar>,
    /// Whether the bar opens a new trading session (a new "day" for the
    /// `strategy.risk.*` intraday rules). On timeframes above one day,
    /// TradingView treats every bar as a session, so set it on every bar.
    #[serde(default)]
    pub new_session: bool,
    /// Units of account currency per unit of the symbol's currency, as
    /// TradingView takes it: the previous daily close of the currency pair.
    /// 1 when the two currencies are the same.
    #[serde(default = "one")]
    pub fx_rate: f64,
}

impl From<Bar> for BarInput {
    /// Returns `bar` with no intrabar data, no session start and a rate of 1.
    fn from(bar: Bar) -> Self {
        Self {
            bar,
            intrabar: Vec::new(),
            new_session: false,
            fx_rate: 1.0,
        }
    }
}
