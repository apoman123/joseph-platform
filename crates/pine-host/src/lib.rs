// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Joseph's host for the `joseph-pine` engine, shared by both Market
//! services so a Pine script gives byte-identical results in either.
//!
//! The Rust Market service calls these functions directly; the Python
//! Market service calls the same code through the `joseph_pine` extension
//! module (`crates/pine-py`). Requests and replies are JSON, so the two
//! services hand the engine the same data and get the same text back. A
//! service does the I/O (reading library versions, fetching bars) and this
//! crate does everything else:
//!
//! - [`compile`] checks source and returns its declaration: the role from
//!   `indicator()`, `strategy()` or `library()`, the inputs as Joseph's
//!   typed `InputSpec`, the `request.*` series it reads with constant
//!   arguments, its imports and `alertcondition()`s, or structured
//!   diagnostics with line and column.
//! - [`run`] compiles against the chart's instrument and calendar, steps the
//!   bars with the engine's limits and a wall-clock timeout, and maps every
//!   output onto the fields of Joseph's `ScriptResult` ([`result`]). Series
//!   the script asked for that the bundle lacked come back in `wanted`, for
//!   one more pass.
//! - [`imports`] and [`libraries::tenant_script_id`] tell a service which
//!   tenant library versions an import graph needs.
//!
//! Pine has no I/O, so it runs in the service process on a blocking thread:
//! the engine bounds loop iterations and time per bar, the heap bounds
//! drawings and collections, and [`run`] stops a run at its timeout.

pub mod host;
pub mod inputs;
pub mod libraries;
pub mod result;
pub mod symbols;

use host::BundleHost;
use joseph_backtest::BenchmarkContext;
use joseph_pine::{Bar, Env, Kind, LibraryPath, Script, SymbolInfo, Timeframe, Unit};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

/// Default wall-clock limit of one run.
pub const DEFAULT_TIMEOUT_MS: u64 = 10_000;
/// Longest wall-clock limit a run may ask for.
pub const MAX_TIMEOUT_MS: u64 = 60_000;
/// Stack of the thread a run steps on: the interpreter recurses through
/// nested expressions, which the parser caps at 512 levels.
const RUN_STACK: usize = 64 << 20;
/// Most diagnostics one report carries (Python `MAX_DIAGNOSTICS`).
const MAX_DIAGNOSTICS: usize = 20;
/// Most lines of a failed run's console.
const CONSOLE_LINES: usize = 200;

/// A series the script reads through `request.*`, and where Joseph finds it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fetch {
    /// The symbol as the script wrote it.
    pub symbol: String,
    /// The Pine interval.
    pub timeframe: Timeframe,
    /// The interval as Pine text (`60`, `1D`).
    pub interval: String,
    /// The Joseph instrument the symbol resolves to, None when it resolves
    /// to none.
    pub instrument_id: Option<String>,
    /// Joseph's timeframe token, None when Joseph has no such resolution.
    pub tf: Option<String>,
}

impl Fetch {
    /// Describes `request` against the chart instrument `chart`.
    fn of(request: &joseph_pine::Request, chart: &str) -> Self {
        Self {
            symbol: request.symbol.clone(),
            timeframe: request.timeframe,
            interval: joseph_pine::timeframe_string(request.timeframe, 6),
            // A modified ticker id (`ticker.modify`, `ticker.new` with a
            // session or adjustment) still reads its plain symbol's bars.
            instrument_id: symbols::resolve_symbol(
                &joseph_pine::TickerId::parse(&request.symbol).symbol,
                chart,
            ),
            tf: symbols::joseph_timeframe(request.timeframe).map(str::to_owned),
        }
    }
}

/// A `request.financial` series a script reads, and where Joseph finds it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FinancialFetch {
    /// The symbol as the script wrote it.
    pub symbol: String,
    /// The financial id, e.g. `TOTAL_REVENUE`.
    pub financial_id: String,
    /// The period: `FY`, `FQ` or `TTM`.
    pub period: String,
    /// The Joseph instrument the symbol resolves to, None when it
    /// resolves to none.
    pub instrument_id: Option<String>,
}

impl FinancialFetch {
    /// Describes `request` against the chart instrument `chart`.
    fn of(request: &joseph_pine::FinancialRequest, chart: &str) -> Self {
        Self {
            symbol: request.symbol.clone(),
            financial_id: request.financial_id.clone(),
            period: request.period.clone(),
            instrument_id: symbols::resolve_symbol(
                &joseph_pine::TickerId::parse(&request.symbol).symbol,
                chart,
            ),
        }
    }
}

/// One `request.financial` series a service loaded for [`run`]: period
/// history as `(effective_ms, value)` points, oldest first.
#[derive(Clone, Debug, Deserialize)]
pub struct FinancialSeries {
    /// The symbol as the script wrote it.
    pub symbol: String,
    /// The financial id.
    pub financial_id: String,
    /// The period.
    pub period: String,
    /// Period history points, oldest first.
    #[serde(default)]
    pub points: Vec<(i64, f64)>,
}

/// What [`compile`] reads.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct CompileRequest {
    /// Pine source.
    pub source: String,
    /// Script id, which names the study.
    #[serde(default)]
    pub script_id: String,
    /// Joseph's role of the version, checked against the declaration when
    /// given.
    #[serde(default)]
    pub kind: Option<String>,
    /// Library sources by `publisher/name/version`.
    #[serde(default)]
    pub libraries: BTreeMap<String, String>,
    /// The contract instrument it is compiled for; DEMO when absent.
    #[serde(default)]
    pub instrument: Option<Value>,
}

/// A series a service loaded for [`run`].
#[derive(Clone, Debug, Deserialize)]
pub struct Series {
    /// The symbol as the script wrote it.
    pub symbol: String,
    /// The Pine interval.
    pub timeframe: Timeframe,
    /// Closed bar records, oldest first.
    #[serde(default)]
    pub bars: Vec<Value>,
}

/// The account currency's rate feed: the previous daily closes of the
/// pair, in units of `to` per unit of `from`, as TradingView takes them.
#[derive(Clone, Debug, Deserialize)]
pub struct CurrencyRates {
    /// The symbol's currency (ISO 4217, e.g. `"USDT"`).
    pub from: String,
    /// The strategy's account currency (ISO 4217, e.g. `"USD"`).
    pub to: String,
    /// `(time each takes effect, rate)` pairs, oldest first; a rate is in
    /// effect from its time until the next one.
    #[serde(default)]
    pub closes: Vec<(i64, f64)>,
}

/// What [`run`] reads: the run bundle.
#[derive(Clone, Debug, Deserialize)]
pub struct RunRequest {
    /// Pine source.
    pub source: String,
    /// Script id.
    #[serde(default)]
    pub script_id: String,
    /// Joseph's role of the version.
    pub kind: String,
    /// Library sources by `publisher/name/version`.
    #[serde(default)]
    pub libraries: BTreeMap<String, String>,
    /// The chart's contract instrument.
    pub instrument: Value,
    /// Joseph's timeframe token of the chart.
    pub timeframe: String,
    /// Chart bar records (`time_ms`, `open`, …, `is_final`), oldest first;
    /// the last is forming when it is not final.
    pub bars: Vec<Value>,
    /// Input values by id.
    #[serde(default)]
    pub inputs: Map<String, Value>,
    /// Other series, as [`Fetch`] described them.
    #[serde(default)]
    pub series: Vec<Series>,
    /// `request.financial` period histories, as [`FinancialSeries`].
    #[serde(default)]
    pub financials: Vec<FinancialSeries>,
    /// Contract instruments of the other symbols, by the symbol as written.
    #[serde(default)]
    pub symbols: BTreeMap<String, Value>,
    /// Wall-clock limit in milliseconds.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// `strategy()` properties replacing the declared ones (the Strategy
    /// Tester's Properties): `initial_capital`, `currency`,
    /// `default_qty_type`, `default_qty_value`, `pyramiding`,
    /// `commission_type`, `commission_value`, `slippage`, `margin_long`,
    /// `margin_short`, `process_orders_on_close`, `close_entries_rule`,
    /// `use_bar_magnifier`, … Ignored for indicators.
    #[serde(default)]
    pub strategy_properties: Option<Map<String, Value>>,
    /// The account currency's rate feed: the strategies whose `currency`
    /// differs from the symbol's convert their profits through it, and
    /// `request.currency_rate` reads it. Absent when the run has no
    /// conversion to make.
    #[serde(default)]
    pub currency_rates: Option<CurrencyRates>,
    /// The benchmark symbol the run compares against: the host fetches
    /// its closes and aligns them with `bars`, so the Strategy Report's
    /// benchmark analytics come from it. Absent when the run names no
    /// benchmark.
    #[serde(default)]
    pub benchmark: Option<BenchmarkContext>,
    /// Live alert jobs: keep alert events of the forming bar (Python
    /// `provisional_alerts`); otherwise only confirmed bars alert.
    #[serde(default)]
    pub provisional_alerts: bool,
    /// Simulation start (epoch ms): order commands placed on bars that
    /// start before this time are dropped, so indicators warm up without
    /// trading, as TradingView's backtest date range does. `None` simulates
    /// from the first bar.
    #[serde(default)]
    pub sim_start_ms: Option<i64>,
}

/// Returns one error diagnostic at `line` and `column` (each at least 1).
fn diagnostic(message: &str, line: usize, column: usize, code: &str) -> Value {
    json!({
        "severity": "error",
        "message": inputs::clip(message, 1000),
        "line": line.max(1),
        "column": column.max(1),
        "end_line": Value::Null,
        "end_column": Value::Null,
        "code": code,
    })
}

/// Returns a type checker or compiler finding as a diagnostic of
/// `severity`, with TradingView's code when it has one.
fn checker_diagnostic(found: &joseph_pine::Diagnostic, severity: &str) -> Value {
    let code = found.code.as_deref().unwrap_or(if severity == "error" {
        "PineCompileError"
    } else {
        "PineWarning"
    });
    let mut out = diagnostic(&found.message, found.line, found.column, code);
    out["severity"] = json!(severity);
    out
}

/// Returns the diagnostic of an engine error.
fn error_diagnostic(error: &joseph_pine::Error, code: &str) -> Value {
    diagnostic(&error.message, error.line, error.column, code)
}

/// Returns the role name of a declaration.
fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Indicator => "indicator",
        Kind::Strategy => "strategy",
        Kind::Library => "library",
    }
}

/// Returns the 1-based line of the declaration statement, or 1.
fn declaration_line(source: &str) -> usize {
    source
        .lines()
        .position(|line| {
            let line = line.trim_start();
            ["indicator(", "strategy(", "library(", "study("]
                .iter()
                .any(|start| line.starts_with(start))
        })
        .map_or(1, |index| index + 1)
}

/// Returns why a script declaring `kind` cannot be saved as Joseph's `role`,
/// or None when it can: `indicator()` serves the indicator, filter and alert
/// roles, `strategy()` the strategy and alert roles, `library()` the library
/// role.
pub fn role_error(kind: Kind, role: &str) -> Option<String> {
    let allowed: &[&str] = match kind {
        Kind::Indicator => &["indicator", "filter", "alert"],
        Kind::Strategy => &["strategy", "alert"],
        Kind::Library => &["library"],
    };
    (!allowed.contains(&role)).then(|| {
        format!(
            "this Pine script declares {}(), which Joseph saves as {}; it cannot be a {role}",
            kind_name(kind),
            allowed.join(", ")
        )
    })
}

/// Returns the environment of a contract `instrument` body with `host`.
fn env_for(instrument: Option<&Value>, host: BundleHost) -> Env {
    let env = match instrument {
        Some(body) => {
            let env = Env::new(symbols::symbol_info(body));
            match symbols::calendar(body) {
                Some(calendar) => env.with_calendar(calendar),
                None => env,
            }
        }
        None => Env::new(SymbolInfo::default()),
    };
    env.with_host(std::sync::Arc::new(host))
}

/// Returns a host holding the library sources of `libraries`.
fn library_host(libraries: &BTreeMap<String, String>) -> BundleHost {
    let mut host = BundleHost::new();
    for (path, source) in libraries {
        if let Some(path) = LibraryPath::parse(path) {
            host.add_library(path, source.clone());
        }
    }
    host
}

/// Returns the declaration of a compiled `script`; `chart` is the
/// instrument it was compiled for, None when it was compiled without one.
fn declaration(script: &Script, source: &str, env_timezone: &str, chart: Option<&str>) -> Value {
    let meta = script.meta();
    let (format, precision) = result::format_parts(meta.format);
    let limits = script.drawing_limits();
    let inputs: Vec<Value> = inputs::specs(script, env_timezone)
        .into_iter()
        .map(|(id, spec)| json!([id, spec]))
        .collect();
    let mut out = json!({
        "kind": kind_name(script.kind()),
        "version": script.version(),
        "title": meta.name,
        "short_title": meta.short,
        "overlay": meta.placement == joseph_pine::study::Placement::Overlay,
        "format": format,
        "inputs": inputs,
        "requests": script
            .requests()
            .iter()
            .map(|r| match chart {
                // Compiled without an instrument: the chart's own symbol is
                // known only when the script runs.
                None => {
                    let mut fetch = Fetch::of(r, "");
                    if r.symbol == SymbolInfo::default().tickerid {
                        fetch.symbol = "syminfo.tickerid".into();
                        fetch.instrument_id = None;
                    }
                    fetch
                }
                Some(chart) => Fetch::of(r, chart),
            })
            .collect::<Vec<_>>(),
        "financial_requests": script
            .financial_requests()
            .iter()
            .map(|r| match chart {
                None => {
                    let mut fetch = FinancialFetch::of(r, "");
                    if r.symbol == SymbolInfo::default().tickerid {
                        fetch.symbol = "syminfo.tickerid".into();
                        fetch.instrument_id = None;
                    }
                    fetch
                }
                Some(chart) => FinancialFetch::of(r, chart),
            })
            .collect::<Vec<_>>(),
        "imports": libraries::imports(source).iter().map(ToString::to_string).collect::<Vec<_>>(),
        "alertconditions": script
            .alert_condition_messages()
            .into_iter()
            .map(|(title, message)| json!({"title": title, "message": message}))
            .collect::<Vec<_>>(),
        "plots": meta.plots.iter().map(|plot| plot.title.clone()).collect::<Vec<_>>(),
        "max_counts": {
            "labels": limits[0], "lines": limits[1], "boxes": limits[2],
            "tables": limits[3], "linefills": limits[4], "polylines": limits[5],
        },
        "strategy": script.strategy_props().cloned().unwrap_or(Value::Null),
    });
    if let Some(precision) = precision {
        out["precision"] = json!(precision);
    }
    out
}

/// Compiles Pine source and returns its report: `{"valid", "message",
/// "diagnostics", "declaration"}`, and for a valid script `series_plots`,
/// the names of its value series ([`result::series_plots`]), and
/// `screener_plots`, those the Pine Screener shows
/// ([`result::screener_plots`]). An invalid script has one error
/// diagnostic with its line and column and no declaration.
pub fn compile(request: &CompileRequest) -> Value {
    let invalid = |message: String, diagnostics: Vec<Value>| {
        json!({"valid": false, "message": message, "diagnostics": diagnostics,
               "declaration": Value::Null})
    };
    let env = env_for(
        request.instrument.as_ref(),
        library_host(&request.libraries),
    );
    let timezone = env.timezone.clone();
    let chart = env.tickerid.clone();
    let name = if request.script_id.is_empty() {
        "script"
    } else {
        &request.script_id
    };
    let script = match joseph_pine::compile(&request.source, name, env.clone()) {
        Ok(script) => script,
        Err(error) => {
            // The type checker lists every error, not only the first; its
            // warnings follow.
            let found = joseph_pine::diagnose(&request.source, env);
            let mut diagnostics: Vec<Value> = found
                .errors
                .iter()
                .map(|d| checker_diagnostic(d, "error"))
                .collect();
            let message = match found.errors.first() {
                Some(first) => {
                    joseph_pine::Error::at_col(first.line, first.column, &first.message).to_string()
                }
                None => {
                    diagnostics.insert(0, error_diagnostic(&error, "PineCompileError"));
                    error.to_string()
                }
            };
            diagnostics.extend(
                found
                    .warnings
                    .iter()
                    .map(|d| checker_diagnostic(d, "warning")),
            );
            diagnostics.truncate(MAX_DIAGNOSTICS);
            return invalid(message, diagnostics);
        }
    };
    if let Some(role) = &request.kind
        && let Some(message) = role_error(script.kind(), role)
    {
        let line = declaration_line(&request.source);
        return invalid(
            message.clone(),
            vec![diagnostic(&message, line, 1, "PineDeclaration")],
        );
    }
    let warnings: Vec<Value> = script
        .warnings()
        .iter()
        .take(MAX_DIAGNOSTICS)
        .map(|d| checker_diagnostic(d, "warning"))
        .collect();
    json!({
        "valid": true,
        "message": Value::Null,
        "diagnostics": warnings,
        "series_plots": result::series_plots(script.meta()),
        "screener_plots": result::screener_plots(script.meta()),
        "declaration": declaration(
            &script,
            &request.source,
            &timezone,
            request.instrument.as_ref().map(|_| chart.as_str()),
        ),
    })
}

/// Reads a bar record.
fn bar_of(record: &Value) -> Bar {
    let field = |name: &str| record[name].as_f64().unwrap_or(f64::NAN);
    Bar::new(
        record["time_ms"].as_i64().unwrap_or_default(),
        field("open"),
        field("high"),
        field("low"),
        field("close"),
        field("volume"),
    )
}

/// Returns a failed run's outcome.
fn failed(message: String, diagnostics: Vec<Value>, console: Value) -> Value {
    json!({"result": Value::Null, "wanted": [], "error": {
        "message": message, "diagnostics": diagnostics, "console": console,
    }})
}

/// Returns the console of a failed run: its log lines, oldest first.
fn console(instance: &joseph_pine::Instance) -> Value {
    let logs = instance.logs();
    let lines: Vec<String> = logs
        .iter()
        .take(CONSOLE_LINES)
        .map(|entry| {
            let level = match entry.level {
                joseph_pine::LogLevel::Info => "info",
                joseph_pine::LogLevel::Warning => "warning",
                joseph_pine::LogLevel::Error => "error",
                joseph_pine::LogLevel::Note => "note",
            };
            inputs::clip(
                &format!(
                    "[{level}] bar {}: {}",
                    entry.bar,
                    entry.message.replace('\n', " ")
                ),
                2000,
            )
        })
        .collect();
    json!({"lines": lines, "truncated": logs.len() > CONSOLE_LINES})
}

/// Runs a script on a bundle and returns `{"result", "wanted", "error"}`:
/// the worker-shaped result fields, the series to load for one more pass,
/// or the compile or runtime error with its diagnostics and the run's log
/// lines as its console.
pub fn run(request: &RunRequest) -> Value {
    let Some(tf) = symbols::pine_timeframe(&request.timeframe) else {
        return failed(
            format!("unsupported timeframe {}", request.timeframe),
            Vec::new(),
            Value::Null,
        );
    };
    let mut host = library_host(&request.libraries);
    for series in &request.series {
        let bars = series.bars.iter().map(bar_of).collect();
        host.set_bars(series.symbol.clone(), series.timeframe, bars);
    }
    for financial in &request.financials {
        host.set_financial(
            financial.symbol.clone(),
            financial.financial_id.clone(),
            financial.period.clone(),
            financial.points.clone(),
        );
    }
    for (symbol, body) in &request.symbols {
        host.set_symbol(symbol.clone(), body.clone());
    }
    if let Some(rates) = &request.currency_rates {
        host.set_currency_rates(rates.from.clone(), rates.to.clone(), rates.closes.clone());
    }
    let mut env = env_for(Some(&request.instrument), host);
    if request.provisional_alerts {
        // A live alert job: `runtime.calculation.mode` reads "alert".
        env = env.with_calculation_mode(joseph_pine::host::CalculationMode::Alert);
    }
    let chart = env.tickerid.clone();
    let name = if request.script_id.is_empty() {
        "script"
    } else {
        &request.script_id
    };
    let script = match joseph_pine::compile(&request.source, name, env) {
        Ok(script) => script,
        Err(error) => {
            return failed(
                error.to_string(),
                vec![error_diagnostic(&error, "PineCompileError")],
                Value::Null,
            );
        }
    };
    if let Some(message) = role_error(script.kind(), &request.kind) {
        return failed(message, Vec::new(), Value::Null);
    }
    let script = match &request.strategy_properties {
        Some(properties) if script.kind() == Kind::Strategy => {
            script.with_props(&Value::Object(properties.clone()))
        }
        _ => script,
    };
    if script.kind() == Kind::Library {
        return failed(
            "libraries export reusable code; run an importing indicator or strategy".into(),
            Vec::new(),
            Value::Null,
        );
    }
    let bars: Vec<Bar> = request.bars.iter().map(bar_of).collect();
    let forming = request
        .bars
        .last()
        .is_some_and(|bar| bar["is_final"] == Value::Bool(false));
    let timeout = Duration::from_millis(
        request
            .timeout_ms
            .unwrap_or(DEFAULT_TIMEOUT_MS)
            .clamp(1, MAX_TIMEOUT_MS),
    );
    let inputs = inputs::values(&script, &request.inputs);
    let stop = &AtomicBool::new(false);
    let (script_ref, inputs_ref, bars_ref) = (&script, &inputs, &bars);
    let sim_start = request.sim_start_ms;
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let outcome = std::thread::scope(|scope| {
        scope.spawn(move || {
            if done_rx.recv_timeout(timeout) == Err(mpsc::RecvTimeoutError::Timeout) {
                stop.store(true, Ordering::Relaxed);
            }
        });
        let stepped = std::thread::Builder::new()
            .name("pine-run".into())
            .stack_size(RUN_STACK)
            .spawn_scoped(scope, move || {
                let mut instance = script_ref.instance(inputs_ref);
                if let Some(ms) = sim_start {
                    instance.set_sim_start(ms);
                }
                let finished = instance.recompute_until(bars_ref, tf, forming, stop);
                (instance, finished)
            });
        let outcome = stepped.map(|handle| handle.join());
        let _ = done_tx.send(());
        outcome
    });
    let (instance, finished) = match outcome {
        Ok(Ok(stepped)) => stepped,
        Ok(Err(_)) => {
            return failed(
                "RuntimeError: the Pine engine stopped unexpectedly".into(),
                Vec::new(),
                Value::Null,
            );
        }
        Err(error) => {
            return failed(
                format!("RuntimeError: couldn't start the Pine run: {error}"),
                Vec::new(),
                Value::Null,
            );
        }
    };
    if !finished {
        return failed(
            format!(
                "TimeoutError: the script ran longer than {} seconds",
                timeout.as_secs_f64()
            ),
            Vec::new(),
            console(&instance),
        );
    }
    if let Some(error) = instance.error() {
        return failed(
            format!("Pine runtime error: {error}"),
            vec![error_diagnostic(error, "PineRuntimeError")],
            console(&instance),
        );
    }
    let bar_ms = tf.millis().unwrap_or(match tf.unit {
        Unit::Month => i64::from(tf.count) * 30 * 86_400_000,
        _ => 60_000,
    });
    let missing = instance.wanted();
    let requested: Vec<Value> = script
        .requests()
        .iter()
        .map(|r| {
            let fetch = Fetch::of(r, &chart);
            let mut described = serde_json::to_value(fetch).unwrap_or(Value::Null);
            described["loaded"] = json!(!missing.contains(r));
            described
        })
        .collect();
    let ctx = result::Context {
        bars: &bars,
        bar_ms,
        role: &request.kind,
        forming,
        provisional_alerts: request.provisional_alerts,
    };
    let report = instance.report_with(&bars, tf, request.benchmark.as_ref());
    let reply = result::reply(
        &script,
        &instance,
        &ctx,
        Value::Array(requested),
        report.as_ref(),
    );
    let wanted: Vec<Fetch> = instance
        .wanted()
        .iter()
        .map(|r| Fetch::of(r, &chart))
        .collect();
    json!({"result": reply, "wanted": wanted, "error": Value::Null})
}

/// Returns the library paths `source` imports, as text.
pub fn imports(source: &str) -> Vec<String> {
    libraries::imports(source)
        .iter()
        .map(ToString::to_string)
        .collect()
}

/// Returns the tenant script id that the library `path` resolves to without
/// a pin, None for a bundled library or an invalid path.
pub fn library_script_id(path: &str) -> Option<String> {
    LibraryPath::parse(path).and_then(|path| libraries::tenant_script_id(&path))
}

/// [`compile`] over JSON text.
pub fn compile_json(request: &str) -> String {
    match serde_json::from_str::<CompileRequest>(request) {
        Ok(request) => compile(&request).to_string(),
        Err(error) => {
            json!({"valid": false, "message": format!("malformed compile request: {error}"),
                             "diagnostics": [], "declaration": Value::Null})
            .to_string()
        }
    }
}

/// [`run`] over JSON text.
pub fn run_json(request: &str) -> String {
    match serde_json::from_str::<RunRequest>(request) {
        Ok(request) => run(&request).to_string(),
        Err(error) => failed(
            format!("malformed run request: {error}"),
            Vec::new(),
            Value::Null,
        )
        .to_string(),
    }
}
