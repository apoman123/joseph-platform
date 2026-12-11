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

    fn calendar(&self, symbol: &str) -> Option<Arc<dyn SessionCalendar>> {
        self.symbols.get(symbol).and_then(symbols::calendar)
    }

    /// Joseph has no currency-rate source yet: a currency converts only to
    /// itself, so a strategy whose `currency` differs from the symbol's, or
    /// `request.currency_rate` across currencies, gets the engine's clean
    /// "no rate" error or `na`.
    fn currency_rate(&self, from: &str, to: &str, time: i64) -> Option<f64> {
        let _ = time;
        from.eq_ignore_ascii_case(to).then_some(1.0)
    }
}
