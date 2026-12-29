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

    /// Returns the host-prefetched `request.financial` series for
    /// `symbol`, `financial_id` and `period`, as `(effective_ms, value)`
    /// points sorted by effective time (publication time, or period end
    /// plus a conservative delay when publication data is unavailable),
    /// or `None` when the host has no such series. The engine steps on
    /// the last point at or before the current bar; `None` and gaps read
    /// `na`. Prefetch [`crate::Script::financial_requests`] instead of
    /// fetching here: this is called while a script runs.
    fn financial(
        &self,
        symbol: &str,
        financial_id: &str,
        period: &str,
    ) -> Option<Arc<Vec<(i64, f64)>>> {
        let _ = (symbol, financial_id, period);
        None
    }

    /// Returns how many units of currency `to` one unit of currency `from`
    /// buys for the bar that opens at `time` (UTC epoch milliseconds), or
    /// `None` when the host has no rate. Codes are ISO 4217 ("USD", "EUR").
    /// TradingView takes the previous daily close of the currency pair;
    /// a host should do the same. Strategies whose `currency` differs from
    /// the symbol's convert profits through it
    /// (`strategy.convert_to_account`), and `request.currency_rate` and the
    /// `currency` argument of `request.security*` read it. The engine asks
    /// for the inverse pair when a pair is missing.
    fn currency_rate(&self, from: &str, to: &str, time: i64) -> Option<f64> {
        let _ = (from, to, time);
        None
    }
}

/// Returns the rate from currency `from` to `to` at `time_ms` that `host`
/// knows, directly or as the inverse of the opposite pair; 1 for the same
/// currency.
pub(crate) fn rate_between(host: &dyn Host, from: &str, to: &str, time_ms: i64) -> Option<f64> {
    if from == to {
        return Some(1.0);
    }
    host.currency_rate(from, to, time_ms)
        .filter(|r| r.is_finite() && *r > 0.0)
        .or_else(|| {
            host.currency_rate(to, from, time_ms)
                .filter(|r| r.is_finite() && *r > 0.0)
                .map(|r| 1.0 / r)
        })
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

/// `request.financial` points by (symbol, financial id, period):
/// (time each takes effect, value), oldest first.
type FinancialMap = HashMap<(String, String, String), Arc<Vec<(i64, f64)>>>;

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
    /// `request.financial` points by (symbol, financial id, period).
    financials: RwLock<FinancialMap>,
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

    /// Sets the `request.financial` points of `symbol` for
    /// `financial_id` and `period`: `(effective_ms, value)` pairs,
    /// sorted by effective time.
    pub fn set_financial(
        &self,
        symbol: impl Into<String>,
        financial_id: impl Into<String>,
        period: impl Into<String>,
        mut points: Vec<(i64, f64)>,
    ) {
        points.sort_by_key(|point| point.0);
        if let Ok(mut m) = self.financials.write() {
            m.insert(
                (symbol.into(), financial_id.into(), period.into()),
                Arc::new(points),
            );
        }
    }

    /// Sets one rate from currency `from` to `to`, in effect at every time.
    pub fn set_currency_rate(&self, from: impl Into<String>, to: impl Into<String>, rate: f64) {
        self.set_currency_rates(from, to, vec![(i64::MIN, rate)]);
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

    fn financial(
        &self,
        symbol: &str,
        financial_id: &str,
        period: &str,
    ) -> Option<Arc<Vec<(i64, f64)>>> {
        self.financials
            .read()
            .ok()?
            .get(&(
                symbol.to_owned(),
                financial_id.to_owned(),
                period.to_owned(),
            ))
            .cloned()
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

/// What a script knows about a symbol (`syminfo.*`). Every field has a
/// default, so a host's JSON may leave any of them out.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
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
    /// Further details (`syminfo.session`, `syminfo.root`, fundamentals and
    /// analyst figures), written flat next to the fields above.
    #[serde(flatten)]
    pub details: SymbolDetails,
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
            details: SymbolDetails::default(),
        }
    }
}

/// The trading session a series covers (`syminfo.session`, `session.*`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    /// Regular trading hours only.
    #[default]
    Regular,
    /// Pre- and post-market hours too.
    Extended,
}

impl SessionKind {
    /// Returns the Pine value: `"regular"` or `"extended"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Regular => "regular",
            Self::Extended => "extended",
        }
    }

    /// Parses `"regular"`, `"extended"` or their `session.*` constant names.
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().trim_start_matches("session.") {
            "regular" => Some(Self::Regular),
            "extended" => Some(Self::Extended),
            _ => None,
        }
    }
}

/// The `syminfo.*` details beyond a symbol's identity, filled by the host
/// where it knows them. Missing numbers read as `na`, missing text as an
/// empty string (`na` for `syminfo.current_contract`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SymbolDetails {
    /// The session the chart's bars cover (`syminfo.session`).
    pub session: SessionKind,
    /// `syminfo.volumetype`: "base", "quote", "tick" or "n/a". Empty reads
    /// as "base" for crypto and forex pairs and "n/a" otherwise.
    pub volumetype: String,
    /// `syminfo.root`, a derivative's root (`ES` for `ES1!`); empty derives
    /// it from the ticker.
    pub root: String,
    /// `syminfo.isin`.
    pub isin: String,
    /// `syminfo.current_contract`: the contract a continuous future follows
    /// now.
    pub current_contract: String,
    /// `syminfo.expiration_date`: the start of a future's last day, UTC ms.
    pub expiration_date: Option<i64>,
    /// `syminfo.employees`.
    pub employees: Option<i64>,
    /// `syminfo.shareholders`.
    pub shareholders: Option<i64>,
    /// `syminfo.shares_outstanding_float`.
    pub shares_outstanding_float: Option<f64>,
    /// `syminfo.shares_outstanding_total`.
    pub shares_outstanding_total: Option<i64>,
    /// `syminfo.recommendations_buy`.
    pub recommendations_buy: Option<i64>,
    /// `syminfo.recommendations_buy_strong`.
    pub recommendations_buy_strong: Option<i64>,
    /// `syminfo.recommendations_hold`.
    pub recommendations_hold: Option<i64>,
    /// `syminfo.recommendations_sell`.
    pub recommendations_sell: Option<i64>,
    /// `syminfo.recommendations_sell_strong`.
    pub recommendations_sell_strong: Option<i64>,
    /// `syminfo.recommendations_total`.
    pub recommendations_total: Option<i64>,
    /// `syminfo.recommendations_date`, UTC ms.
    pub recommendations_date: Option<i64>,
    /// `syminfo.target_price_average`.
    pub target_price_average: Option<f64>,
    /// `syminfo.target_price_high`.
    pub target_price_high: Option<f64>,
    /// `syminfo.target_price_low`.
    pub target_price_low: Option<f64>,
    /// `syminfo.target_price_median`.
    pub target_price_median: Option<f64>,
    /// `syminfo.target_price_estimates`.
    pub target_price_estimates: Option<f64>,
    /// `syminfo.target_price_date`, UTC ms.
    pub target_price_date: Option<i64>,
}

/// The chart's type (`chart.is_*`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChartType {
    /// Bars, candles, lines and the other time-based types.
    #[default]
    Standard,
    /// Heikin Ashi.
    Heikinashi,
    /// Renko.
    Renko,
    /// Kagi.
    Kagi,
    /// Line Break.
    Linebreak,
    /// Point & Figure.
    Pnf,
    /// Range.
    Range,
}

/// What a script knows about the chart it runs on (`chart.*`). The defaults
/// are a standard dark chart whose visible range is every bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChartInfo {
    /// `chart.bg_color`, 0xRRGGBBAA.
    pub bg_color: u32,
    /// `chart.fg_color`, 0xRRGGBBAA.
    pub fg_color: u32,
    /// The chart's type.
    pub chart_type: ChartType,
    /// `chart.left_visible_bar_time`: the open time of the leftmost bar in
    /// view; `None` means the first bar.
    pub left_visible_bar_time: Option<i64>,
    /// `chart.right_visible_bar_time`: the open time of the rightmost bar
    /// in view; `None` means the last bar.
    pub right_visible_bar_time: Option<i64>,
}

impl Default for ChartInfo {
    fn default() -> Self {
        Self {
            bg_color: 0x1317_22FF,
            fg_color: 0xFFFF_FFFF,
            chart_type: ChartType::Standard,
            left_visible_bar_time: None,
            right_visible_bar_time: None,
        }
    }
}

/// Where a script runs (`runtime.calculation.mode`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalculationMode {
    /// On a chart.
    #[default]
    Chart,
    /// As part of an alert.
    Alert,
}

impl CalculationMode {
    /// Returns the value of the matching `runtime.calculation.mode.*`
    /// constant.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chart => "chart",
            Self::Alert => "alert",
        }
    }
}

/// How the box (or reversal) size of a non-standard chart is chosen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BoxStyle {
    /// A fixed price size: the `param` argument.
    #[default]
    Traditional,
    /// The Average True Range over `param` bars.
    #[serde(rename = "ATR")]
    Atr,
    /// `param` percent of the last trading price.
    #[serde(rename = "PercentageLTP")]
    PercentageLtp,
}

impl BoxStyle {
    /// Parses a `style` argument (`"Traditional"`, `"ATR"`,
    /// `"PercentageLTP"`, any case); anything else is `None`.
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "traditional" => Some(Self::Traditional),
            "atr" => Some(Self::Atr),
            "percentageltp" => Some(Self::PercentageLtp),
            _ => None,
        }
    }
}

/// The bars of a non-standard chart type that a ticker id asks for, which
/// the engine builds from the symbol's standard bars.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChartBars {
    /// `ticker.heikinashi`.
    Heikinashi,
    /// `ticker.renko(symbol, style, param, request_wicks, source)`.
    Renko {
        /// How the box size is chosen.
        style: BoxStyle,
        /// The box size, ATR length or percentage, by `style`.
        param: f64,
        /// Whether bricks keep the wicks price made while they formed.
        #[serde(default)]
        wicks: bool,
        /// `"Close"` or `"OHLC"`: which prices form bricks.
        #[serde(default = "close_source")]
        source: String,
    },
    /// `ticker.linebreak(symbol, number_of_lines)`.
    Linebreak {
        /// How many lines a reversal must break.
        lines: u32,
    },
    /// `ticker.kagi(symbol, reversal)` or `ticker.kagi(symbol, param, style)`.
    Kagi {
        /// How the reversal amount is chosen.
        style: BoxStyle,
        /// The reversal amount, ATR length or percentage, by `style`.
        param: f64,
    },
    /// `ticker.pointfigure(symbol, source, style, param, reversal)`.
    Pointfigure {
        /// `"hl"` or `"close"`: which prices fill the boxes.
        source: String,
        /// How the box size is chosen.
        style: BoxStyle,
        /// The box size, ATR length or percentage, by `style`.
        param: f64,
        /// How many boxes a reversal takes.
        reversal: u32,
    },
}

/// The default Renko source.
fn close_source() -> String {
    "Close".into()
}

/// A ticker id with modifiers, as `ticker.new`, `ticker.modify`,
/// `ticker.inherit` and the chart-type functions build it.
///
/// A plain symbol (`NASDAQ:AAPL`) has no modifiers. A modified one is
/// written as `=` followed by this struct as compact JSON, fields left out
/// when not set, for example
/// `={"symbol":"NASDAQ:AAPL","session":"extended","adjustment":"dividends"}`
/// or `={"symbol":"BINANCE:BTCUSDT","chart":{"renko":{"style":"ATR","param":14.0,"wicks":false,"source":"Close"}}}`.
/// TradingView also writes modified tickers as `=` and JSON, with its own
/// keys; scripts treat the text as opaque. The engine passes
/// [`Host::bars`] the plain symbol when only `chart` and `currency` are set
/// (it builds those itself) and otherwise [`TickerId::data_symbol`], which
/// a host reads back with [`TickerId::parse`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TickerId {
    /// `EXCHANGE:TICKER`.
    pub symbol: String,
    /// Regular or extended hours; `None` inherits the chart's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionKind>,
    /// `"none"`, `"splits"` or `"dividends"`; `None` is the symbol's default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adjustment: Option<String>,
    /// Whether a continuous future's past contracts are back-adjusted;
    /// `None` inherits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backadjustment: Option<bool>,
    /// Whether a future's daily close is its settlement price; `None`
    /// inherits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settlement_as_close: Option<bool>,
    /// The currency prices are converted into.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    /// A non-standard chart type.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chart: Option<ChartBars>,
}

impl TickerId {
    /// Parses a ticker id: a plain symbol, `=` and JSON as written by
    /// [`TickerId`]'s `Display`, or the older `=HA:SYMBOL` Heikin Ashi form.
    /// Text that is neither is taken as a plain symbol.
    pub fn parse(s: &str) -> TickerId {
        let s = s.trim();
        if let Some(rest) = s.strip_prefix("=HA:") {
            return TickerId {
                chart: Some(ChartBars::Heikinashi),
                ..TickerId::parse(rest)
            };
        }
        if let Some(json) = s.strip_prefix('=').filter(|j| j.starts_with('{'))
            && let Ok(t) = serde_json::from_str::<TickerId>(json)
        {
            return t;
        }
        TickerId {
            symbol: s.to_string(),
            ..TickerId::default()
        }
    }

    /// Returns whether any modifier is set.
    pub fn is_modified(&self) -> bool {
        *self != TickerId::plain(&self.symbol)
    }

    /// Returns the plain id of `symbol`, without modifiers.
    pub fn plain(symbol: &str) -> TickerId {
        TickerId {
            symbol: symbol.to_string(),
            ..TickerId::default()
        }
    }

    /// Returns the id of the data a host serves for this ticker: the symbol
    /// with its session, adjustment, back-adjustment and settlement
    /// modifiers, without the chart type and currency the engine applies.
    pub fn data_symbol(&self) -> String {
        TickerId {
            chart: None,
            currency: None,
            ..self.clone()
        }
        .to_string()
    }

    /// Returns this id with the modifiers of `from` that it doesn't set.
    pub fn inherit(mut self, from: &TickerId) -> TickerId {
        self.session = self.session.or(from.session);
        self.adjustment = self.adjustment.or_else(|| from.adjustment.clone());
        self.backadjustment = self.backadjustment.or(from.backadjustment);
        self.settlement_as_close = self.settlement_as_close.or(from.settlement_as_close);
        self.currency = self.currency.or_else(|| from.currency.clone());
        self.chart = self.chart.or_else(|| from.chart.clone());
        self
    }
}

impl std::fmt::Display for TickerId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !self.is_modified() {
            return f.write_str(&self.symbol);
        }
        match serde_json::to_string(self) {
            Ok(json) => write!(f, "={json}"),
            Err(_) => f.write_str(&self.symbol),
        }
    }
}

/// Bounds on one run of a script.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Limits {
    /// Most loop iterations, summed over every loop, on one bar. A
    /// request's history catch-up counts each bar it computes on its own
    /// (see [`Limits::bar_time_budget`]).
    pub max_loop_iterations: u64,
    /// Longest one bar may run, as TradingView's per-bar loop timer; `None`
    /// disables the clock (targets without one, such as Wasm).
    ///
    /// A chart bar's clock covers the bar's own work. A `request.*` context
    /// that catches up on bars which ended before the chart bar being run
    /// computes each of them under its own clock and iteration count, so a
    /// deep feed does not fail the bar that first sees it
    /// (`joseph_pine`'s `natives::security`).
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
    /// The other `syminfo.*` details.
    pub details: SymbolDetails,
    /// The chart's colours, type and visible range (`chart.*`).
    pub chart: ChartInfo,
    /// Where the script runs (`runtime.calculation.mode`).
    pub calculation_mode: CalculationMode,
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
            details: symbol.details,
            chart: ChartInfo::default(),
            calculation_mode: CalculationMode::Chart,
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

    /// Returns this environment with the chart's details `chart`.
    pub fn with_chart(mut self, chart: ChartInfo) -> Self {
        self.chart = chart;
        self
    }

    /// Returns this environment running as `mode` (on a chart, or for an
    /// alert).
    pub fn with_calculation_mode(mut self, mode: CalculationMode) -> Self {
        self.calculation_mode = mode;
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
            details: self.details.clone(),
        }
    }

    /// Returns this environment for another symbol `info`, keeping the host,
    /// the limits, the chart and the calculation mode.
    pub fn for_symbol(&self, info: SymbolInfo, calendar: Option<Arc<dyn SessionCalendar>>) -> Self {
        Env {
            calendar,
            host: self.host.clone(),
            limits: self.limits,
            chart: self.chart,
            calculation_mode: self.calculation_mode,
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

    /// Checks that ticker ids with modifiers print as `=` and JSON and parse
    /// back, and that plain symbols stay plain.
    #[test]
    fn ticker_ids_round_trip() {
        let plain = TickerId::parse("NASDAQ:AAPL");
        assert!(!plain.is_modified());
        assert_eq!(plain.to_string(), "NASDAQ:AAPL");
        let t = TickerId {
            session: Some(SessionKind::Extended),
            adjustment: Some("dividends".into()),
            chart: Some(ChartBars::Linebreak { lines: 3 }),
            ..TickerId::plain("NASDAQ:AAPL")
        };
        let text = t.to_string();
        assert!(text.starts_with("={\"symbol\":\"NASDAQ:AAPL\""), "{text}");
        assert_eq!(TickerId::parse(&text), t);
        assert_eq!(
            TickerId::parse(&t.data_symbol()).chart,
            None,
            "the host never sees the chart type"
        );
        assert_eq!(
            TickerId::parse("=HA:X:Y").chart,
            Some(ChartBars::Heikinashi)
        );
        // Float fields survive the trip (an internally tagged enum lost them).
        let renko = TickerId {
            chart: Some(ChartBars::Renko {
                style: BoxStyle::Atr,
                param: 14.0,
                wicks: true,
                source: "OHLC".into(),
            }),
            ..TickerId::plain("X:Y")
        };
        assert_eq!(TickerId::parse(&renko.to_string()), renko);
        let heikin = TickerId {
            chart: Some(ChartBars::Heikinashi),
            ..TickerId::plain("X:Y")
        };
        assert_eq!(TickerId::parse(&heikin.to_string()), heikin);
    }

    /// Checks that symbol details read from JSON that leaves fields out, and
    /// that the in-memory host serves rates by time.
    #[test]
    fn symbol_info_defaults_and_rates() {
        let info: SymbolInfo =
            serde_json::from_str(r#"{"tickerid":"X:Y","isin":"US0000000001"}"#).expect("json");
        assert_eq!(info.mintick, 0.01);
        assert_eq!(info.details.isin, "US0000000001");
        assert_eq!(info.details.session, SessionKind::Regular);
        let host = MemoryHost::new();
        host.set_currency_rates("EUR", "USD", vec![(100, 1.1), (200, 1.2)]);
        assert_eq!(host.currency_rate("EUR", "USD", 50), None);
        assert_eq!(host.currency_rate("EUR", "USD", 150), Some(1.1));
        assert_eq!(rate_between(&host, "USD", "EUR", 250), Some(1.0 / 1.2));
        assert_eq!(rate_between(&host, "JPY", "JPY", 0), Some(1.0));
    }
}
