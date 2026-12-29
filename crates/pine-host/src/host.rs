// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The engine's [`Host`] over one run bundle: the library sources, the
//! other series and the other symbols' instruments a service fetched before
//! the run. Nothing is fetched while the script runs; a series the bundle
//! lacks reads `na`, and the engine lists it in `Instance::wanted` for the
//! service's second pass.

use crate::symbols;
use joseph_pine::{Bar, Host, LibraryPath, SessionCalendar, SymbolInfo, Timeframe};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

/// `request.financial` points by (symbol, financial id, period):
/// (time each takes effect, value), oldest first.
type FinancialMap = HashMap<(String, String, String), Arc<Vec<(i64, f64)>>>;

/// What a service loaded for one script run.
#[derive(Debug, Default)]
pub struct BundleHost {
    /// Library sources by path.
    libraries: HashMap<LibraryPath, String>,
    /// Bars by the symbol as the script wrote it and the interval.
    feeds: HashMap<(String, Timeframe), Arc<Vec<Bar>>>,
    /// Contract instrument bodies of other symbols, by the symbol as the
    /// script wrote it.
    symbols: HashMap<String, Value>,
    /// Currency rates by `(from, to)`: `(time each takes effect, rate)`
    /// pairs, oldest first.
    rates: HashMap<(String, String), Vec<(i64, f64)>>,
    /// `request.financial` points by (symbol, financial id, period).
    financials: FinancialMap,
}

impl BundleHost {
    /// Returns an empty host.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the library `source` at `path`.
    pub fn add_library(&mut self, path: LibraryPath, source: String) {
        self.libraries.insert(path, source);
    }

    /// Sets the `bars` of `symbol` at `tf`.
    pub fn set_bars(&mut self, symbol: String, tf: Timeframe, bars: Vec<Bar>) {
        self.feeds.insert((symbol, tf), Arc::new(bars));
    }

    /// Sets the contract instrument `body` of another `symbol`.
    pub fn set_symbol(&mut self, symbol: String, body: Value) {
        self.symbols.insert(symbol, body);
    }

    /// Sets the `request.financial` points of `symbol` for
    /// `financial_id` and `period`: `(effective_ms, value)` pairs.
    pub fn set_financial(
        &mut self,
        symbol: String,
        financial_id: String,
        period: String,
        mut points: Vec<(i64, f64)>,
    ) {
        points.sort_by_key(|point| point.0);
        self.financials
            .insert((symbol, financial_id, period), Arc::new(points));
    }

    /// Sets the rates from currency `from` to `to`: `(time, rate)` pairs,
    /// each in effect from its time until the next. The inverse direction
    /// is derived when it has no rates of its own.
    pub fn set_currency_rates(
        &mut self,
        from: impl Into<String>,
        to: impl Into<String>,
        mut rates: Vec<(i64, f64)>,
    ) {
        rates.sort_by_key(|rate| rate.0);
        self.rates.insert(
            (from.into().to_uppercase(), to.into().to_uppercase()),
            rates,
        );
    }
}

impl Host for BundleHost {
    fn library(&self, path: &LibraryPath) -> Option<String> {
        self.libraries.get(path).cloned()
    }

    fn bars(&self, symbol: &str, tf: Timeframe) -> Option<Arc<Vec<Bar>>> {
        self.feeds.get(&(symbol.to_owned(), tf)).cloned()
    }

    fn symbol(&self, symbol: &str) -> Option<SymbolInfo> {
        self.symbols.get(symbol).map(symbols::symbol_info)
    }

    fn financial(
        &self,
        symbol: &str,
        financial_id: &str,
        period: &str,
    ) -> Option<Arc<Vec<(i64, f64)>>> {
        self.financials
            .get(&(
                symbol.to_owned(),
                financial_id.to_owned(),
                period.to_owned(),
            ))
            .cloned()
    }

    fn calendar(&self, symbol: &str) -> Option<Arc<dyn SessionCalendar>> {
        self.symbols.get(symbol).and_then(symbols::calendar)
    }

    /// Returns the rate in effect at `time`: the last `(time, rate)` of
    /// the direct pair whose time is at or before `time`, then the
    /// inverse pair's, as 1/rate; 1 for the same currency; `None` when
    /// the bundle carries no rate for the pair. TradingView takes the
    /// previous daily close of the pair, and the service feeds it here.
    fn currency_rate(&self, from: &str, to: &str, time: i64) -> Option<f64> {
        if from.eq_ignore_ascii_case(to) {
            return Some(1.0);
        }
        let at = |list: &Vec<(i64, f64)>| {
            let k = list.partition_point(|rate| rate.0 <= time);
            k.checked_sub(1).map(|k| list[k].1)
        };
        let direct = self
            .rates
            .get(&(from.to_uppercase(), to.to_uppercase()))
            .and_then(at)
            .filter(|rate| rate.is_finite() && *rate > 0.0);
        direct.or_else(|| {
            self.rates
                .get(&(to.to_uppercase(), from.to_uppercase()))
                .and_then(at)
                .filter(|rate| rate.is_finite() && *rate > 0.0)
                .map(|rate| 1.0 / rate)
        })
    }
}
