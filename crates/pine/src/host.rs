// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The host interface: what a Joseph service supplies to the engine.
//!
//! OpenTern's engine read its symbol, its libraries and its `request.*`
//! feeds from an `Env` the desktop app filled (a list of `(title, source)`
//! libraries found by scanning a folder, and a shared `RwLock<HashMap>` of
//! feeds). Joseph's services are multi-tenant servers, so the engine asks a
//! [`Host`] instead:
//!
//! - the chart symbol's [`SymbolInfo`] (`syminfo.*`) and exchange
//!   [`SessionCalendar`] travel in [`Env`];
//! - libraries resolve by `publisher/name/version` through
//!   [`Host::library`];
//! - `request.security` and `request.security_lower_tf` read other symbols
//!   and timeframes synchronously through [`Host::bars`]. The requests a
//!   script makes with constant arguments are known after compiling
//!   ([`crate::Script::requests`]), so the host prefetches them; requests it
//!   could not serve are listed by [`crate::Instance::wanted`] for a second
//!   pass;
//! - [`Limits`] bound each run.
//!
//! Bars, the forming bar and its ticks are pushed through
//! [`crate::Instance`]. Nothing here performs I/O.

use crate::bar::{Bar, Timeframe};
use crate::calendar::SessionCalendar;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt::Debug;
use std::sync::{Arc, RwLock};
use std::time::Duration;

/// A library path as written after `import`: `publisher/name/version`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LibraryPath {
    /// The publisher (a user name, or `TradingView`).
    pub publisher: String,
    /// The library's name, as in its `library("name")` declaration.
    pub name: String,
    /// The published version.
    pub version: u32,
}

impl LibraryPath {
    /// Parses `publisher/name/version`.
    pub fn parse(path: &str) -> Option<Self> {
        let mut parts = path.split('/');
        let publisher = parts.next()?.trim();
        let name = parts.next()?.trim();
        let version = parts.next()?.trim().parse().ok()?;
        if parts.next().is_some() || publisher.is_empty() || name.is_empty() {
            return None;
        }
        Some(Self {
            publisher: publisher.to_string(),
            name: name.to_string(),
            version,
        })
    }
}

impl std::fmt::Display for LibraryPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}/{}", self.publisher, self.name, self.version)
    }
}

/// What a Joseph service supplies to scripts while they compile and run.
/// Every method has a default, so a host implements only what it serves.
pub trait Host: Send + Sync + Debug + std::panic::RefUnwindSafe {
    /// Returns the source of the library at `path`, or `None` when the host
    /// has no such library (the bundled TradingView libraries are resolved
    /// by the engine itself).
    fn library(&self, path: &LibraryPath) -> Option<String> {
        let _ = path;
        None
    }

    /// Returns the bars of `symbol` (as the script wrote it, or the chart's
    /// `tickerid`) at interval `tf`, oldest first, or `None` when they are
    /// not loaded. The engine calls this while a script runs, so it must not
    /// block on the network: prefetch [`crate::Script::requests`] instead.
    fn bars(&self, symbol: &str, tf: Timeframe) -> Option<Arc<Vec<Bar>>> {
        let _ = (symbol, tf);
        None
    }

    /// Returns what the host knows about another `symbol`, for
    /// `request.security` contexts and `syminfo.*` there.
    fn symbol(&self, symbol: &str) -> Option<SymbolInfo> {
        let _ = symbol;
        None
    }

    /// Returns the exchange calendar of another `symbol`, `None` for a market
    /// that trades around the clock.
    fn calendar(&self, symbol: &str) -> Option<Arc<dyn SessionCalendar>> {
        let _ = symbol;
        None
    }

    /// Returns how many units of currency `to` one unit of currency `from`
    /// buys for the bar that opens at `time` (UTC epoch milliseconds), or
    /// `None` when the host has no rate. Codes are ISO 4217 ("USD", "EUR").
    /// TradingView takes the previous daily close of the currency pair;
    /// a host should do the same. Strategies whose `currency` differs from
    /// the symbol's convert profits through it
    /// (`strategy.convert_to_account`), and `request.currency_rate` reads it.
    fn currency_rate(&self, from: &str, to: &str, time: i64) -> Option<f64> {
        let _ = (from, to, time);
        None
    }
}

/// A host that serves nothing: no libraries and no other series.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoHost;

impl Host for NoHost {}

/// Currency rates by (from, to): (time each takes effect, rate), oldest
/// first.
type RateMap = HashMap<(String, String), Vec<(i64, f64)>>;

/// Bars by symbol and interval.
type FeedMap = HashMap<(String, Timeframe), Arc<Vec<Bar>>>;

/// An in-memory host for tests, tools and single-process use: libraries by
/// path and bars by `(symbol, timeframe)`, which may be filled while scripts
/// run.
#[derive(Debug, Default)]
pub struct MemoryHost {
    /// Library sources by path.
    libraries: RwLock<HashMap<LibraryPath, String>>,
    /// Bars by symbol and interval.
    feeds: RwLock<FeedMap>,
    /// Other symbols' details.
    symbols: RwLock<HashMap<String, SymbolInfo>>,
    /// Currency rates by (from, to): (time each takes effect, rate), oldest
    /// first.
    rates: RwLock<RateMap>,
}

impl MemoryHost {
    /// Returns an empty host.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the library `source` at `path`.
    pub fn add_library(&self, path: LibraryPath, source: impl Into<String>) {
        if let Ok(mut m) = self.libraries.write() {
            m.insert(path, source.into());
        }
    }

    /// Sets the `bars` of `symbol` at `tf`.
    pub fn set_bars(&self, symbol: impl Into<String>, tf: Timeframe, bars: Vec<Bar>) {
        if let Ok(mut m) = self.feeds.write() {
            m.insert((symbol.into(), tf), Arc::new(bars));
        }
    }

    /// Sets the details of another `symbol`.
    pub fn set_symbol(&self, symbol: impl Into<String>, info: SymbolInfo) {
        if let Ok(mut m) = self.symbols.write() {
            m.insert(symbol.into(), info);
        }
    }

    /// Sets the rates from currency `from` to `to`: `(time, rate)` pairs,
    /// each in effect from its time (UTC epoch milliseconds) until the next.
    /// The inverse direction is derived when it has no rates of its own.
    pub fn set_currency_rates(
        &self,
        from: impl Into<String>,
        to: impl Into<String>,
        mut rates: Vec<(i64, f64)>,
    ) {
        rates.sort_by_key(|r| r.0);
        if let Ok(mut m) = self.rates.write() {
            m.insert((from.into(), to.into()), rates);
        }
    }
}

impl Host for MemoryHost {
    fn library(&self, path: &LibraryPath) -> Option<String> {
        self.libraries.read().ok()?.get(path).cloned()
    }

    fn bars(&self, symbol: &str, tf: Timeframe) -> Option<Arc<Vec<Bar>>> {
        self.feeds
            .read()
            .ok()?
            .get(&(symbol.to_string(), tf))
            .cloned()
    }

    fn symbol(&self, symbol: &str) -> Option<SymbolInfo> {
        self.symbols.read().ok()?.get(symbol).cloned()
    }

    fn currency_rate(&self, from: &str, to: &str, time: i64) -> Option<f64> {
        if from == to {
            return Some(1.0);
        }
        let rates = self.rates.read().ok()?;
        let at = |list: &Vec<(i64, f64)>| {
            let k = list.partition_point(|r| r.0 <= time);
            k.checked_sub(1).map(|k| list[k].1)
        };
        if let Some(list) = rates.get(&(from.to_string(), to.to_string())) {
            return at(list);
        }
        let inverse = rates.get(&(to.to_string(), from.to_string()))?;
        at(inverse).filter(|r| *r != 0.0).map(|r| 1.0 / r)
    }
}

/// What a script knows about a symbol (`syminfo.*`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SymbolInfo {
    /// `EXCHANGE:TICKER`.
    pub tickerid: String,
    /// Long name.
    pub description: String,
    /// Price step.
    pub mintick: f64,
    /// Quote currency.
    pub currency: String,
    /// Base currency (crypto and forex pairs); empty when not a pair.
    pub basecurrency: String,
    /// "crypto", "stock", "fund", "index", "forex", "futures", "bond".
    pub kind: String,
    /// The lot step (`syminfo.mincontract`); 0 means by `kind`.
    pub min_qty: f64,
    /// Value of one point move per contract.
    pub pointvalue: f64,
    /// The exchange's IANA time zone.
    pub timezone: String,
    /// The exchange's country code, if known.
    pub country: String,
    /// The sector, if known.
    pub sector: String,
    /// The industry, if known.
    pub industry: String,
}

impl Default for SymbolInfo {
    fn default() -> Self {
        Self {
            tickerid: "DEMO:DEMO".into(),
            description: String::new(),
            mintick: 0.01,
            currency: "USD".into(),
            basecurrency: String::new(),
            kind: "crypto".into(),
            min_qty: 0.0,
            pointvalue: 1.0,
            timezone: "UTC".into(),
            country: String::new(),
            sector: String::new(),
            industry: String::new(),
        }
    }
}

/// Bounds on one run of a script.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Limits {
    /// Most loop iterations, summed over every loop, on one bar.
    pub max_loop_iterations: u64,
    /// Longest one bar may run, as TradingView's per-bar loop timer; `None`
    /// disables the clock (targets without one, such as Wasm).
    pub bar_time_budget: Option<Duration>,
    /// Most `log.*` entries kept (the oldest go first).
    pub max_log_lines: usize,
    /// Most `alert()` events kept (the oldest go first).
    pub max_alerts: usize,
    /// History kept for a series read with a non-constant offset when the
    /// script gives no `max_bars_back`.
    pub max_bars_back: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_loop_iterations: 5_000_000,
            bar_time_budget: Some(Duration::from_millis(500)),
            max_log_lines: 500,
            max_alerts: 5_000,
            max_bars_back: 5_000,
        }
    }
}

/// What a script is compiled against: the chart symbol, its calendar, the
/// host and the limits.
#[derive(Clone, Debug)]
pub struct Env {
    /// `EXCHANGE:TICKER`.
    pub tickerid: String,
    /// Long name.
    pub description: String,
    /// Price step.
    pub mintick: f64,
    /// Quote currency.
    pub currency: String,
    /// Base currency; empty when not a pair.
    pub basecurrency: String,
    /// "crypto", "stock", "fund", "index", "forex", "futures", "bond".
    pub kind: String,
    /// `syminfo.mincontract`; 0 means by `kind`.
    pub min_qty: f64,
    /// Value of one point move per contract.
    pub pointvalue: f64,
    /// The exchange's IANA time zone.
    pub timezone: String,
    /// Country code.
    pub country: String,
    /// Sector.
    pub sector: String,
    /// Industry.
    pub industry: String,
    /// The chart symbol's exchange calendar; `None` trades around the clock.
    pub calendar: Option<Arc<dyn SessionCalendar>>,
    /// The service the script asks for libraries and other series.
    pub host: Arc<dyn Host>,
    /// Bounds on each run.
    pub limits: Limits,
}

impl Default for Env {
    fn default() -> Self {
        Env::new(SymbolInfo::default())
    }
}

impl Env {
    /// Returns an environment for `symbol` with no calendar, no host and the
    /// default limits.
    pub fn new(symbol: SymbolInfo) -> Self {
        Env {
            tickerid: symbol.tickerid,
            description: symbol.description,
            mintick: symbol.mintick,
            currency: symbol.currency,
            basecurrency: symbol.basecurrency,
            kind: symbol.kind,
            min_qty: symbol.min_qty,
            pointvalue: symbol.pointvalue,
            timezone: symbol.timezone,
            country: symbol.country,
            sector: symbol.sector,
            industry: symbol.industry,
            calendar: None,
            host: Arc::new(NoHost),
            limits: Limits::default(),
        }
    }

    /// Returns this environment with `calendar`.
    pub fn with_calendar(mut self, calendar: Arc<dyn SessionCalendar>) -> Self {
        self.calendar = Some(calendar);
        self
    }

    /// Returns this environment with `host`.
    pub fn with_host(mut self, host: Arc<dyn Host>) -> Self {
        self.host = host;
        self
    }

    /// Returns this environment with `limits`.
    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Returns the symbol details as a [`SymbolInfo`].
    pub fn symbol_info(&self) -> SymbolInfo {
        SymbolInfo {
            tickerid: self.tickerid.clone(),
            description: self.description.clone(),
            mintick: self.mintick,
            currency: self.currency.clone(),
            basecurrency: self.basecurrency.clone(),
            kind: self.kind.clone(),
            min_qty: self.min_qty,
            pointvalue: self.pointvalue,
            timezone: self.timezone.clone(),
            country: self.country.clone(),
            sector: self.sector.clone(),
            industry: self.industry.clone(),
        }
    }

    /// Returns this environment for another symbol `info`, keeping the host
    /// and limits.
    pub fn for_symbol(&self, info: SymbolInfo, calendar: Option<Arc<dyn SessionCalendar>>) -> Self {
        Env {
            calendar,
            host: self.host.clone(),
            limits: self.limits,
            ..Env::new(info)
        }
    }

    /// Returns the minimum quantity strategies round to: `min_qty`, or 1 for
    /// markets that trade whole units and 0 for crypto and forex.
    pub fn mincontract(&self) -> f64 {
        if self.min_qty > 0.0 {
            self.min_qty
        } else {
            match self.kind.as_str() {
                "crypto" | "forex" => 0.0,
                _ => 1.0,
            }
        }
    }

    /// Returns the ticker without the exchange prefix.
    pub fn ticker(&self) -> &str {
        self.tickerid.rsplit(':').next().unwrap_or(&self.tickerid)
    }

    /// Returns the exchange prefix of the ticker id.
    pub fn prefix(&self) -> &str {
        self.tickerid.split_once(':').map(|(a, _)| a).unwrap_or("")
    }

    /// Returns the calendar as a trait object reference.
    pub fn calendar(&self) -> Option<&dyn SessionCalendar> {
        self.calendar.as_deref()
    }
}

/// Tests the host interface types.
#[cfg(test)]
mod tests {
    use super::*;

    /// Checks library paths parse and print as `publisher/name/version`.
    #[test]
    fn library_paths_round_trip() {
        let p = LibraryPath::parse("alice/Utils/3").expect("valid path");
        assert_eq!(p.version, 3);
        assert_eq!(p.to_string(), "alice/Utils/3");
        assert!(LibraryPath::parse("alice/Utils").is_none());
        assert!(LibraryPath::parse("alice/Utils/x").is_none());
    }
}
