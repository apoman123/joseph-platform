// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! A native Pine Script® v5/v6 engine with no I/O.
//!
//! Source goes through [`lexer`] (logical lines of tokens with their line and
//! column), [`parser`] (a syntax tree whose nodes keep their source span),
//! then `compile` resolves every name to a slot, folds constants, reads the
//! declarations (`indicator`, `input.*`, `plot`, …) into a study [`Meta`],
//! and gives each `ta.*` call and each user-function call site its own
//! state, as Pine does. `run` executes the result bar by bar; its state is a
//! plain `Clone` value, so the forming bar is computed on a copy and thrown
//! away (Pine's rollback). [`Instance`] drives a script over history, the
//! forming bar and its ticks.
//!
//! The host supplies symbol details, the exchange calendar, libraries,
//! other series for `request.*`, and limits through [`Env`] and [`Host`];
//! see [`host`]. Outputs are Joseph-owned, serde-serializable types: the
//! declaration [`Meta`], per-bar [`Output`] columns, [`Drawings`], alerts
//! and logs, and for strategies the Strategy Report
//! ([`strategy::StrategyReport`]) of `joseph-backtest`'s broker, which the
//! `strategy.*` built-ins drive.
//!
//! Ported from OpenTern `crates/pine/src/lib.rs` at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes: the host interface
//! replaces OpenTern's app coupling; [`Meta`] is owned and shared (no leak per
//! compile); diagnostics carry a column; libraries resolve by
//! `publisher/name/version`; `strategy.*` runs on `joseph-backtest`'s
//! broker. See `crates/pine/README.md` for the full list.
//!
//! Pine Script® and TradingView® are trademarks of TradingView, Inc. This is
//! an independent implementation written from the public reference manual.

#![warn(missing_docs, clippy::missing_docs_in_private_items)]

mod args;
mod ast;
pub mod bar;
pub mod calendar;
mod check;
pub mod color;
mod compile;
pub mod docs;
pub mod drawings;
pub mod financial;
mod heap;
pub mod host;
mod instance;
pub mod lexer;
mod libs;
mod natives;
pub mod parser;
mod run;
mod slice;
pub mod strategy;
pub mod study;
pub mod ta;
mod value;

#[cfg(test)]
mod hunt;
#[cfg(test)]
mod tests;

use std::sync::Arc;

pub use bar::{Bar, Timeframe, Unit};
#[cfg(feature = "market-core")]
pub use calendar::ExchangeCalendarAdapter;
pub use calendar::{ExtendedPhase, SessionCalendar};
pub use compile::Kind;
pub use docs::{Doc, DocKind, Docs, docs};
pub use drawings::{Drawings, Label, Line, Linefill, PineBox, Polyline, Table, TableCell, XLoc};
pub use host::{
    BoxStyle, CalculationMode, ChartBars, ChartInfo, ChartType, Env, Host, LibraryPath, Limits,
    MemoryHost, NoHost, SessionKind, SymbolDetails, SymbolInfo, TickerId,
};
pub use instance::Instance;
pub use joseph_backtest as backtest;
pub use run::{Alert, AlertKind, INVISIBLE, LogEntry, LogLevel, PineStudy};
pub use study::{Inputs, Meta, Output, Value};

/// A completion the editor offers as you type Pine.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Completion {
    /// The name.
    pub name: String,
    /// A function's parameters; `None` for a variable or a constant.
    pub params: Option<&'static [&'static str]>,
}

/// Returns every built-in name for completions: functions with their
/// parameters, the bar's values, built-in variables and the common constants.
pub fn completions() -> Vec<Completion> {
    let mut out: Vec<Completion> = natives::signatures()
        .into_iter()
        .map(|(name, params, var)| Completion {
            name: name.to_string(),
            params: (!var).then_some(params),
        })
        .collect();
    let values = [
        "open",
        "high",
        "low",
        "close",
        "volume",
        "hl2",
        "hlc3",
        "ohlc4",
        "hlcc4",
        "time",
        "time_close",
        "bar_index",
        "last_bar_index",
        "na",
    ];
    out.extend(values.iter().chain(CONSTANTS.iter()).map(|n| Completion {
        name: n.to_string(),
        params: None,
    }));
    out.extend(value::COLORS.iter().map(|(n, _)| Completion {
        name: format!("color.{n}"),
        params: None,
    }));
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out.dedup_by(|a, b| a.name == b.name);
    out
}

/// The common constants offered as completions.
const CONSTANTS: &[&str] = &[
    "math.pi",
    "math.e",
    "math.phi",
    "math.rphi",
    "strategy.long",
    "strategy.short",
    "strategy.fixed",
    "strategy.cash",
    "strategy.percent_of_equity",
    "plot.style_line",
    "plot.style_linebr",
    "plot.style_stepline",
    "plot.style_histogram",
    "plot.style_columns",
    "plot.style_area",
    "plot.style_areabr",
    "plot.style_circles",
    "plot.style_cross",
    "shape.triangleup",
    "shape.triangledown",
    "shape.arrowup",
    "shape.arrowdown",
    "shape.circle",
    "shape.cross",
    "shape.xcross",
    "shape.square",
    "shape.diamond",
    "shape.flag",
    "shape.labelup",
    "shape.labeldown",
    "location.abovebar",
    "location.belowbar",
    "location.top",
    "location.bottom",
    "location.absolute",
    "size.tiny",
    "size.small",
    "size.normal",
    "size.large",
    "size.huge",
    "size.auto",
    "line.style_solid",
    "line.style_dashed",
    "line.style_dotted",
    "line.style_arrow_left",
    "line.style_arrow_right",
    "line.style_arrow_both",
    "hline.style_solid",
    "hline.style_dashed",
    "hline.style_dotted",
    "extend.none",
    "extend.left",
    "extend.right",
    "extend.both",
    "xloc.bar_index",
    "xloc.bar_time",
    "yloc.price",
    "yloc.abovebar",
    "yloc.belowbar",
    "label.style_label_up",
    "label.style_label_down",
    "label.style_label_left",
    "label.style_label_right",
    "label.style_label_center",
    "label.style_none",
    "label.style_circle",
    "label.style_square",
    "label.style_triangleup",
    "label.style_triangledown",
    "label.style_arrowup",
    "label.style_arrowdown",
    "position.top_left",
    "position.top_center",
    "position.top_right",
    "position.middle_left",
    "position.middle_center",
    "position.middle_right",
    "position.bottom_left",
    "position.bottom_center",
    "position.bottom_right",
    "text.align_left",
    "text.align_center",
    "text.align_right",
    "display.all",
    "display.none",
    "display.data_window",
    "display.pane",
    "display.status_line",
    "format.price",
    "format.percent",
    "format.volume",
    "format.inherit",
    "alert.freq_once_per_bar",
    "alert.freq_once_per_bar_close",
    "alert.freq_all",
    "barmerge.gaps_on",
    "barmerge.gaps_off",
    "barmerge.lookahead_on",
    "barmerge.lookahead_off",
    "dayofweek.sunday",
    "dayofweek.monday",
    "dayofweek.tuesday",
    "dayofweek.wednesday",
    "dayofweek.thursday",
    "dayofweek.friday",
    "dayofweek.saturday",
    "order.ascending",
    "order.descending",
    "currency.USD",
    "currency.EUR",
    "currency.INR",
];

/// A compile or runtime error with its 1-based source line and column.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Error {
    /// 1-based line; 0 when the error has no place in the source.
    pub line: usize,
    /// 1-based column in characters; 0 when unknown.
    pub column: usize,
    /// What went wrong, in plain English.
    pub message: String,
}

impl Error {
    /// Returns an error at `line` with no column.
    pub fn at(line: usize, message: impl Into<String>) -> Error {
        Error {
            line,
            column: 0,
            message: message.into(),
        }
    }

    /// Returns an error at `line` and `column`.
    pub fn at_col(line: usize, column: usize, message: impl Into<String>) -> Error {
        Error {
            line,
            column,
            message: message.into(),
        }
    }

    /// Returns an error at the start of `span`.
    pub fn at_span(span: ast::Span, message: impl Into<String>) -> Error {
        Error::at_col(span.line as usize, span.col as usize, message)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (self.line, self.column) {
            (0, _) => f.write_str(&self.message),
            (l, 0) => write!(f, "Line {l}: {}", self.message),
            (l, c) => write!(f, "Line {l}, column {c}: {}", self.message),
        }
    }
}

impl std::error::Error for Error {}

/// Returns the [`Timeframe`] of Pine interval text ("60", "D", "1W", "15S").
pub fn parse_timeframe(s: &str) -> Option<Timeframe> {
    natives::parse_tf(s)
}

/// Returns the Pine string of `tf` in script version `version`.
pub fn timeframe_string(tf: Timeframe, version: u8) -> String {
    natives::tf_string(tf, version)
}

/// Returns a saved `input.time` value in epoch milliseconds, including
/// legacy exchange-local text interpreted in `exchange_zone`.
pub fn parse_input_time(text: &str, exchange_zone: &jiff::tz::TimeZone) -> Option<i64> {
    text.trim()
        .parse::<i64>()
        .ok()
        .or_else(|| natives::parse_date(text, exchange_zone))
}

/// A request a script makes with constant arguments, known after compiling,
/// so the host can load the series before the script runs.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Request {
    /// The symbol as written (the chart's `tickerid` for `syminfo.tickerid`).
    pub symbol: String,
    /// The interval.
    pub timeframe: Timeframe,
}

/// A `request.financial` call a script makes with constant arguments,
/// known after compiling, so the host can prefetch its period history
/// before the script runs.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct FinancialRequest {
    /// The symbol as written (the chart's `tickerid` for `syminfo.tickerid`).
    pub symbol: String,
    /// The financial id, e.g. `TOTAL_REVENUE`.
    pub financial_id: String,
    /// The period: `FY`, `FQ` or `TTM`.
    pub period: String,
}

/// A compiled script, ready to run on any series of its symbol.
#[derive(Clone)]
pub struct Script {
    /// The executable program.
    prog: Arc<compile::Program>,
    /// The declaration.
    meta: Arc<Meta>,
    /// The checker's warnings.
    warnings: Arc<[Diagnostic]>,
}

impl std::fmt::Debug for Script {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Script")
            .field("meta", &self.meta.id)
            .finish_non_exhaustive()
    }
}

impl Script {
    /// Returns the study declaration: inputs, plots, levels and fills.
    pub fn meta(&self) -> &Arc<Meta> {
        &self.meta
    }

    /// Returns whether the script is an indicator, a strategy or a library.
    pub fn kind(&self) -> Kind {
        self.prog.kind
    }

    /// Returns the script's Pine version.
    pub fn version(&self) -> u8 {
        self.prog.version
    }

    /// Returns the compiler's warnings (history-dependent calls in local
    /// scopes, shadowed variables, inline input titles), in source order.
    pub fn warnings(&self) -> &[Diagnostic] {
        &self.warnings
    }

    /// Returns the `strategy(...)` arguments as JSON, for strategies.
    pub fn strategy_props(&self) -> Option<&serde_json::Value> {
        (self.prog.kind == Kind::Strategy).then_some(&self.prog.props)
    }

    /// Returns the same script with some `strategy(...)` properties replaced
    /// by the JSON object `overrides` (the Strategy Tester's Properties).
    pub fn with_props(&self, overrides: &serde_json::Value) -> Script {
        let Some(over) = overrides.as_object().filter(|o| !o.is_empty()) else {
            return self.clone();
        };
        let mut prog = (*self.prog).clone();
        if let serde_json::Value::Object(m) = &mut prog.props {
            for (k, v) in over {
                m.insert(k.clone(), v.clone());
            }
        } else {
            prog.props = overrides.clone();
        }
        Script {
            prog: Arc::new(prog),
            meta: self.meta.clone(),
            warnings: self.warnings.clone(),
        }
    }

    /// Returns a fresh study with `inputs` (missing inputs take defaults).
    pub fn study(&self, inputs: &Inputs) -> PineStudy {
        PineStudy::new(self.prog.clone(), inputs)
    }

    /// Returns a runner for the script with `inputs`, which steps history,
    /// the forming bar and its ticks.
    pub fn instance(&self, inputs: &Inputs) -> Instance {
        Instance::new(self.clone(), inputs)
    }

    /// Returns the `alertcondition` titles, in order.
    pub fn alert_conditions(&self) -> Vec<String> {
        self.prog
            .alertconditions
            .iter()
            .map(|a| a.title.clone())
            .collect()
    }

    /// Returns each `alertcondition`'s title and message template, in
    /// declaration order.
    pub fn alert_condition_messages(&self) -> Vec<(String, String)> {
        self.prog
            .alertconditions
            .iter()
            .map(|a| (a.title.clone(), a.message.clone()))
            .collect()
    }

    /// Returns the value type of each input, in declaration order: `int`,
    /// `float`, `bool`, `string`, `source`, `color`, `time` or `enum`
    /// (`input.int` and `input.float` with `options` give `int` and
    /// `float`). With [`Meta::inputs`]' control kinds this tells every Pine
    /// input function apart.
    pub fn input_value_types(&self) -> Vec<&'static str> {
        self.prog
            .inputs
            .iter()
            .map(|input| match input.conv {
                compile::Conv::Int | compile::Conv::IntChoice => "int",
                compile::Conv::Float | compile::Conv::FloatChoice => "float",
                compile::Conv::Bool => "bool",
                compile::Conv::Str => "string",
                compile::Conv::Source => "source",
                compile::Conv::Color => "color",
                compile::Conv::Time => "time",
                compile::Conv::Enum(_) => "enum",
            })
            .collect()
    }

    /// Returns the most labels, lines, boxes, tables, linefills and
    /// polylines the script keeps, in that order (`max_*_count`).
    pub fn drawing_limits(&self) -> [usize; 6] {
        self.prog.limits
    }

    /// Returns the `request.*` series the script reads with constant symbol
    /// and timeframe arguments, so the host can prefetch them.
    pub fn requests(&self) -> Vec<Request> {
        self.prog.prefetch.clone()
    }

    /// Returns the `request.financial` series the script reads with
    /// constant symbol, id and period arguments, so the host can
    /// prefetch their period history.
    pub fn financial_requests(&self) -> Vec<FinancialRequest> {
        self.prog.financial_prefetch.clone()
    }

    /// Returns the lower-timeframe series of the chart symbol that a
    /// strategy with `use_bar_magnifier` reads on a `chart` timeframe, for
    /// the host to prefetch; `None` when the magnifier is off.
    pub fn magnifier_request(&self, chart: Timeframe) -> Option<Request> {
        let on = self
            .strategy_props()
            .and_then(|p| p.get("use_bar_magnifier"))
            .and_then(serde_json::Value::as_bool)
            == Some(true);
        Some(Request {
            symbol: self.prog.env.tickerid.clone(),
            timeframe: natives::magnifier(chart).filter(|_| on)?,
        })
    }

    /// Returns a strategy's `//@strategy_alert_message` annotation, the
    /// template of its order-fill alerts.
    pub fn strategy_alert_message(&self) -> Option<&str> {
        self.prog.strategy_alert_message.as_deref()
    }
}

/// Compiles Pine source; `file` names the study (`pine:<file>`).
///
/// # Errors
///
/// Returns the first syntax or compile error, with its line and column.
pub fn compile(src: &str, file: &str, env: Env) -> Result<Script, Error> {
    // Deeply nested scripts need more stack than some callers have.
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .name("pine-compile".into())
            .stack_size(32 << 20)
            .spawn_scoped(s, || compile_here(src, file, env))
            .map_err(|e| Error::at(0, format!("Couldn't compile the script: {e}")))?
            .join()
            .unwrap_or_else(|p| std::panic::resume_unwind(p))
    })
}

/// Compiles on the current thread (see [`compile()`]).
fn compile_here(src: &str, file: &str, env: Env) -> Result<Script, Error> {
    let src = src.trim_start_matches('\u{feff}');
    let lines = lexer::lines(src)?;
    let mut ast = parser::Parser::new(lines).program()?;
    let version = version_of(src, &ast);
    let report = check::check(&ast, version);
    compile::desugar(&mut ast);
    let compiled = compile::compile(&ast, version, env, file);
    let mut prog = match (report.errors.first(), compiled) {
        (None, compiled) => compiled?,
        (Some(c), Ok(_)) => return Err(Error::at_span(c.span, c.message.clone())),
        // Both found something: the compiler's name and shape errors win
        // on the same line, otherwise the first in the source. The
        // checker words qualifier errors as TradingView does.
        (Some(c), Err(e)) => {
            let qualifier = e.message.contains("must be a constant")
                || e.message.contains("must be a fixed expression");
            let line = c.span.line as usize;
            return Err(
                if e.line > 0 && (e.line < line || (e.line == line && !qualifier)) {
                    e
                } else {
                    Error::at_span(c.span, c.message.clone())
                },
            );
        }
    };
    if prog.kind == Kind::Strategy {
        prog.strategy_alert_message = strategy_alert_message(src);
    }
    let meta = Arc::new(compile::meta(&prog, file));
    Ok(Script {
        prog: Arc::new(prog),
        meta,
        warnings: report.warnings.into_iter().map(Diagnostic::from).collect(),
    })
}

/// A compile error or warning with its place, for editors.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Diagnostic {
    /// 1-based line; 0 when it has no place in the source.
    pub line: usize,
    /// 1-based column in characters; 0 when unknown.
    pub column: usize,
    /// TradingView's code for it, when it has one (`CE10101`, `CW10003`).
    pub code: Option<String>,
    /// What it says, in plain English.
    pub message: String,
}

impl From<check::Diagnostic> for Diagnostic {
    fn from(d: check::Diagnostic) -> Self {
        Diagnostic {
            line: d.span.line as usize,
            column: d.span.col as usize,
            code: d.code.map(str::to_string),
            message: d.message,
        }
    }
}

impl From<&Error> for Diagnostic {
    fn from(e: &Error) -> Self {
        Diagnostic {
            line: e.line,
            column: e.column,
            code: None,
            message: e.message.clone(),
        }
    }
}

/// Every problem the type checker and the compiler find in a script.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Diagnostics {
    /// Errors, in source order: all the checker's, then the compiler's
    /// first (the compiler stops at its first error).
    pub errors: Vec<Diagnostic>,
    /// Warnings, in source order.
    pub warnings: Vec<Diagnostic>,
}

/// Returns every error and warning in `src`, for an editor: unlike
/// [`compile()`], which stops at the first error, it lists all the type
/// checker's findings.
pub fn diagnose(src: &str, env: Env) -> Diagnostics {
    // The checker recurses as deep as the script nests: give it the
    // compiler's stack.
    let checked = std::thread::scope(|s| {
        std::thread::Builder::new()
            .name("pine-diagnose".into())
            .stack_size(32 << 20)
            .spawn_scoped(s, || diagnose_here(src))
            .ok()?
            .join()
            .ok()
    });
    let mut out = checked.unwrap_or_default();
    if out
        .errors
        .iter()
        .any(|e| e.code.as_deref() == Some("syntax"))
    {
        for e in &mut out.errors {
            e.code = None;
        }
        return out;
    }
    if let Err(e) = compile(src, "diagnose", env)
        && !out
            .errors
            .iter()
            .any(|d| d.line == e.line && d.column == e.column && d.message == e.message)
    {
        out.errors.push(Diagnostic::from(&e));
        out.errors.sort_by_key(|d| (d.line, d.column));
    }
    out
}

/// Parses and checks `src` on the current thread (see [`diagnose()`]); a
/// syntax error is marked with the code `syntax`.
fn diagnose_here(src: &str) -> Diagnostics {
    let src = src.trim_start_matches('\u{feff}');
    let parsed = lexer::lines(src).and_then(|l| parser::Parser::new(l).program());
    let ast = match parsed {
        Ok(ast) => ast,
        Err(e) => {
            let mut d = Diagnostic::from(&e);
            d.code = Some("syntax".into());
            return Diagnostics {
                errors: vec![d],
                warnings: Vec::new(),
            };
        }
    };
    let report = check::check(&ast, version_of(src, &ast));
    Diagnostics {
        errors: report.errors.into_iter().map(Diagnostic::from).collect(),
        warnings: report.warnings.into_iter().map(Diagnostic::from).collect(),
    }
}

/// Returns the title of a library script (`library("Title")`), if it is one.
pub fn library_title(src: &str) -> Option<String> {
    let lines = lexer::lines(src.trim_start_matches('\u{feff}')).ok()?;
    let ast = parser::Parser::new(lines).program().ok()?;
    ast.iter().find_map(|s| match &s.kind {
        ast::StmtKind::Expr(e, _) => match &e.kind {
            ast::ExprKind::Call { callee, args } if callee == "library" => {
                let a = args
                    .iter()
                    .find(|a| a.name.as_deref() == Some("title"))
                    .or(args.first())?;
                match &a.value.kind {
                    ast::ExprKind::Str(s) => Some(s.to_string()),
                    _ => None,
                }
            }
            _ => None,
        },
        _ => None,
    })
}

/// Returns the text of the first `//@strategy_alert_message` annotation.
fn strategy_alert_message(src: &str) -> Option<String> {
    src.lines().find_map(|l| {
        let text = l.trim().strip_prefix("//@strategy_alert_message")?;
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_string())
    })
}

/// Returns `//@version=N`, 5 when missing. TradingView reads the
/// annotation from anywhere in the script, so the scan covers the whole
/// source up to the first declaration statement (`indicator`,
/// `strategy`, `library` or `study`); a long comment header cannot push
/// the annotation out of range. Past the declaration, a line that looks
/// like one is a comment about the syntax, not a declaration.
fn version_of(src: &str, ast: &ast::Block) -> u8 {
    let declared = ast.iter().find_map(|stmt| match &stmt.kind {
        ast::StmtKind::Expr(expr, line)
            if matches!(
                &expr.kind,
                ast::ExprKind::Call { callee, .. }
                    if matches!(
                        callee.as_str(),
                        "indicator" | "strategy" | "library" | "study"
                    )
            ) =>
        {
            Some(*line)
        }
        _ => None,
    });
    let limit = declared.map_or(usize::MAX, |line| line.saturating_sub(1));
    for l in src.lines().take(limit) {
        let t = l.trim().trim_start_matches('/').trim();
        if let Some(v) = t.strip_prefix("@version=") {
            let digits: String = v
                .trim()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            return digits.parse().unwrap_or(5);
        }
    }
    5
}
