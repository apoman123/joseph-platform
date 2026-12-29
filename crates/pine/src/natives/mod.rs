// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! Built-in functions and variables. Each is a plain Rust function over
//! evaluated arguments (in parameter order; missing ones are `na`) with an
//! optional state slot, which the compiler gives to every call site of a
//! stateful built-in (`ta.*`, `math.sum`, …), as Pine does.
//!
//! Ported from OpenTern `crates/pine/src/natives/mod.rs` at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes: `strategy.*` drives
//! `joseph-backtest`'s broker (`natives/strategy.rs`); calendars and
//! currency rates come from the host;
//! `barstate.isnew` is false after a bar's first tick; logs are structured.

mod chart;
mod chart_bars;
mod collections;
mod core;
mod draw;
mod financial;
mod log_alert;
mod security;
mod strategy;
mod syminfo;
mod ta;
mod text;
mod time;

use core::core_defs;

pub(crate) use chart::{box_style, chart_is, positive};
pub(crate) use draw::{OMITTED_MASK, POINTS_LAID_OUT, point_names};
pub(crate) use financial::financial;
pub(crate) use log_alert::{alert_fires, alert_placeholders, log};
pub(crate) use security::{Contexts, approx_ms, security};
pub(crate) use strategy::{Strategy, bt, fill_alerts, intrabars, magnifier, set_rate};
pub(crate) use syminfo::{
    CURRENCIES, UNKNOWN, chart_ticker, currency_code, futures_root, modify, price_steps,
};
pub(crate) use ta::{Ta, replay};
pub(crate) use text::{
    chan, decimals_of, first_match, fold, format_msg, opt_float, opt_int, round_half_up, text_of,
    to_int, tostring,
};
pub(crate) use time::{
    bar_time, date_of_input, extended, first_regular, format_time, input_date, last_of_session,
    last_regular, parse_date, parse_tf, realtime, tf_seconds, tf_string, time_part, timestamp,
    tz_arg,
};

use crate::bar::{Timeframe, Unit};
use crate::host::{BoxStyle, ChartBars, ChartType, TickerId};
use crate::run::G;
use crate::value::{self, V};
use jiff::Timestamp;
use std::collections::HashMap;
use std::sync::OnceLock;

/// A built-in's implementation: takes the run state, the arguments in parameter order and the call
/// site's state slot.
pub(crate) type NatFn = fn(&mut G, &[V], &mut Option<Ta>) -> Result<V, String>;

/// A built-in function or variable: its name, parameters, implementation and how the compiler may
/// treat its calls.
pub(crate) struct NatDef {
    /// The Pine name (`ta.sma`).
    pub name: &'static str,
    /// Parameter names in order; `["*"]` takes any number of arguments.
    pub params: &'static [&'static str],
    /// The implementation.
    pub f: NatFn,
    /// Needs a state slot per call site.
    pub state: bool,
    /// Same arguments, same result, no side effects: folded when constant.
    pub pure: bool,
    /// Also usable without brackets (`ta.tr`, `barstate.islast`).
    pub var: bool,
    /// A finite window of its source, whose length may be a series.
    pub window: bool,
    /// Does something besides giving a value (draws, orders, logs).
    pub effect: bool,
    /// Adds to an array or takes from it.
    pub resizes: bool,
}

impl std::fmt::Debug for NatDef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.name)
    }
}

/// Returns a plain definition of the built-in `name` with `params` and implementation `f`, marking
/// effects and array resizers by `name`.
pub(crate) fn d(name: &'static str, params: &'static [&'static str], f: NatFn) -> NatDef {
    NatDef {
        name,
        params,
        f,
        state: false,
        pure: false,
        var: false,
        window: false,
        effect: is_effect(name),
        resizes: matches!(
            name,
            "array.push"
                | "array.unshift"
                | "array.pop"
                | "array.shift"
                | "array.insert"
                | "array.remove"
                | "array.clear"
                | "array.concat"
        ),
    }
}

/// Calls a built-in. One that resizes a slice resizes its array there.
pub(crate) fn call(def: &NatDef, g: &mut G, a: &[V], st: &mut Option<Ta>) -> R {
    if !def.resizes {
        return (def.f)(g, a, st);
    }
    let slice = match arg(a, 0) {
        V::Ref(r) => match g.heap.get(*r) {
            Some(crate::heap::Obj::Slice { of, from, to }) => Some((*r, *of, *from, *to)),
            _ => None,
        },
        _ => None,
    };
    let Some((id, of, from, to)) = slice else {
        return (def.f)(g, a, st);
    };
    use crate::heap::Obj;
    let items = g.heap.items(id).unwrap_or_default().to_vec();
    let tmp = g.heap.alloc(Obj::Array(items));
    let mut args = a.to_vec();
    args[0] = V::Ref(tmp);
    let v = (def.f)(g, &args, st)?;
    let items = g.heap.items(tmp).unwrap_or_default().to_vec();
    let end = from + items.len();
    if let Some(Obj::Array(all)) = g.heap.get_mut(of) {
        let to = to.min(all.len());
        all.splice(from.min(to)..to, items);
    }
    if let Some(Obj::Slice { to, .. }) = g.heap.get_mut(id) {
        *to = end;
    }
    Ok(match v {
        V::Ref(x) if x == tmp => V::Ref(id),
        v => v,
    })
}

/// What a script does to the chart or its account: not done for the bars
/// of a request.
fn is_effect(name: &str) -> bool {
    match name.split_once('.') {
        Some(("label" | "line" | "box" | "table" | "linefill" | "polyline", f)) => {
            f == "new" || f == "copy"
        }
        Some(("strategy", f)) => {
            matches!(
                f,
                "entry" | "exit" | "order" | "close" | "close_all" | "cancel" | "cancel_all"
            ) || f.starts_with("risk.")
        }
        Some(("log", _)) => true,
        _ => name == "alert",
    }
}

/// The parameters that say how long a window is.
pub(crate) const LENGTHS: &[&str] = &["length", "leftbars", "rightbars"];

/// The first argument a `ta.*` call can't do without and doesn't have.
pub(crate) fn missing(d: &NatDef, given: &[bool]) -> Option<usize> {
    if !d.name.starts_with("ta.") || d.params.is_empty() {
        return None;
    }
    let optional: &[&str] = match d.name {
        "ta.change" => &["length"],
        // Short forms, and ones with defaults.
        "ta.highest" | "ta.lowest" | "ta.highestbars" | "ta.lowestbars" => &["length"],
        "ta.pivothigh" | "ta.pivotlow" => &["rightbars"],
        "ta.vwap" => &["anchor", "stdev_mult", "source"],
        "ta.tr" => &["handle_na"],
        "ta.pivot_point_levels" => &["developing"],
        _ => &["biased", "useTrueRange", "floor"],
    };
    given
        .iter()
        .enumerate()
        .position(|(k, g)| !g && !optional.contains(&d.params[k]))
}

impl NatDef {
    /// Returns this definition marked pure, so calls with constant arguments are folded.
    pub fn pure(mut self) -> NatDef {
        self.pure = true;
        self
    }

    /// Returns this definition with a state slot per call site.
    pub fn state(mut self) -> NatDef {
        self.state = true;
        self
    }

    /// Returns this definition marked as also usable without brackets.
    pub fn var(mut self) -> NatDef {
        self.var = true;
        self
    }

    /// Returns this definition marked as a window over its source, with a state slot per call site.
    pub fn window(mut self) -> NatDef {
        self.state = true;
        self.window = true;
        self
    }
}

/// Returns the built-in called `name`, building the table of every built-in on first use.
pub(crate) fn lookup(name: &str) -> Option<&'static NatDef> {
    /// Holds every built-in by name, built on the first lookup.
    static TABLE: OnceLock<HashMap<&'static str, NatDef>> = OnceLock::new();
    TABLE
        .get_or_init(|| {
            let mut m = HashMap::new();
            for d in core_defs()
                .into_iter()
                .chain(ta::defs())
                .chain(strategy::defs())
                .chain(collections::defs())
                .chain(draw::defs())
            {
                m.insert(d.name, d);
            }
            m
        })
        .get(name)
}

/// Built-in candidates for one method name. The receiver still determines
/// which family is used, after user-method overload resolution.
#[derive(Clone, Debug)]
pub(crate) struct NativeMethods {
    /// Each family that has the method, with its definition.
    defs: Box<[(&'static str, &'static NatDef)]>,
    /// Whether a drawing family has the method, so an `na` receiver is allowed.
    pub accepts_na: bool,
}

impl NativeMethods {
    /// Returns the built-in candidates for the method `name` in the collection, string, colour,
    /// math and drawing families.
    pub fn new(name: &str) -> Self {
        /// The drawing namespaces whose functions can be called as methods.
        const DRAWINGS: [&str; 6] = ["label", "line", "box", "table", "linefill", "polyline"];
        let mut defs = Vec::new();
        for family in ["array", "map", "matrix", "str", "color", "math"]
            .into_iter()
            .chain(DRAWINGS)
        {
            if let Some(def) = lookup(&format!("{family}.{name}")) {
                defs.push((family, def));
            }
        }
        let accepts_na = defs.iter().any(|(family, _)| DRAWINGS.contains(family));
        Self {
            defs: defs.into_boxed_slice(),
            accepts_na,
        }
    }

    /// No built-in family has a method by this name.
    pub fn is_empty(&self) -> bool {
        self.defs.is_empty()
    }

    /// Returns the candidate of `family` (`array`, `label`, …), if it has one.
    pub fn for_family(&self, family: &str) -> Option<&'static NatDef> {
        self.defs
            .iter()
            .find(|(key, _)| *key == family)
            .map(|(_, def)| *def)
    }
}

/// Every built-in function and variable, for the editor's completions:
/// its name, its parameters, and whether it reads without brackets
/// (`barstate.islast`, `ta.tr`).
pub fn signatures() -> Vec<(&'static str, &'static [&'static str], bool)> {
    let mut v: Vec<_> = core_defs()
        .into_iter()
        .chain(ta::defs())
        .chain(strategy::defs())
        .chain(collections::defs())
        .chain(draw::defs())
        .map(|d| (d.name, d.params, d.var))
        .collect();
    v.sort_unstable_by_key(|d| d.0);
    v.dedup_by_key(|d| d.0);
    v
}

/// The result of a built-in: its value, or a runtime error message.
type R = Result<V, String>;

/// Returns argument `k` of `a`, `na` when it is missing.
pub(crate) fn arg(a: &[V], k: usize) -> &V {
    a.get(k).unwrap_or(&V::Na)
}

/// Returns argument `k` of `a` as a float (NaN for `na`).
pub(crate) fn num(a: &[V], k: usize) -> f64 {
    arg(a, k).f()
}

/// Returns argument `k` of `a` as an int, or `d` when it isn't one.
pub(crate) fn int_or(a: &[V], k: usize, d: i64) -> i64 {
    arg(a, k).i_or(d)
}

/// Returns argument `k` of `a` as a string, or `d` when it isn't one.
pub(crate) fn str_or<'a>(a: &'a [V], k: usize, d: &'a str) -> &'a str {
    arg(a, k).as_str().unwrap_or(d)
}

/// Returns argument `k` of `a` as a bool, or `d` when it is `na`.
pub(crate) fn bool_or(a: &[V], k: usize, d: bool) -> bool {
    match arg(a, k) {
        V::Na => d,
        v => v.truthy(),
    }
}

/// A positive length argument.
pub(crate) fn len_arg(a: &[V], k: usize, what: &str) -> Result<usize, String> {
    match arg(a, k).i() {
        Some(n) if n > MAX_LENGTH => Err(format!("{what} can be at most {MAX_LENGTH} (got {n}).")),
        Some(n) if n > 0 => Ok(n as usize),
        Some(n) => Err(format!("{what} must be greater than 0 (got {n}).")),
        None => Err(format!("{what} is na.")),
    }
}

/// The longest window a built-in may be asked for: far beyond any chart,
/// and small enough that a hostile length can't exhaust memory.
const MAX_LENGTH: i64 = 1_000_000;

/// Returns `f` of the first argument in `a` as a float; `na` stays `na`.
fn f1(a: &[V], f: impl Fn(f64) -> f64) -> V {
    let x = num(a, 0);
    if x.is_nan() { V::Na } else { V::Float(f(x)) }
}

/// Tests the built-in helpers.
#[cfg(test)]
mod tests {
    use super::time::{in_session, parse_tz};
    use super::*;

    /// Checks `str.format` placeholders, `str.tostring` with `format.mintick` and Java-style time
    /// patterns.
    #[test]
    fn formats() {
        let g = G::scratch(Default::default(), 6);
        assert_eq!(
            format_msg(
                &g,
                "{0} is {1,number,#.##}",
                &[V::str("x"), V::Float(2.34567)]
            ),
            "x is 2.35"
        );
        assert_eq!(
            tostring(&V::Float(1234.5), Some("format.mintick"), 0.01),
            "1234.50"
        );
        assert_eq!(tostring(&V::Int(14), None, 0.01), "14");
        assert_eq!(
            format_time(
                1_600_000_000_000,
                "yyyy-MM-dd HH:mm",
                &jiff::tz::TimeZone::UTC
            ),
            "2020-09-13 12:26"
        );
    }

    /// Checks timeframe parsing and the `timeframe.period` text in v5 and v6.
    #[test]
    fn timeframes() {
        assert_eq!(parse_tf("60"), Some(Timeframe::new(1, Unit::Hour)));
        assert_eq!(parse_tf("D"), Some(Timeframe::new(1, Unit::Day)));
        assert_eq!(parse_tf("15S"), Some(Timeframe::new(15, Unit::Second)));
        assert_eq!(tf_string(Timeframe::new(4, Unit::Hour), 5), "240");
        assert_eq!(tf_string(Timeframe::new(1, Unit::Day), 5), "D");
        assert_eq!(tf_string(Timeframe::new(1, Unit::Day), 6), "1D");
    }

    /// Checks that a bar time falls into the day, 4-hour, week and month periods that hold it.
    #[test]
    fn buckets() {
        let mut g = G::scratch(Default::default(), 6);
        g.tf = Timeframe::new(1, Unit::Minute);
        // 2020-09-13 12:26 UTC
        let t = 1_600_000_000_000;
        assert_eq!(g.bucket(Timeframe::new(1, Unit::Day), t), 1_599_955_200_000);
        assert_eq!(
            g.bucket(Timeframe::new(4, Unit::Hour), t),
            1_599_955_200_000 + 12 * 3_600_000
        );
        // Monday 2020-09-07
        assert_eq!(
            g.bucket(Timeframe::new(1, Unit::Week), t),
            1_599_436_800_000
        );
        // 2020-09-01
        assert_eq!(
            g.bucket(Timeframe::new(1, Unit::Month), t),
            1_598_918_400_000
        );
    }

    /// Checks session matching in a named time zone and parsing a `GMT+5:30` zone.
    #[test]
    fn sessions() {
        let ny = parse_tz("America/New_York").unwrap();
        // 2020-09-14 14:00 UTC = 10:00 New York, a Monday.
        let t = 1_600_092_000_000;
        assert!(in_session(t, "0930-1600", &ny));
        assert!(!in_session(t, "1000-1600:17", &ny));
        assert!(in_session(t, "0930-1600:23456", &ny));
        assert!(parse_tz("GMT+5:30").is_some());
    }

    /// Checks that halves round toward +∞.
    #[test]
    fn rounding() {
        assert_eq!(round_half_up(2.5), 3.0);
        assert_eq!(round_half_up(-2.5), -2.0);
    }
}
