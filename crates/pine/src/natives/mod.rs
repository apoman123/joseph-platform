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

mod chart_bars;
mod collections;
mod draw;
pub(crate) use draw::{OMITTED_MASK, POINTS_LAID_OUT, point_names};
mod security;
mod strategy;
mod ta;

pub(crate) use security::{Contexts, approx_ms, security};
pub(crate) use strategy::{Strategy, bt, fill_alerts, intrabars, magnifier, set_rate};
pub(crate) use ta::{Ta, replay};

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

/// Returns the definitions of the built-ins this module defines itself (`na`, `math.*`, `str.*`,
/// `color.*`, time and session functions, `log.*`, …).
fn core_defs() -> Vec<NatDef> {
    vec![
        d("na", &["x"], |_, a, _| Ok(V::Bool(arg(a, 0).is_na()))).pure(),
        d("nz", &["source", "replacement"], |_, a, _| {
            let x = arg(a, 0);
            Ok(if x.is_na() {
                match arg(a, 1) {
                    V::Na => match x {
                        V::Float(_) => V::Float(0.0),
                        _ => V::Int(0),
                    },
                    r => r.clone(),
                }
            } else {
                x.clone()
            })
        })
        .pure(),
        d("fixnan", &["source"], |_, a, st| {
            let x = arg(a, 0);
            let last = match st {
                Some(Ta::Last(v)) => v,
                _ => {
                    *st = Some(Ta::Last(V::Na));
                    match st {
                        Some(Ta::Last(v)) => v,
                        _ => unreachable!(),
                    }
                }
            };
            if !x.is_na() {
                *last = x.clone();
            }
            Ok(last.clone())
        })
        .state(),
        d("int", &["x"], |_, a, _| {
            Ok(match arg(a, 0) {
                V::Int(i) => V::Int(*i),
                v => v.i().map(V::Int).unwrap_or(V::Na),
            })
        })
        .pure(),
        d("float", &["x"], |_, a, _| {
            Ok(match arg(a, 0) {
                V::Na => V::Na,
                v => V::Float(v.f()),
            })
        })
        .pure(),
        d("bool", &["x"], |_, a, _| Ok(V::Bool(arg(a, 0).truthy()))).pure(),
        d("string", &["x"], |_, a, _| {
            Ok(V::str(tostring(arg(a, 0), None, 0.01)))
        })
        .pure(),
        d("color", &["x"], |_, a, _| Ok(arg(a, 0).clone())).pure(),
        d("runtime.error", &["message"], |_, a, _| {
            Err(str_or(a, 0, "Error.").to_string())
        }),
        d("log.info", &["*"], |g, a, _| {
            log(g, crate::run::LogLevel::Info, a)
        }),
        d("log.warning", &["*"], |g, a, _| {
            log(g, crate::run::LogLevel::Warning, a)
        }),
        d("log.error", &["*"], |g, a, _| {
            log(g, crate::run::LogLevel::Error, a)
        }),
        d("alert", &["message", "freq"], |g, a, _| {
            let message = str_or(a, 0, "").to_string();
            let freq = str_or(a, 1, "alert.freq_once_per_bar")
                .trim_start_matches("alert.freq_")
                .to_string();
            if realtime(g) && !alert_fires(g, &freq) {
                return Ok(V::Na);
            }
            let time = g.bar().time;
            let forming = g.forming;
            g.push_alert(crate::run::Alert {
                bar: g.index,
                time,
                message,
                title: String::new(),
                freq,
                forming,
                kind: crate::run::AlertKind::Alert,
            });
            Ok(V::Na)
        }),
        d("max_bars_back", &["var", "num"], |_, _, _| Ok(V::Na)),
        d("timestamp", &["*"], timestamp).pure(),
        // ---------------------------------------------------------------- math
        d("math.abs", &["number"], |_, a, _| {
            Ok(match arg(a, 0) {
                V::Int(i) => V::Int(i.wrapping_abs()),
                _ => f1(a, f64::abs),
            })
        })
        .pure(),
        d("math.acos", &["angle"], |_, a, _| Ok(f1(a, f64::acos))).pure(),
        d("math.asin", &["angle"], |_, a, _| Ok(f1(a, f64::asin))).pure(),
        d("math.atan", &["angle"], |_, a, _| Ok(f1(a, f64::atan))).pure(),
        d("math.cos", &["angle"], |_, a, _| Ok(f1(a, f64::cos))).pure(),
        d("math.sin", &["angle"], |_, a, _| Ok(f1(a, f64::sin))).pure(),
        d("math.tan", &["angle"], |_, a, _| Ok(f1(a, f64::tan))).pure(),
        d("math.exp", &["number"], |_, a, _| Ok(f1(a, f64::exp))).pure(),
        d("math.log", &["number"], |_, a, _| Ok(f1(a, f64::ln))).pure(),
        d("math.log10", &["number"], |_, a, _| Ok(f1(a, f64::log10))).pure(),
        d("math.sqrt", &["number"], |_, a, _| Ok(f1(a, f64::sqrt))).pure(),
        d("math.todegrees", &["radians"], |_, a, _| {
            Ok(f1(a, f64::to_degrees))
        })
        .pure(),
        d("math.toradians", &["degrees"], |_, a, _| {
            Ok(f1(a, f64::to_radians))
        })
        .pure(),
        d("math.sign", &["number"], |_, a, _| {
            Ok(f1(a, |x| {
                if x > 0.0 {
                    1.0
                } else if x < 0.0 {
                    -1.0
                } else {
                    0.0
                }
            }))
        })
        .pure(),
        d("math.ceil", &["number"], |_, a, _| {
            Ok(to_int(f1(a, f64::ceil)))
        })
        .pure(),
        d("math.floor", &["number"], |_, a, _| {
            Ok(to_int(f1(a, f64::floor)))
        })
        .pure(),
        d("math.round", &["number", "precision"], |_, a, _| {
            let x = num(a, 0);
            if x.is_nan() {
                return Ok(V::Na);
            }
            Ok(match arg(a, 1).i() {
                Some(p) => {
                    let m = 10f64.powi(p as i32);
                    V::Float(round_half_up(x * m) / m)
                }
                None => V::Int(round_half_up(x) as i64),
            })
        })
        .pure(),
        d("math.round_to_mintick", &["number"], |g, a, _| {
            let x = num(a, 0);
            let t = g.env.mintick;
            Ok(if x.is_nan() {
                V::Na
            } else {
                V::Float(round_half_up(x / t) * t)
            })
        }),
        d("math.pow", &["base", "exponent"], |_, a, _| {
            let (b, e) = (num(a, 0), num(a, 1));
            Ok(if b.is_nan() || e.is_nan() {
                V::Na
            } else {
                V::Float(b.powf(e))
            })
        })
        .pure(),
        d("math.max", &["*"], |_, a, _| {
            Ok(fold(a, |x, y| if y > x { y } else { x }))
        })
        .pure(),
        d("math.min", &["*"], |_, a, _| {
            Ok(fold(a, |x, y| if y < x { y } else { x }))
        })
        .pure(),
        d("math.avg", &["*"], |_, a, _| {
            if a.iter().any(|v| v.is_na()) || a.is_empty() {
                return Ok(V::Na);
            }
            Ok(V::Float(
                a.iter().map(|v| v.f()).sum::<f64>() / a.len() as f64,
            ))
        })
        .pure(),
        d("math.sum", &["source", "length"], |_, a, st| ta::sum(a, st)).window(),
        d("math.random", &["min", "max", "seed"], |g, a, st| {
            let seed = arg(a, 2).i();
            let s = match st {
                Some(Ta::Rng(s)) => s,
                _ => {
                    let init = seed
                        .map(|s| s as u64)
                        .unwrap_or(0x9E37_79B9_7F4A_7C15 ^ g.bar_no as u64);
                    *st = Some(Ta::Rng(init | 1));
                    match st {
                        Some(Ta::Rng(s)) => s,
                        _ => unreachable!(),
                    }
                }
            };
            // xorshift64*
            *s ^= *s >> 12;
            *s ^= *s << 25;
            *s ^= *s >> 27;
            let r = (s.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64;
            let lo = arg(a, 0).f_or(0.0);
            let hi = arg(a, 1).f_or(1.0);
            Ok(V::Float(lo + r * (hi - lo)))
        })
        .state(),
        // ---------------------------------------------------------------- str
        d("str.tostring", &["value", "format"], |g, a, _| {
            Ok(V::str(text_of(g, arg(a, 0), arg(a, 1).as_str())))
        }),
        d("str.tonumber", &["string"], |_, a, _| {
            Ok(match arg(a, 0).as_str().map(|s| s.trim().parse::<f64>()) {
                Some(Ok(f)) => V::Float(f),
                _ => V::Na,
            })
        })
        .pure(),
        d("str.split", &["string", "separator"], |g, a, _| {
            let (s, sep) = (str_or(a, 0, ""), str_or(a, 1, ""));
            let parts: Vec<V> = if sep.is_empty() {
                s.chars().map(|c| V::str(c.to_string())).collect()
            } else {
                s.split(sep).map(V::str).collect()
            };
            Ok(V::Ref(g.heap.alloc(crate::heap::Obj::Array(parts))))
        }),
        d("str.match", &["source", "regex"], |_, a, _| {
            first_match(str_or(a, 0, ""), str_or(a, 1, ""))
        }),
        d("str.format", &["*"], |g, a, _| {
            let fmt = str_or(a, 0, "");
            Ok(V::str(format_msg(g, fmt, &a[1.min(a.len())..])))
        }),
        d("str.length", &["string"], |_, a, _| {
            Ok(arg(a, 0)
                .as_str()
                .map(|s| V::Int(s.chars().count() as i64))
                .unwrap_or(V::Na))
        })
        .pure(),
        d("str.contains", &["source", "str"], |_, a, _| {
            Ok(V::Bool(str_or(a, 0, "").contains(str_or(a, 1, "\u{0}"))))
        })
        .pure(),
        d("str.startswith", &["source", "str"], |_, a, _| {
            Ok(V::Bool(str_or(a, 0, "").starts_with(str_or(a, 1, "\u{0}"))))
        })
        .pure(),
        d("str.endswith", &["source", "str"], |_, a, _| {
            Ok(V::Bool(str_or(a, 0, "").ends_with(str_or(a, 1, "\u{0}"))))
        })
        .pure(),
        d("str.pos", &["source", "str"], |_, a, _| {
            let s = str_or(a, 0, "");
            Ok(match s.find(str_or(a, 1, "\u{0}")) {
                Some(b) => V::Int(s[..b].chars().count() as i64),
                None => V::Na,
            })
        })
        .pure(),
        d(
            "str.replace",
            &["source", "target", "replacement", "occurrence"],
            |_, a, _| {
                let (s, t, r) = (str_or(a, 0, ""), str_or(a, 1, ""), str_or(a, 2, ""));
                let occ = int_or(a, 3, 0).max(0) as usize;
                if t.is_empty() {
                    return Ok(V::str(s));
                }
                Ok(V::str(match s.match_indices(t).nth(occ) {
                    Some((k, _)) => format!("{}{r}{}", &s[..k], &s[k + t.len()..]),
                    None => s.to_string(),
                }))
            },
        )
        .pure(),
        d(
            "str.replace_all",
            &["source", "target", "replacement"],
            |_, a, _| {
                let t = str_or(a, 1, "");
                let s = str_or(a, 0, "");
                Ok(V::str(if t.is_empty() {
                    s.to_string()
                } else {
                    s.replace(t, str_or(a, 2, ""))
                }))
            },
        )
        .pure(),
        d("str.lower", &["source"], |_, a, _| {
            Ok(V::str(str_or(a, 0, "").to_lowercase()))
        })
        .pure(),
        d("str.upper", &["source"], |_, a, _| {
            Ok(V::str(str_or(a, 0, "").to_uppercase()))
        })
        .pure(),
        d("str.trim", &["source"], |_, a, _| {
            Ok(V::str(str_or(a, 0, "").trim()))
        })
        .pure(),
        d(
            "str.substring",
            &["source", "begin_pos", "end_pos"],
            |_, a, _| {
                let chars: Vec<char> = str_or(a, 0, "").chars().collect();
                let b = int_or(a, 1, 0).clamp(0, chars.len() as i64) as usize;
                let e =
                    int_or(a, 2, chars.len() as i64).clamp(b as i64, chars.len() as i64) as usize;
                Ok(V::str(chars[b..e].iter().collect::<String>()))
            },
        )
        .pure(),
        d(
            "str.repeat",
            &["source", "repeat", "separator"],
            |_, a, _| {
                let n = int_or(a, 1, 0).clamp(0, 100_000) as usize;
                let (s, sep) = (str_or(a, 0, ""), str_or(a, 2, ""));
                // Repeats of repeats would outgrow memory.
                if n.saturating_mul(s.len() + sep.len()) > 1_000_000 {
                    return Err("str.repeat would make a string over a million characters.".into());
                }
                Ok(V::str(vec![s; n].join(sep)))
            },
        )
        .pure(),
        d(
            "str.format_time",
            &["time", "format", "timezone"],
            |g, a, _| {
                let t = arg(a, 0).i();
                let Some(t) = t else { return Ok(V::Na) };
                let tz = tz_arg(g, arg(a, 2));
                Ok(V::str(format_time(
                    t,
                    str_or(a, 1, "yyyy-MM-dd'T'HH:mm:ssZ"),
                    &tz,
                )))
            },
        ),
        // ---------------------------------------------------------------- color
        d("color.new", &["color", "transp"], |_, a, _| {
            let Some(c) = arg(a, 0).color() else {
                return Ok(V::Na);
            };
            let t = num(a, 1);
            Ok(V::Color(if t.is_nan() {
                c
            } else {
                value::with_transp(c, t)
            }))
        })
        .pure(),
        d(
            "color.rgb",
            &["red", "green", "blue", "transp"],
            |_, a, _| {
                let c = |k: usize| num(a, k).clamp(0.0, 255.0).round() as u32;
                if (0..3).any(|k| num(a, k).is_nan()) {
                    return Ok(V::Na);
                }
                let rgb = (c(0) << 16) | (c(1) << 8) | c(2);
                Ok(V::Color(value::with_transp(
                    value::opaque(rgb),
                    arg(a, 3).f_or(0.0),
                )))
            },
        )
        .pure(),
        d("color.r", &["color"], |_, a, _| Ok(chan(a, 24))).pure(),
        d("color.g", &["color"], |_, a, _| Ok(chan(a, 16))).pure(),
        d("color.b", &["color"], |_, a, _| Ok(chan(a, 8))).pure(),
        d("color.t", &["color"], |_, a, _| {
            Ok(arg(a, 0)
                .color()
                .map(|c| V::Float(value::transp_of(c)))
                .unwrap_or(V::Na))
        })
        .pure(),
        d(
            "color.from_gradient",
            &[
                "value",
                "bottom_value",
                "top_value",
                "bottom_color",
                "top_color",
            ],
            |_, a, _| {
                let (v, lo, hi) = (num(a, 0), num(a, 1), num(a, 2));
                let (Some(c0), Some(c1)) = (arg(a, 3).color(), arg(a, 4).color()) else {
                    return Ok(V::Na);
                };
                if v.is_nan() || lo.is_nan() || hi.is_nan() {
                    return Ok(V::Na);
                }
                let t = if hi == lo {
                    0.0
                } else {
                    ((v - lo) / (hi - lo)).clamp(0.0, 1.0)
                };
                let mix = |s: u32| {
                    let a = ((c0 >> s) & 0xFF) as f64;
                    let b = ((c1 >> s) & 0xFF) as f64;
                    ((a + (b - a) * t).round() as u32) << s
                };
                Ok(V::Color(mix(24) | mix(16) | mix(8) | mix(0)))
            },
        )
        .pure(),
        // ---------------------------------------------------------------- time
        d("year", &["time", "timezone"], |g, a, _| {
            Ok(time_part(g, a, |z| z.year() as i64))
        })
        .var(),
        d("month", &["time", "timezone"], |g, a, _| {
            Ok(time_part(g, a, |z| z.month() as i64))
        })
        .var(),
        d("dayofmonth", &["time", "timezone"], |g, a, _| {
            Ok(time_part(g, a, |z| z.day() as i64))
        })
        .var(),
        d("dayofweek", &["time", "timezone"], |g, a, _| {
            Ok(time_part(g, a, |z| {
                z.weekday().to_sunday_one_offset() as i64
            }))
        })
        .var(),
        d("weekofyear", &["time", "timezone"], |g, a, _| {
            Ok(time_part(g, a, |z| z.date().iso_week_date().week() as i64))
        })
        .var(),
        d("hour", &["time", "timezone"], |g, a, _| {
            Ok(time_part(g, a, |z| z.hour() as i64))
        })
        .var(),
        d("minute", &["time", "timezone"], |g, a, _| {
            Ok(time_part(g, a, |z| z.minute() as i64))
        })
        .var(),
        d("second", &["time", "timezone"], |g, a, _| {
            Ok(time_part(g, a, |z| z.second() as i64))
        })
        .var(),
        d(
            "time",
            &[
                "timeframe",
                "session",
                "timezone",
                "bars_back",
                "timeframe_bars_back",
            ],
            |g, a, _| bar_time(g, a, false),
        ),
        d(
            "time_close",
            &[
                "timeframe",
                "session",
                "timezone",
                "bars_back",
                "timeframe_bars_back",
            ],
            |g, a, _| bar_time(g, a, true),
        ),
        d("timenow", &[], |_, _, _| {
            Ok(V::Int(Timestamp::now().as_millisecond()))
        })
        .var(),
        d("time_tradingday", &[], |g, _, _| {
            // 00:00 UTC of the trading day.
            let day = crate::run::day_of(g.tf, g.bar().time, &g.tz);
            Ok(V::Int(day * 86_400_000))
        })
        .var(),
        d("last_bar_index", &[], |g, _, _| {
            Ok(V::Int(g.count as i64 - 1))
        })
        .var(),
        d("last_bar_time", &[], |g, _, _| {
            Ok(V::Int(crate::run::open_in(
                g.main_tf,
                g.last_time,
                &g.tz,
                g.cal(),
            )))
        })
        .var(),
        d("bid", &[], |_, _, _| Ok(V::Na)).var(),
        d("ask", &[], |_, _, _| Ok(V::Na)).var(),
        // ---------------------------------------------------------------- chart
        // The host's chart (`Env::chart`); by default a dark standard chart
        // with every bar in view.
        d("chart.bg_color", &[], |g, _, _| {
            Ok(V::Color(g.env.chart.bg_color))
        })
        .var(),
        d("chart.fg_color", &[], |g, _, _| {
            Ok(V::Color(g.env.chart.fg_color))
        })
        .var(),
        d("chart.is_standard", &[], |g, _, _| {
            Ok(chart_is(g, ChartType::Standard))
        })
        .var(),
        d("chart.is_heikinashi", &[], |g, _, _| {
            Ok(chart_is(g, ChartType::Heikinashi))
        })
        .var(),
        d("chart.is_kagi", &[], |g, _, _| {
            Ok(chart_is(g, ChartType::Kagi))
        })
        .var(),
        d("chart.is_linebreak", &[], |g, _, _| {
            Ok(chart_is(g, ChartType::Linebreak))
        })
        .var(),
        d("chart.is_pnf", &[], |g, _, _| {
            Ok(chart_is(g, ChartType::Pnf))
        })
        .var(),
        d("chart.is_range", &[], |g, _, _| {
            Ok(chart_is(g, ChartType::Range))
        })
        .var(),
        d("chart.is_renko", &[], |g, _, _| {
            Ok(chart_is(g, ChartType::Renko))
        })
        .var(),
        d("chart.left_visible_bar_time", &[], |g, _, _| {
            Ok(V::Int(g.env.chart.left_visible_bar_time.unwrap_or_else(
                || crate::run::open_in(g.main_tf, g.first_time, &g.tz, g.cal()),
            )))
        })
        .var(),
        d("chart.right_visible_bar_time", &[], |g, _, _| {
            Ok(V::Int(g.env.chart.right_visible_bar_time.unwrap_or_else(
                || crate::run::open_in(g.main_tf, g.last_time, &g.tz, g.cal()),
            )))
        })
        .var(),
        d("runtime.calculation.mode", &[], |g, _, _| {
            Ok(V::str(g.env.calculation_mode.as_str()))
        })
        .var(),
        // ---------------------------------------------------------------- barstate
        d("barstate.isfirst", &[], |g, _, _| Ok(V::Bool(g.index == 0))).var(),
        d("barstate.islast", &[], |g, _, _| {
            Ok(V::Bool(g.forming || g.index + 1 == g.count))
        })
        .var(),
        d("barstate.ishistory", &[], |g, _, _| {
            Ok(V::Bool(!realtime(g)))
        })
        .var(),
        d("barstate.isrealtime", &[], |g, _, _| {
            Ok(V::Bool(realtime(g)))
        })
        .var(),
        d("barstate.isnew", &[], |g, _, _| Ok(V::Bool(g.first_tick))).var(),
        d("barstate.isconfirmed", &[], |g, _, _| {
            // A historical bar run tick by tick is confirmed at its close.
            let tick = g.strategy.as_deref().is_some_and(|s| s.history_tick);
            Ok(V::Bool(!g.forming && !tick))
        })
        .var(),
        d("barstate.islastconfirmedhistory", &[], |g, _, _| {
            Ok(V::Bool(!realtime(g) && g.index + 2 == g.loaded))
        })
        .var(),
        d("session.isfirstbar", &[], |g, _, _| {
            Ok(V::Bool(g.new_session))
        })
        .var(),
        d("session.isfirstbar_regular", &[], |g, _, _| {
            Ok(V::Bool(first_regular(g)))
        })
        .var(),
        d("session.islastbar", &[], |g, _, _| {
            Ok(V::Bool(last_of_session(g)))
        })
        .var(),
        d("session.islastbar_regular", &[], |g, _, _| {
            Ok(V::Bool(last_regular(g)))
        })
        .var(),
        d("session.ismarket", &[], |g, _, _| {
            Ok(V::Bool(extended(g).is_none()))
        })
        .var(),
        d("session.ispremarket", &[], |g, _, _| {
            Ok(V::Bool(
                extended(g) == Some(crate::calendar::ExtendedPhase::Pre),
            ))
        })
        .var(),
        d("session.ispostmarket", &[], |g, _, _| {
            Ok(V::Bool(
                extended(g) == Some(crate::calendar::ExtendedPhase::Post),
            ))
        })
        .var(),
        // ---------------------------------------------------------------- syminfo
        d("syminfo.ticker", &["symbol"], |g, a, _| {
            Ok(match arg(a, 0).as_str() {
                Some(s) => V::str(s.rsplit(':').next().unwrap_or(s)),
                None => V::str(g.env.ticker()),
            })
        })
        .var(),
        d("syminfo.root", &[], |g, _, _| {
            Ok(V::str(match g.env.details.root.as_str() {
                "" => futures_root(g.env.ticker(), &g.env.kind),
                root => root,
            }))
        })
        .var(),
        d("syminfo.tickerid", &[], |g, _, _| {
            Ok(V::str(g.env.tickerid.as_str()))
        })
        .var(),
        d("syminfo.main_tickerid", &[], |g, _, _| {
            Ok(V::str(g.env.tickerid.as_str()))
        })
        .var(),
        d("syminfo.prefix", &["symbol"], |g, a, _| {
            Ok(match arg(a, 0).as_str() {
                Some(s) => V::str(s.split_once(':').map_or("", |(p, _)| p)),
                None => V::str(g.env.prefix()),
            })
        })
        .var(),
        d("syminfo.description", &[], |g, _, _| {
            Ok(V::str(g.env.description.as_str()))
        })
        .var(),
        d("syminfo.currency", &[], |g, _, _| {
            Ok(V::str(g.env.currency.as_str()))
        })
        .var(),
        d("syminfo.basecurrency", &[], |g, _, _| {
            // The host's base currency, else the ticker less its quote currency.
            if !g.env.basecurrency.is_empty() {
                return Ok(V::str(g.env.basecurrency.as_str()));
            }
            let t = g.env.ticker();
            let base = t.strip_suffix(g.env.currency.as_str()).unwrap_or("");
            Ok(V::str(base))
        })
        .var(),
        d("syminfo.mintick", &[], |g, _, _| {
            Ok(V::Float(g.env.mintick))
        })
        .var(),
        d("syminfo.mincontract", &[], |g, _, _| {
            let m = g.env.mincontract();
            // Fractional when unknown, as a tiny step.
            Ok(V::Float(if m > 0.0 { m } else { 1e-8 }))
        })
        .var(),
        d("syminfo.pointvalue", &[], |g, _, _| {
            Ok(V::Float(g.env.pointvalue))
        })
        .var(),
        d("syminfo.timezone", &[], |g, _, _| {
            Ok(V::str(g.env.timezone.as_str()))
        })
        .var(),
        d("syminfo.type", &[], |g, _, _| {
            Ok(V::str(g.env.kind.as_str()))
        })
        .var(),
        d("syminfo.session", &[], |g, _, _| {
            Ok(V::str(g.env.details.session.as_str()))
        })
        .var(),
        d("syminfo.volumetype", &[], |g, _, _| {
            Ok(V::str(match g.env.details.volumetype.as_str() {
                "" if matches!(g.env.kind.as_str(), "crypto" | "forex") => "base",
                "" => "n/a",
                v => v,
            }))
        })
        .var(),
        d("syminfo.isin", &[], |g, _, _| {
            Ok(V::str(g.env.details.isin.as_str()))
        })
        .var(),
        d("syminfo.current_contract", &[], |g, _, _| {
            Ok(match g.env.details.current_contract.as_str() {
                "" => V::Na,
                c => V::str(c),
            })
        })
        .var(),
        d("syminfo.expiration_date", &[], |g, _, _| {
            Ok(opt_int(g.env.details.expiration_date))
        })
        .var(),
        d("syminfo.employees", &[], |g, _, _| {
            Ok(opt_int(g.env.details.employees))
        })
        .var(),
        d("syminfo.shareholders", &[], |g, _, _| {
            Ok(opt_int(g.env.details.shareholders))
        })
        .var(),
        d("syminfo.shares_outstanding_float", &[], |g, _, _| {
            Ok(opt_float(g.env.details.shares_outstanding_float))
        })
        .var(),
        d("syminfo.shares_outstanding_total", &[], |g, _, _| {
            Ok(opt_int(g.env.details.shares_outstanding_total))
        })
        .var(),
        d("syminfo.recommendations_buy", &[], |g, _, _| {
            Ok(opt_int(g.env.details.recommendations_buy))
        })
        .var(),
        d("syminfo.recommendations_buy_strong", &[], |g, _, _| {
            Ok(opt_int(g.env.details.recommendations_buy_strong))
        })
        .var(),
        d("syminfo.recommendations_hold", &[], |g, _, _| {
            Ok(opt_int(g.env.details.recommendations_hold))
        })
        .var(),
        d("syminfo.recommendations_sell", &[], |g, _, _| {
            Ok(opt_int(g.env.details.recommendations_sell))
        })
        .var(),
        d("syminfo.recommendations_sell_strong", &[], |g, _, _| {
            Ok(opt_int(g.env.details.recommendations_sell_strong))
        })
        .var(),
        d("syminfo.recommendations_total", &[], |g, _, _| {
            Ok(opt_int(g.env.details.recommendations_total))
        })
        .var(),
        d("syminfo.recommendations_date", &[], |g, _, _| {
            Ok(opt_int(g.env.details.recommendations_date))
        })
        .var(),
        d("syminfo.target_price_average", &[], |g, _, _| {
            Ok(opt_float(g.env.details.target_price_average))
        })
        .var(),
        d("syminfo.target_price_high", &[], |g, _, _| {
            Ok(opt_float(g.env.details.target_price_high))
        })
        .var(),
        d("syminfo.target_price_low", &[], |g, _, _| {
            Ok(opt_float(g.env.details.target_price_low))
        })
        .var(),
        d("syminfo.target_price_median", &[], |g, _, _| {
            Ok(opt_float(g.env.details.target_price_median))
        })
        .var(),
        d("syminfo.target_price_estimates", &[], |g, _, _| {
            Ok(opt_float(g.env.details.target_price_estimates))
        })
        .var(),
        d("syminfo.target_price_date", &[], |g, _, _| {
            Ok(opt_int(g.env.details.target_price_date))
        })
        .var(),
        d("syminfo.country", &[], |g, _, _| {
            Ok(V::str(g.env.country.as_str()))
        })
        .var(),
        d("syminfo.sector", &[], |g, _, _| {
            Ok(V::str(g.env.sector.as_str()))
        })
        .var(),
        d("syminfo.industry", &[], |g, _, _| {
            Ok(V::str(g.env.industry.as_str()))
        })
        .var(),
        d("syminfo.minmove", &[], |g, _, _| {
            Ok(V::Int(price_steps(g.env.mintick).0))
        })
        .var(),
        d("syminfo.pricescale", &[], |g, _, _| {
            Ok(V::Int(price_steps(g.env.mintick).1))
        })
        .var(),
        d(
            "ticker.new",
            &[
                "prefix",
                "ticker",
                "session",
                "adjustment",
                "backadjustment",
                "settlement_as_close",
            ],
            |_, a, _| {
                let (prefix, ticker) = (str_or(a, 0, ""), str_or(a, 1, ""));
                let symbol = if prefix.is_empty() {
                    ticker.to_string()
                } else {
                    format!("{prefix}:{ticker}")
                };
                Ok(modify(TickerId::plain(&symbol), &a[2.min(a.len())..]))
            },
        )
        .pure(),
        d("ticker.standard", &["symbol"], |g, a, _| {
            let sym = str_or(a, 0, g.env.tickerid.as_str());
            Ok(V::str(TickerId::parse(sym).symbol))
        }),
        d(
            "ticker.modify",
            &[
                "tickerid",
                "session",
                "adjustment",
                "backadjustment",
                "settlement_as_close",
            ],
            |_, a, _| {
                let id = TickerId::parse(str_or(a, 0, ""));
                Ok(modify(id, &a[1.min(a.len())..]))
            },
        )
        .pure(),
        d("ticker.inherit", &["from_tickerid", "symbol"], |_, a, _| {
            let from = TickerId::parse(str_or(a, 0, ""));
            let id = TickerId::parse(str_or(a, 1, "")).inherit(&from);
            Ok(V::str(id.to_string()))
        })
        .pure(),
        d(
            "request.currency_rate",
            &["from", "to", "ignore_invalid_currency"],
            |g, a, _| {
                let (from, to) = (currency_code(arg(a, 0)), currency_code(arg(a, 1)));
                let rate = match (&from, &to) {
                    _ if from == to => Some(1.0),
                    (Some(from), Some(to)) => {
                        crate::host::rate_between(&*g.env.host, from, to, g.bar().time)
                    }
                    _ => None,
                };
                match rate {
                    Some(r) => Ok(V::Float(r)),
                    None if bool_or(a, 2, false) => Ok(V::Na),
                    None => Err(format!(
                        "The host has no {} to {} rate for request.currency_rate().",
                        str_or(a, 0, ""),
                        str_or(a, 1, "")
                    )),
                }
            },
        ),
        d("ticker.heikinashi", &["symbol"], |g, a, _| {
            Ok(chart_ticker(g, a, ChartBars::Heikinashi))
        }),
        d(
            "ticker.renko",
            &["symbol", "style", "param", "request_wicks", "source"],
            |g, a, _| {
                let style = box_style(a, 1, "ticker.renko")?;
                let param = positive(a, 2, "ticker.renko", "param")?;
                let source = match str_or(a, 4, "Close").to_ascii_lowercase().as_str() {
                    "close" => "Close",
                    "ohlc" => "OHLC",
                    s => return Err(format!("ticker.renko()'s source can't be \"{s}\".")),
                };
                Ok(chart_ticker(
                    g,
                    a,
                    ChartBars::Renko {
                        style,
                        param,
                        wicks: bool_or(a, 3, false),
                        source: source.into(),
                    },
                ))
            },
        ),
        d(
            "ticker.linebreak",
            &["symbol", "number_of_lines"],
            |g, a, _| {
                let lines = positive(a, 1, "ticker.linebreak", "number_of_lines")?;
                Ok(chart_ticker(
                    g,
                    a,
                    ChartBars::Linebreak {
                        lines: lines.min(100.0) as u32,
                    },
                ))
            },
        ),
        // Two forms: (symbol, reversal) and (symbol, param, style).
        d(
            "ticker.kagi",
            &["symbol", "param", "style", "reversal"],
            |g, a, _| {
                let (param, style) = if arg(a, 3).is_na() {
                    (
                        positive(a, 1, "ticker.kagi", "param")?,
                        box_style(a, 2, "ticker.kagi")?,
                    )
                } else {
                    (
                        positive(a, 3, "ticker.kagi", "reversal")?,
                        BoxStyle::Traditional,
                    )
                };
                Ok(chart_ticker(g, a, ChartBars::Kagi { style, param }))
            },
        ),
        d(
            "ticker.pointfigure",
            &["symbol", "source", "style", "param", "reversal"],
            |g, a, _| {
                let source = match str_or(a, 1, "hl").to_ascii_lowercase().as_str() {
                    "hl" => "hl",
                    "close" => "close",
                    s => return Err(format!("ticker.pointfigure()'s source can't be \"{s}\".")),
                };
                let style = box_style(a, 2, "ticker.pointfigure")?;
                let param = positive(a, 3, "ticker.pointfigure", "param")?;
                let reversal = positive(a, 4, "ticker.pointfigure", "reversal")?;
                Ok(chart_ticker(
                    g,
                    a,
                    ChartBars::Pointfigure {
                        source: source.into(),
                        style,
                        param,
                        reversal: reversal.min(100.0) as u32,
                    },
                ))
            },
        ),
        // ---------------------------------------------------------------- timeframe
        d("timeframe.period", &[], |g, _, _| {
            Ok(V::str(tf_string(g.tf, g.version)))
        })
        .var(),
        d("timeframe.main_period", &[], |g, _, _| {
            Ok(V::str(tf_string(g.main_tf, g.version)))
        })
        .var(),
        d("timeframe.multiplier", &[], |g, _, _| {
            Ok(V::Int(match g.tf.unit {
                Unit::Hour => g.tf.count as i64 * 60,
                _ => g.tf.count as i64,
            }))
        })
        .var(),
        d("timeframe.isintraday", &[], |g, _, _| {
            Ok(V::Bool(g.tf.is_intraday()))
        })
        .var(),
        d("timeframe.isdaily", &[], |g, _, _| {
            Ok(V::Bool(g.tf.unit == Unit::Day))
        })
        .var(),
        d("timeframe.isweekly", &[], |g, _, _| {
            Ok(V::Bool(g.tf.unit == Unit::Week))
        })
        .var(),
        d("timeframe.ismonthly", &[], |g, _, _| {
            Ok(V::Bool(g.tf.unit == Unit::Month))
        })
        .var(),
        d("timeframe.isdwm", &[], |g, _, _| {
            Ok(V::Bool(!g.tf.is_intraday()))
        })
        .var(),
        d("timeframe.isseconds", &[], |g, _, _| {
            Ok(V::Bool(g.tf.unit == Unit::Second))
        })
        .var(),
        d("timeframe.isminutes", &[], |g, _, _| {
            Ok(V::Bool(matches!(g.tf.unit, Unit::Minute | Unit::Hour)))
        })
        .var(),
        d("timeframe.isticks", &[], |_, _, _| Ok(V::Bool(false))).var(),
        d("timeframe.in_seconds", &["timeframe"], |g, a, _| {
            let tf = match arg(a, 0) {
                V::Str(s) if !s.is_empty() => {
                    parse_tf(s).ok_or_else(|| format!("\"{s}\" isn't a timeframe."))?
                }
                _ => g.tf,
            };
            Ok(V::Int(tf_seconds(tf) as i64))
        }),
        d("timeframe.from_seconds", &["seconds"], |g, a, _| {
            let s = num(a, 0);
            if s.is_nan() {
                return Ok(V::Na);
            }
            let s = s.max(1.0) as u32;
            let tf = if s < 60 {
                Timeframe::new(s, Unit::Second)
            } else if s < 86_400 {
                Timeframe::new(s / 60, Unit::Minute)
            } else if s < 7 * 86_400 {
                Timeframe::new(s / 86_400, Unit::Day)
            } else if s < 30 * 86_400 {
                Timeframe::new(s / (7 * 86_400), Unit::Week)
            } else {
                Timeframe::new((s / (30 * 86_400)).max(1), Unit::Month)
            };
            Ok(V::str(tf_string(tf, g.version)))
        }),
        d("timeframe.change", &["timeframe"], |g, a, st| {
            let tf = match arg(a, 0) {
                V::Str(s) if !s.is_empty() => {
                    parse_tf(s).ok_or_else(|| format!("\"{s}\" isn't a timeframe."))?
                }
                _ => g.tf,
            };
            let t = g.bar().time;
            let b = if tf == g.tf { t } else { g.bucket(tf, t) };
            let prev = match st {
                Some(Ta::Int(p)) => *p,
                _ => i64::MIN,
            };
            *st = Some(Ta::Int(b));
            // False on the first bar, as `ta.change(time(tf)) != 0` is
            // (TradingView's RelativeValue library relies on it).
            Ok(V::Bool(prev != i64::MIN && prev != b))
        })
        .state(),
    ]
    .into_iter()
    .chain(UNKNOWN.iter().map(|n| d(n, &[], |_, _, _| Ok(V::Na)).var()))
    .chain(
        ["box", "label", "line", "linefill", "table"]
            .map(|n| d(n, &["x"], |_, a, _| Ok(arg(a, 0).clone()))),
    )
    .collect()
}

/// Returns `id` with the modifiers `mods` (`session`, `adjustment`,
/// `backadjustment`, `settlement_as_close`, each `na` or `*.inherit` to keep
/// what `id` has) as a ticker id string.
fn modify(mut id: TickerId, mods: &[V]) -> V {
    let text = |k: usize| {
        arg(mods, k)
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    if let Some(s) = text(0).and_then(crate::host::SessionKind::parse) {
        id.session = Some(s);
    }
    if let Some(adj) = text(1).map(|s| s.trim_start_matches("adjustment.")) {
        id.adjustment = Some(adj.to_string());
    }
    let switch = |s: &str| match s.rsplit('.').next().unwrap_or(s) {
        "on" => Some(Some(true)),
        "off" => Some(Some(false)),
        "inherit" => Some(None),
        _ => None,
    };
    if let Some(b) = text(2).and_then(switch) {
        id.backadjustment = b.or(id.backadjustment);
    }
    if let Some(b) = text(3).and_then(switch) {
        id.settlement_as_close = b.or(id.settlement_as_close);
    }
    V::str(id.to_string())
}

/// Returns the currency code a `currency.*` value or text names, `None` for
/// `currency.NONE`, an empty string or `na`.
pub(crate) fn currency_code(v: &V) -> Option<String> {
    let s = v
        .as_str()?
        .trim()
        .trim_start_matches("currency.")
        .to_ascii_uppercase();
    (!s.is_empty() && s != "NONE").then_some(s)
}

/// The ticker id of `a[0]` (the chart's symbol when `na`) drawn as `chart`.
fn chart_ticker(g: &G, a: &[V], chart: ChartBars) -> V {
    let sym = str_or(a, 0, g.env.tickerid.as_str());
    let id = TickerId {
        chart: Some(chart),
        ..TickerId::parse(sym)
    };
    V::str(id.to_string())
}

/// The box style argument `a[k]` of `fname` (`Traditional` when `na`).
fn box_style(a: &[V], k: usize, fname: &str) -> Result<BoxStyle, String> {
    match arg(a, k).as_str() {
        None => Ok(BoxStyle::Traditional),
        Some(s) => BoxStyle::parse(s).ok_or_else(|| {
            format!("{fname}()'s style must be \"Traditional\", \"ATR\" or \"PercentageLTP\", not \"{s}\".")
        }),
    }
}

/// The positive number argument `a[k]`, called `param` in `fname`.
fn positive(a: &[V], k: usize, fname: &str, param: &str) -> Result<f64, String> {
    let x = num(a, k);
    if x.is_finite() && x > 0.0 {
        Ok(x)
    } else {
        Err(format!("{fname}()'s {param} must be greater than 0."))
    }
}

/// The codes of the `currency.*` constants of Pine v6.
pub(crate) const CURRENCIES: &[&str] = &[
    "NONE", "USD", "EUR", "AUD", "GBP", "NZD", "CAD", "CHF", "HKD", "JPY", "NOK", "SEK", "SGD",
    "TRY", "ZAR", "RUB", "BTC", "ETH", "MYR", "KRW", "USDT", "INR", "PLN", "PKR", "EGP", "AED",
    "COP", "MXN", "CLP", "BRL", "ARS", "PEN", "IDR", "SAR", "BDT", "BHD", "CNY", "CZK", "DKK",
    "HUF", "ILS", "ISK", "KES", "KWD", "LKR", "MAD", "NGN", "PHP", "QAR", "RON", "RSD", "THB",
    "TND", "TWD", "VES", "VND",
];

/// Returns the int `v`, or `na`.
fn opt_int(v: Option<i64>) -> V {
    v.map_or(V::Na, V::Int)
}

/// Returns the float `v`, or `na`.
fn opt_float(v: Option<f64>) -> V {
    v.map_or(V::Na, V::Float)
}

/// `syminfo.root` derived from a ticker: a future's root (`ES` for the
/// continuous `ES1!` or the contract `ESZ2025`), any other ticker as it is.
pub(crate) fn futures_root<'a>(ticker: &'a str, kind: &str) -> &'a str {
    /// Futures month codes, January to December.
    const MONTHS: &str = "FGHJKMNQUVXZ";
    if let Some(head) = ticker.strip_suffix('!') {
        let root = head.trim_end_matches(|c: char| c.is_ascii_digit());
        if !root.is_empty() {
            return root;
        }
    }
    if kind == "futures" {
        let head = ticker.trim_end_matches(|c: char| c.is_ascii_digit());
        let digits = ticker.len() - head.len();
        if matches!(digits, 1 | 2 | 4)
            && let Some(month) = head.chars().last()
            && MONTHS.contains(month)
            && head.len() > 1
        {
            return &head[..head.len() - 1];
        }
    }
    ticker
}

/// Facts that need data Joseph doesn't serve: `na`, as they are on
/// TradingView for symbols without them.
const UNKNOWN: &[&str] = &[
    "dividends.future_amount",
    "dividends.future_ex_date",
    "dividends.future_pay_date",
    "earnings.future_eps",
    "earnings.future_period_end_time",
    "earnings.future_revenue",
    "earnings.future_time",
];

/// (`syminfo.minmove`, `syminfo.pricescale`): 0.05 is 5/100.
fn price_steps(tick: f64) -> (i64, i64) {
    let scale = 10i64.pow(decimals_of(tick).min(12) as u32);
    (((tick * scale as f64).round() as i64).max(1), scale)
}

/// Whether an `alert()` call with frequency `freq` (`all`,
/// `once_per_bar`, `once_per_bar_close`) fires on this run of a realtime
/// bar, as TradingView's: every run, the first run that calls it (the call
/// site is remembered across the bar's ticks), or the bar's closing run.
/// Historical bars report every call, as they always did; hosts deliver
/// realtime ones.
fn alert_fires(g: &mut G, freq: &str) -> bool {
    match freq {
        "all" => true,
        "once_per_bar_close" => !g.forming,
        _ => {
            let site = (g.line, g.col);
            if g.alerts_fired.0 != g.index {
                g.alerts_fired = (g.index, Vec::new());
            }
            if g.alerts_fired.1.contains(&site) {
                false
            } else {
                g.alerts_fired.1.push(site);
                true
            }
        }
    }
}

/// Whether the chart is of type `t`.
fn chart_is(g: &G, t: ChartType) -> V {
    V::Bool(g.env.chart.chart_type == t)
}

/// The regular session holding an intraday bar's open time `t`, when the
/// calendar has set hours and `t` is in them (not in pre- or post-market).
fn regular_session(g: &G, t: i64) -> Option<(i64, i64)> {
    let cal = g.cal()?;
    if cal.extended_phase(t).is_some() {
        return None;
    }
    let (open, close) =
        crate::calendar::session_on(Some(cal), crate::calendar::local_day_in(Some(cal), t))?;
    (t + g.tf.millis().unwrap_or(0) > open && t < close).then_some((open, close))
}

/// `session.isfirstbar_regular`: the bar holds the regular session's open.
/// Without set hours every day is regular, as `session.isfirstbar`.
fn first_regular(g: &G) -> bool {
    if !g.tf.is_intraday() || g.cal().is_none() {
        return g.new_session;
    }
    let t = g.bar().time;
    regular_session(g, t).is_some_and(|(open, _)| t - open < tf_ms(g))
}

/// `session.islastbar_regular`: the bar holds the regular session's close.
fn last_regular(g: &G) -> bool {
    if !g.tf.is_intraday() || g.cal().is_none() {
        return last_of_session(g);
    }
    let t = g.bar().time;
    regular_session(g, t).is_some_and(|(_, close)| t + tf_ms(g) >= close)
}

/// The length of an intraday bar in milliseconds.
fn tf_ms(g: &G) -> i64 {
    g.tf.millis().unwrap_or(60_000).max(1)
}

/// Whether the bar came in while the script was running.
fn realtime(g: &G) -> bool {
    g.forming || g.index + 1 >= g.loaded
}

/// Whether the bar is its session's last: it ends when the session does.
fn last_of_session(g: &G) -> bool {
    if !g.tf.is_intraday() {
        return true;
    }
    let end = g.close_time(g.bar().time);
    match g.cal() {
        // Without a calendar the market trades around the clock: days end
        // at 00:00.
        None => crate::run::local_day(end, &g.tz) != crate::run::local_day(g.bar().time, &g.tz),
        cal => crate::calendar::closes_at(cal, end),
    }
}

/// Returns the extended-hours phase of the bar, for intraday bars of
/// exchanges that have one.
fn extended(g: &G) -> Option<crate::calendar::ExtendedPhase> {
    if !g.tf.is_intraday() {
        return None;
    }
    g.cal()?.extended_phase(g.bar().time)
}

/// Compiles the Java-style regular expression `s` (look-around and
/// back-references included) with size and backtracking limits, or returns
/// an error that names it.
fn regex_of(s: &str) -> Result<fancy_regex::Regex, String> {
    fancy_regex::RegexBuilder::new(s)
        .delegate_size_limit(1 << 20)
        .backtrack_limit(1_000_000)
        .build()
        .map_err(|_| format!("\"{s}\" isn't a pattern this engine understands."))
}

/// `str.match`: the first match of `pattern` in `source`, empty when none.
fn first_match(source: &str, pattern: &str) -> R {
    let re = regex_of(pattern)?;
    match re.find(source) {
        Ok(m) => Ok(V::str(m.map_or("", |m| m.as_str()))),
        Err(_) => Err(format!(
            "\"{pattern}\" takes too long to match; simplify the pattern."
        )),
    }
}

/// `str.tostring`, with arrays and matrices written out.
pub(crate) fn text_of(g: &G, v: &V, fmt: Option<&str>) -> String {
    use crate::heap::Obj;
    let t = g.env.mintick;
    let list = |xs: &[V]| {
        xs.iter()
            .map(|x| tostring(x, fmt, t))
            .collect::<Vec<_>>()
            .join(", ")
    };
    match v {
        V::Ref(r) => match g.heap.get(*r) {
            Some(Obj::Array(_) | Obj::Slice { .. }) => {
                format!("[{}]", list(g.heap.items(*r).unwrap_or_default()))
            }
            Some(Obj::Matrix { cols, data, .. }) => data
                .chunks((*cols).max(1))
                .map(|row| format!("[{}]", list(row)))
                .collect::<Vec<_>>()
                .join("\n"),
            _ => tostring(v, fmt, t),
        },
        _ => tostring(v, fmt, t),
    }
}

/// Converts the finite float `v` to an int, and anything else to `na`.
fn to_int(v: V) -> V {
    match v {
        V::Float(f) if f.is_finite() => V::Int(f as i64),
        _ => V::Na,
    }
}

/// Pine rounds halves up (toward +∞), like JavaScript.
pub(crate) fn round_half_up(x: f64) -> f64 {
    (x + 0.5).floor()
}

/// Reduces the arguments `a` with `pick` (`math.max`, `math.min`): an int when all are ints, `na`
/// when any is `na`.
fn fold(a: &[V], pick: impl Fn(f64, f64) -> f64) -> V {
    if a.is_empty() || a.iter().any(|v| v.is_na()) {
        return V::Na;
    }
    let ints = a.iter().all(|v| matches!(v, V::Int(_)));
    let r = a.iter().map(|v| v.f()).reduce(&pick).unwrap_or(f64::NAN);
    if ints { V::Int(r as i64) } else { V::Float(r) }
}

/// Returns the 8-bit channel at bit `shift` of the colour argument in `a` (`color.r`, `color.g`,
/// `color.b`).
fn chan(a: &[V], shift: u32) -> V {
    arg(a, 0)
        .color()
        .map(|c| V::Float(((c >> shift) & 0xFF) as f64))
        .unwrap_or(V::Na)
}

/// `str.tostring`.
pub(crate) fn tostring(v: &V, fmt: Option<&str>, mintick: f64) -> String {
    match v {
        V::Na => "NaN".into(),
        V::Bool(b) => b.to_string(),
        V::Str(s) | V::Enum(_, s) => s.to_string(),
        V::Color(c) => format!("#{c:08X}"),
        V::Tuple(t) => format!(
            "[{}]",
            t.iter()
                .map(|x| tostring(x, fmt, mintick))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        V::Ref(_) => "object".into(),
        V::Int(i) if fmt.is_none() => i.to_string(),
        _ => {
            let f = v.f();
            match fmt {
                Some("format.mintick") => {
                    let dec = decimals_of(mintick);
                    format!("{:.*}", dec, round_half_up(f / mintick) * mintick)
                }
                Some(p) => value::fmt_pattern(f, p),
                None => value::fmt_num(f),
            }
        }
    }
}

/// Returns how many decimal places the tick size `tick` has, at most 12.
pub(crate) fn decimals_of(tick: f64) -> usize {
    let mut d = 0;
    let mut t = tick;
    while d < 12 && (t - t.round()).abs() > 1e-9 {
        t *= 10.0;
        d += 1;
    }
    d
}

/// Java-style `{0}` / `{0,number,#.##}` placeholders (`str.format`).
/// Text in single quotes is taken as it is, and `''` is a quote.
pub(crate) fn format_msg(g: &G, fmt: &str, args: &[V]) -> String {
    let mut out = String::new();
    let c: Vec<char> = fmt.chars().collect();
    let mut i = 0;
    let mut quoted = false;
    while i < c.len() {
        match c[i] {
            '\'' if c.get(i + 1) == Some(&'\'') => {
                out.push('\'');
                i += 2;
            }
            '\'' => {
                quoted = !quoted;
                i += 1;
            }
            '{' if !quoted => {
                let Some(e) = c[i..].iter().position(|x| *x == '}') else {
                    out.extend(&c[i..]);
                    return out;
                };
                let inner: String = c[i + 1..i + e].iter().collect();
                out.push_str(&placeholder(g, &inner, args).unwrap_or(format!("{{{inner}}}")));
                i += e + 1;
            }
            x => {
                out.push(x);
                i += 1;
            }
        }
    }
    out
}

/// Formats the `str.format` placeholder `inner` (`0`, `0,number,#.##`, `0,date`, …) with `args` and
/// `g`, or returns `None` when its index isn't a number.
fn placeholder(g: &G, inner: &str, args: &[V]) -> Option<String> {
    let mut parts = inner.splitn(3, ',');
    let i = parts.next()?.trim().parse::<usize>().ok()?;
    let v = args.get(i).cloned().unwrap_or_default();
    let kind = parts.next().map(|s| s.trim());
    let pat = parts.next().map(|s| s.trim());
    Some(match (kind, pat) {
        (Some("number"), Some("integer")) => value::fmt_pattern(v.f(), "#,##0"),
        (Some("number"), Some("percent")) => value::fmt_pattern(v.f(), "#,##0%"),
        (Some("number"), Some("currency")) => format!("${}", value::fmt_pattern(v.f(), "#,##0.00")),
        (Some("number"), Some(p)) => value::fmt_pattern(v.f(), p),
        (Some("number"), None) => value::fmt_pattern(v.f(), "#,##0.###"),
        (Some("date" | "time"), p) => match v.i() {
            Some(t) => format_time(t, p.unwrap_or("yyyy-MM-dd HH:mm"), &jiff::tz::TimeZone::UTC),
            None => "NaN".into(),
        },
        _ => match v {
            // Numbers are grouped and rounded to three places by default.
            V::Int(_) | V::Float(_) => value::fmt_pattern(v.f(), "#,##0.###"),
            v => text_of(g, &v, None),
        },
    })
}

/// `log.info`, `log.warning` and `log.error`: formats `a` and records it at
/// `level`.
fn log(g: &mut G, level: crate::run::LogLevel, a: &[V]) -> R {
    let msg = match a.first() {
        Some(V::Str(f)) if a.len() > 1 => format_msg(g, f, &a[1..]),
        Some(v) => text_of(g, v, None),
        None => String::new(),
    };
    g.log(level, msg);
    Ok(V::Na)
}

/// `{{close}}`-style placeholders in alert messages.
pub(crate) fn alert_placeholders(g: &G, msg: &str, plots: &[crate::compile::PlotDef]) -> String {
    if !msg.contains("{{") {
        return msg.to_string();
    }
    let b = g.bar();
    let t = g.env.mintick;
    let px = |x: f64| tostring(&V::Float(x), Some("format.mintick"), t);
    let mut msg = msg
        .replace("{{close}}", &px(b.close))
        .replace("{{open}}", &px(b.open))
        .replace("{{high}}", &px(b.high))
        .replace("{{low}}", &px(b.low))
        .replace("{{volume}}", &value::fmt_num(b.volume))
        .replace("{{ticker}}", g.env.ticker())
        .replace("{{exchange}}", g.env.prefix())
        .replace("{{interval}}", &tf_string(g.tf, 5))
        .replace("{{syminfo.currency}}", &g.env.currency)
        .replace(
            "{{time}}",
            &format_time(
                g.now(),
                "yyyy-MM-dd'T'HH:mm:ss'Z'",
                &jiff::tz::TimeZone::UTC,
            ),
        )
        .replace("{{timenow}}", &Timestamp::now().to_string());
    // {{plot_0}}, {{plot("Title")}}
    for (i, p) in plots.iter().enumerate() {
        let v = value::fmt_num(g.out.vals.get(i).copied().unwrap_or(f64::NAN));
        msg = msg
            .replace(&format!("{{{{plot_{i}}}}}"), &v)
            .replace(&format!("{{{{plot(\"{}\")}}}}", p.title), &v)
            .replace(&format!("{{{{plot('{}')}}}}", p.title), &v);
    }
    msg
}

/// Returns the time zone that `v` names, or the script's (`g.tz`) when `v` is empty, `na` or
/// unknown.
pub(crate) fn tz_arg(g: &G, v: &V) -> jiff::tz::TimeZone {
    match v.as_str() {
        Some(s) if !s.is_empty() => parse_tz(s).unwrap_or_else(|| g.tz.clone()),
        _ => g.tz.clone(),
    }
}

/// "America/New_York", "UTC", "GMT+5:30", "UTC-4".
pub(crate) fn parse_tz(s: &str) -> Option<jiff::tz::TimeZone> {
    let s = s.trim();
    if let Ok(tz) = jiff::tz::TimeZone::get(s) {
        return Some(tz);
    }
    let rest = s.strip_prefix("GMT").or_else(|| s.strip_prefix("UTC"))?;
    if rest.is_empty() {
        return Some(jiff::tz::TimeZone::UTC);
    }
    fixed_tz(rest)
}

/// Returns `f` of the time `a[0]` (the bar's open time when `na`) in the time zone `a[1]`, for
/// `year`, `month` and the like.
fn time_part(g: &G, a: &[V], f: impl Fn(&jiff::Zoned) -> i64) -> V {
    let t = match arg(a, 0) {
        V::Na => g.now(),
        v => match v.i() {
            Some(t) => t,
            None => return V::Na,
        },
    };
    let tz = tz_arg(g, arg(a, 1));
    match Timestamp::from_millisecond(t) {
        Ok(ts) => V::Int(f(&ts.to_zoned(tz))),
        Err(_) => V::Na,
    }
}

/// Bar time for `time(timeframe, session, timezone, bars_back,
/// timeframe_bars_back)` and `time_close(…)`, and their form without a
/// time zone, `(timeframe, session, bars_back, timeframe_bars_back)`: a
/// number third is `bars_back`. `bars_back` counts chart bars (negative
/// ones, down to -500, are the expected future bars); `timeframe_bars_back`
/// then counts bars of `timeframe` from the one that holds that chart bar.
fn bar_time(g: &G, a: &[V], close: bool) -> R {
    let (tz, back, tf_back) = match arg(a, 2) {
        v @ (V::Int(_) | V::Float(_)) => {
            let tf_back = if arg(a, 4).is_na() {
                arg(a, 3)
            } else {
                arg(a, 4)
            };
            (&V::Na, v.i_or(0), tf_back.i_or(0))
        }
        tz => (tz, int_or(a, 3, 0), int_or(a, 4, 0)),
    };
    if back < -500 || tf_back < -500 {
        return Err("time()'s bars_back and timeframe_bars_back can't be below -500.".into());
    }
    let t = if back >= 0 {
        match g.bars.get(back as usize) {
            Some(b) => b.time,
            None => return Ok(V::Na),
        }
    } else {
        shift_periods(g, g.tf, g.bar().time, back)
    };
    let tz = tz_arg(g, tz);
    if let Some(sess) = arg(a, 1).as_str().filter(|s| !s.is_empty())
        && !in_session(g.open_time(t), sess, &tz)
    {
        return Ok(V::Na);
    }
    let tf = match arg(a, 0) {
        V::Str(s) if !s.is_empty() => {
            parse_tf(s).ok_or_else(|| format!("\"{s}\" isn't a timeframe."))?
        }
        _ => g.tf,
    };
    let mut stamp = if tf == g.tf { t } else { g.bucket(tf, t) };
    if tf_back != 0 {
        stamp = shift_periods(g, tf, stamp, tf_back);
    }
    Ok(V::Int(if close {
        crate::run::close_in(tf, stamp, &g.tz, g.cal())
    } else {
        crate::run::open_in(tf, stamp, &g.tz, g.cal())
    }))
}

/// Returns the stamp of the `tf` bar `n` bars before the one stamped `key`
/// (after it when `n` is negative), skipping the hours and days the
/// exchange is closed.
fn shift_periods(g: &G, tf: Timeframe, key: i64, n: i64) -> i64 {
    use crate::calendar::{local_day_in, session_on};
    let cal = g.cal();
    let mut k = key;
    for _ in 0..n.unsigned_abs().min(10_000) {
        k = if !tf.is_intraday() {
            // Days and longer: the next or previous local date in another
            // period, on a trading day for daily bars.
            let mut d = crate::run::day_of(tf, k, &g.tz);
            let step = if n > 0 { -1 } else { 1 };
            let mut next = k;
            for _ in 0..800 {
                d += step;
                let b = crate::run::calendar_bucket(d, tf);
                let trades = cal.is_none() || tf.unit != Unit::Day || session_on(cal, d).is_some();
                if b != k && trades {
                    next = b;
                    break;
                }
            }
            next
        } else if n > 0 {
            let mut t = k - 1;
            if cal.is_some() {
                let day = local_day_in(cal, t);
                for d in (day - 15..=day).rev() {
                    if let Some((open, close)) = session_on(cal, d)
                        && open <= t
                    {
                        t = t.min(close - 1);
                        break;
                    }
                }
            }
            g.bucket(tf, t)
        } else {
            let mut t = k + tf.millis().unwrap_or(60_000).max(1);
            if cal.is_some() {
                let day = local_day_in(cal, t);
                for d in day..day + 15 {
                    if let Some((open, close)) = session_on(cal, d)
                        && close > t
                    {
                        t = t.max(open);
                        break;
                    }
                }
            }
            g.bucket(tf, t)
        };
    }
    k
}

/// Whether `t` falls in a session like "0930-1600" or "0930-1600:23456".
pub(crate) fn in_session(t: i64, sess: &str, tz: &jiff::tz::TimeZone) -> bool {
    let Ok(ts) = Timestamp::from_millisecond(t) else {
        return false;
    };
    let z = ts.to_zoned(tz.clone());
    let now = z.hour() as i32 * 60 + z.minute() as i32;
    let dow = z.weekday().to_sunday_one_offset() as u32;
    let hm = |s: &str| -> Option<i32> {
        let s = s.trim();
        if s.len() != 4 {
            return None;
        }
        Some(s.get(..2)?.parse::<i32>().ok()? * 60 + s.get(2..)?.parse::<i32>().ok()?)
    };
    // "0930-1200,1300-1600:23456": the days go with every range.
    let (ranges, days) = match sess.split_once(':') {
        Some((r, d)) => (r, Some(d)),
        None => (sess, None),
    };
    let on = |d: u32| days.is_none_or(|days| days.chars().any(|c| c.to_digit(10) == Some(d)));
    ranges.split(',').any(|range| {
        let Some((start, end)) = range
            .split_once('-')
            .and_then(|(a, b)| Some((hm(a)?, hm(b)?)))
        else {
            // "24x7"
            return on(dow);
        };
        if start < end {
            return now >= start && now < end && on(dow);
        }
        if start == 0 && end == 0 {
            return on(dow);
        }
        // Overnight: the evening belongs to the next day's session.
        if now >= start {
            on(dow % 7 + 1)
        } else {
            now < end && on(dow)
        }
    })
}

/// Pine's timeframe strings: "1", "60", "240", "D", "2D", "W", "M", "15S".
pub(crate) fn parse_tf(s: &str) -> Option<Timeframe> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let split = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (num, suffix) = s.split_at(split);
    let n: u32 = if num.is_empty() { 1 } else { num.parse().ok()? };
    if n == 0 {
        return None;
    }
    Some(match suffix {
        "" => {
            if n.is_multiple_of(60) && n < 1440 {
                Timeframe::new(n / 60, Unit::Hour)
            } else if n.is_multiple_of(1440) {
                Timeframe::new(n / 1440, Unit::Day)
            } else {
                Timeframe::new(n, Unit::Minute)
            }
        }
        "S" | "s" => Timeframe::new(n, Unit::Second),
        "D" | "d" => Timeframe::new(n, Unit::Day),
        "W" | "w" => Timeframe::new(n, Unit::Week),
        "M" => Timeframe::new(n, Unit::Month),
        "H" | "h" => Timeframe::new(n, Unit::Hour),
        _ => return None,
    })
}

/// Returns `tf` as Pine's `timeframe.period` text for script `version` (`D` before v6, `1D` from
/// v6).
pub(crate) fn tf_string(tf: Timeframe, version: u8) -> String {
    let n = tf.count;
    let one = |u: &str| {
        if n == 1 && version < 6 {
            u.to_string()
        } else {
            format!("{n}{u}")
        }
    };
    match tf.unit {
        Unit::Second => format!("{n}S"),
        Unit::Minute => n.to_string(),
        Unit::Hour => (n * 60).to_string(),
        Unit::Day => one("D"),
        Unit::Week => one("W"),
        Unit::Month => one("M"),
    }
}

/// Returns the length of `tf` in seconds, counting a month as 2,628,003 seconds.
pub(crate) fn tf_seconds(tf: Timeframe) -> f64 {
    match tf.millis() {
        Some(ms) => ms as f64 / 1000.0,
        None => tf.count as f64 * 2_628_003.0,
    }
}

/// `timestamp(year, month, day, hour, minute, second)`,
/// `timestamp(timezone, year, …)` or `timestamp("2020-02-20 15:30 +0300")`.
fn timestamp(g: &mut G, a: &[V], _: &mut Option<Ta>) -> R {
    if a.len() == 1
        && let Some(s) = a[0].as_str()
    {
        // Without a timezone of its own, text is in GMT.
        return Ok(parse_date(s, &jiff::tz::TimeZone::UTC)
            .map(V::Int)
            .unwrap_or(V::Na));
    }
    let (tz, rest) = match a.first() {
        Some(V::Str(s)) => (parse_tz(s).unwrap_or_else(|| g.tz.clone()), &a[1..]),
        _ => (g.tz.clone(), a),
    };
    let n = |k: usize, d: i64| rest.get(k).and_then(|v| v.i()).unwrap_or(d);
    if rest.iter().take(3).any(|v| v.is_na()) {
        return Ok(V::Na);
    }
    let (y, mo, d) = (n(0, 1970), n(1, 1), n(2, 1));
    let (h, mi, s) = (n(3, 0), n(4, 0), n(5, 0));
    // Out-of-range parts roll over, as in Pine (day 0 = last of previous month).
    let make = || -> Option<jiff::civil::DateTime> {
        let base = jiff::civil::Date::new(i16::try_from(y).ok()?, 1, 1)
            .ok()?
            .at(0, 0, 0, 0);
        let span = jiff::Span::new()
            .try_months(mo - 1)
            .and_then(|p| p.try_days(d - 1))
            .and_then(|p| p.try_hours(h))
            .and_then(|p| p.try_minutes(mi))
            .and_then(|p| p.try_seconds(s))
            .ok()?;
        base.checked_add(span).ok()
    };
    let Some(dt) = make() else { return Ok(V::Na) };
    Ok(dt
        .to_zoned(tz)
        .map(|z| V::Int(z.timestamp().as_millisecond()))
        .unwrap_or(V::Na))
}

/// Parses the date text `s` (ISO, `2020-02-20 15:30`, `20 Feb 2020 15:30 +0300`, …) into Unix
/// milliseconds, in `tz` unless the text names its own zone.
pub(crate) fn parse_date(s: &str, tz: &jiff::tz::TimeZone) -> Option<i64> {
    let s = s.trim();
    if let Ok(ts) = s.parse::<Timestamp>() {
        return Some(ts.as_millisecond());
    }
    // "2020-02-20", "2020-02-20 15:30", "20 Feb 2020 15:30 +0000".
    if let Ok(dt) = s.parse::<jiff::civil::DateTime>() {
        return dt
            .to_zoned(tz.clone())
            .ok()
            .map(|z| z.timestamp().as_millisecond());
    }
    if let Ok(d) = s.parse::<jiff::civil::Date>() {
        return d
            .to_zoned(tz.clone())
            .ok()
            .map(|z| z.timestamp().as_millisecond());
    }
    // A timezone at the end: "+0300", "GMT-05:00", "UTC".
    let (s, tz) = match s.rsplit_once(' ') {
        Some((head, z)) if z.starts_with(['+', '-']) && z.len() >= 5 => (head, fixed_tz(z)?),
        Some((head, z)) if z.starts_with("GMT") || z.starts_with("UTC") => (
            head,
            match &z[3..] {
                "" => jiff::tz::TimeZone::UTC,
                off => fixed_tz(off)?,
            },
        ),
        _ => (s, tz.clone()),
    };
    let ms = |dt: jiff::civil::DateTime| {
        dt.to_zoned(tz.clone())
            .ok()
            .map(|z| z.timestamp().as_millisecond())
    };
    /// The date layouts tried, each followed by the time layouts, when parsing text.
    const DATES: [&str; 6] = [
        "%Y-%m-%d",
        "%d %b %Y",
        "%d %B %Y",
        "%b %d %Y",
        "%B %d %Y",
        "%b %d, %Y",
    ];
    for f in DATES {
        for time in [" %H:%M:%S", " %H:%M", "T%H:%M:%S", "T%H:%M"] {
            if let Ok(dt) = jiff::civil::DateTime::strptime(format!("{f}{time}"), s) {
                return ms(dt);
            }
        }
        if let Ok(d) = jiff::civil::Date::strptime(f, s) {
            return ms(d.at(0, 0, 0, 0));
        }
    }
    None
}

/// Keep the exchange-local default text when it preserves the instant exactly.
pub(crate) fn input_date(env: &crate::Env, t: i64) -> String {
    let tz = jiff::tz::TimeZone::get(&env.timezone).unwrap_or(jiff::tz::TimeZone::UTC);
    let pat = if t.rem_euclid(60_000) == 0 {
        "yyyy-MM-dd HH:mm"
    } else {
        "yyyy-MM-dd HH:mm:ss"
    };
    let text = format_time(t, pat, &tz);
    if parse_date(&text, &tz) == Some(t) {
        text
    } else {
        t.to_string()
    }
}

/// Parses the `input.time` text `s` into Unix milliseconds in the exchange time zone of `env`.
pub(crate) fn date_of_input(env: &crate::Env, s: &str) -> Option<i64> {
    let tz = jiff::tz::TimeZone::get(&env.timezone).unwrap_or(jiff::tz::TimeZone::UTC);
    crate::parse_input_time(s, &tz)
}

/// "+0300", "-05:00", "+3".
fn fixed_tz(s: &str) -> Option<jiff::tz::TimeZone> {
    let sign = if s.starts_with('-') { -1 } else { 1 };
    let body = s.trim_start_matches(['+', '-']);
    let (h, m) = match body.split_once(':') {
        Some((h, m)) => (h.parse::<i32>().ok()?, m.parse::<i32>().ok()?),
        None if body.len() == 4 => (body.get(..2)?.parse().ok()?, body.get(2..)?.parse().ok()?),
        None => (body.parse::<i32>().ok()?, 0),
    };
    jiff::tz::Offset::from_seconds(sign * (h * 3600 + m * 60))
        .ok()
        .map(jiff::tz::TimeZone::fixed)
}

/// Java-style date patterns (`yyyy-MM-dd HH:mm:ss`).
pub(crate) fn format_time(t: i64, pat: &str, tz: &jiff::tz::TimeZone) -> String {
    let Ok(ts) = Timestamp::from_millisecond(t) else {
        return "NaN".into();
    };
    let z = ts.to_zoned(tz.clone());
    let mut out = String::new();
    let c: Vec<char> = pat.chars().collect();
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch == '\'' {
            let mut j = i + 1;
            while j < c.len() && c[j] != '\'' {
                out.push(c[j]);
                j += 1;
            }
            i = j + 1;
            continue;
        }
        let mut n = 1;
        while i + n < c.len() && c[i + n] == ch {
            n += 1;
        }
        let pad = |v: i64, w: usize| format!("{v:0w$}");
        let s = match ch {
            'y' => {
                if n == 2 {
                    pad(z.year() as i64 % 100, 2)
                } else {
                    pad(z.year() as i64, n.max(4))
                }
            }
            'M' => match n {
                1 | 2 => pad(z.month() as i64, n),
                3 => z.strftime("%b").to_string(),
                _ => z.strftime("%B").to_string(),
            },
            'd' => pad(z.day() as i64, n),
            'H' => pad(z.hour() as i64, n),
            'h' => pad(((z.hour() as i64 + 11) % 12) + 1, n),
            'm' => pad(z.minute() as i64, n),
            's' => pad(z.second() as i64, n),
            'S' => pad(z.millisecond() as i64, 3)[..n.min(3)].to_string(),
            'a' => (if z.hour() < 12 { "AM" } else { "PM" }).to_string(),
            'E' => {
                if n >= 4 {
                    z.strftime("%A").to_string()
                } else {
                    z.strftime("%a").to_string()
                }
            }
            'Z' | 'X' => z.strftime("%z").to_string(),
            'z' => z.strftime("%Z").to_string(),
            other => other.to_string().repeat(n),
        };
        out.push_str(&s);
        i += n;
    }
    out
}

/// Tests the built-in helpers.
#[cfg(test)]
mod tests {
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
