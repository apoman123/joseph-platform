// SPDX-License-Identifier: MIT
//! Conformance of the Pine engine to the language, checked through the
//! public API only.
//!
//! Most language features are table-driven: each case is a small script run
//! on eight hand-made bars (see [`closes`]) whose expected plot values were
//! worked out by hand. The rest (declarations, drawings, alerts, logs,
//! `request.*`, libraries) get a test each, on the same bars or on the
//! seeded random walk of `common::walk`.

mod common;

use common::{DAY, HOUR, T0, assert_series, compile, compile_with, from_closes, h1};
use joseph_pine::study::{FillBetween, InputKind, InputSurface, LineStyle, PlotStyle, Value};
use joseph_pine::{
    Bar, Env, Inputs, LibraryPath, LogLevel, MemoryHost, SymbolInfo, Timeframe, Unit, XLoc,
};
use std::sync::Arc;

/// Missing value in an expected series.
const NA: f64 = f64::NAN;

/// The closes of the eight hand-made bars every table case runs on. Each
/// bar opens at the previous close, spans one point beyond its open and
/// close, and trades `100 * (index + 1)`:
///
/// | bar | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 |
/// |---|---|---|---|---|---|---|---|---|
/// | open | 10 | 10 | 12 | 11 | 13 | 15 | 14 | 16 |
/// | high | 11 | 13 | 13 | 14 | 16 | 16 | 17 | 19 |
/// | low | 9 | 9 | 10 | 10 | 12 | 13 | 13 | 15 |
/// | close | 10 | 12 | 11 | 13 | 15 | 14 | 16 | 18 |
fn closes() -> Vec<Bar> {
    from_closes(&[10.0, 12.0, 11.0, 13.0, 15.0, 14.0, 16.0, 18.0])
}

/// One table case: a script and the series each of its plots must hold.
struct Case {
    /// What the case checks.
    name: &'static str,
    /// The script body; a `//@version=6` indicator header is added unless
    /// it starts with its own `//@version` line.
    src: &'static str,
    /// The expected values of each plot, in plot order.
    want: &'static [&'static [f64]],
}

/// Returns `src` with the default v6 indicator header unless it has one.
fn with_header(src: &str) -> String {
    if src.trim_start().starts_with("//@version") {
        src.to_string()
    } else {
        format!("//@version=6\nindicator(\"case\")\n{src}")
    }
}

/// Runs every case of `cases` on [`closes`] and reports all mismatches.
fn run_cases(cases: &[Case]) {
    let bars = closes();
    let mut failures = Vec::new();
    for case in cases {
        let src = with_header(case.src);
        let script = match joseph_pine::compile(&src, case.name, Env::default()) {
            Ok(s) => s,
            Err(e) => {
                failures.push(format!("{}: compile error {e}", case.name));
                continue;
            }
        };
        let mut study = script.study(&Inputs::default());
        let out = study.run(&bars, h1());
        if let Some(e) = study.error() {
            failures.push(format!("{}: runtime error {e}", case.name));
            continue;
        }
        if out.plots.len() != case.want.len() {
            failures.push(format!(
                "{}: {} plots, want {}",
                case.name,
                out.plots.len(),
                case.want.len()
            ));
            continue;
        }
        for (p, (got, want)) in out.plots.iter().zip(case.want).enumerate() {
            let ok = got.len() == want.len()
                && got
                    .iter()
                    .zip(want.iter())
                    .all(|(g, w)| common::close_enough(*g, *w, 1e-12));
            if !ok {
                failures.push(format!(
                    "{}: plot {p}: got {got:?}, want {want:?}",
                    case.name
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Variables, history references and conditional expressions.
const CORE: &[Case] = &[
    Case {
        name: "var keeps its value, a plain variable restarts each bar",
        src: "var a = 0\na += 1\nb = 0\nb += 1\nplot(a)\nplot(b)",
        want: &[
            &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0],
            &[1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0],
        ],
    },
    Case {
        name: "varip on history behaves as var",
        src: "varip int k = 0\nk += 1\nplot(k)",
        want: &[&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]],
    },
    Case {
        name: "var initializer runs on the first bar only",
        src: "var float first = close\nplot(first)",
        want: &[&[10.0, 10.0, 10.0, 10.0, 10.0, 10.0, 10.0, 10.0]],
    },
    Case {
        name: "history of a variable",
        src: "x = close * 2\nplot(x[2])",
        want: &[&[NA, NA, 20.0, 24.0, 22.0, 26.0, 30.0, 28.0]],
    },
    Case {
        name: "history of an expression",
        src: "plot((close + open)[1])",
        want: &[&[NA, 20.0, 22.0, 23.0, 24.0, 28.0, 29.0, 30.0]],
    },
    Case {
        name: "history of a user function call",
        src: "f(x) => x * 10\nplot(f(close)[1])",
        want: &[&[NA, 100.0, 120.0, 110.0, 130.0, 150.0, 140.0, 160.0]],
    },
    Case {
        name: "history of a built-in call",
        src: "plot(ta.change(close)[1])",
        want: &[&[NA, NA, 2.0, -1.0, 2.0, 2.0, -1.0, 2.0]],
    },
    Case {
        name: "history beyond the first bar is na",
        src: "plot(close[100])",
        want: &[&[NA, NA, NA, NA, NA, NA, NA, NA]],
    },
    Case {
        name: "history with a series offset",
        src: "plot(close[bar_index])",
        want: &[&[10.0, 10.0, 10.0, 10.0, 10.0, 10.0, 10.0, 10.0]],
    },
    Case {
        name: "history of a var counter",
        src: "var n = 0\nn += 1\nplot(n[3])",
        want: &[&[NA, NA, NA, 1.0, 2.0, 3.0, 4.0, 5.0]],
    },
    Case {
        name: "if as an expression with else if",
        src: "y = if close > open\n    1\nelse if close < open\n    -1\nelse\n    0\nplot(y)",
        want: &[&[0.0, 1.0, -1.0, 1.0, 1.0, -1.0, 1.0, 1.0]],
    },
    Case {
        name: "if without else gives na",
        src: "z = if close > 15\n    close\nplot(z)",
        want: &[&[NA, NA, NA, NA, NA, NA, 16.0, 18.0]],
    },
    Case {
        name: "switch with a subject and a default",
        src: "s = switch bar_index % 3\n    0 => 10\n    1 => 20\n    => 30\nplot(s)",
        want: &[&[10.0, 20.0, 30.0, 10.0, 20.0, 30.0, 10.0, 20.0]],
    },
    Case {
        name: "switch without a subject",
        src: "s = switch\n    close > 15 => 2\n    close > 12 => 1\n    => 0\nplot(s)",
        want: &[&[0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 2.0, 2.0]],
    },
    Case {
        name: "ternary",
        src: "plot(close > open ? high : low)",
        want: &[&[9.0, 13.0, 10.0, 14.0, 16.0, 13.0, 17.0, 19.0]],
    },
    Case {
        name: "nested ternary is right-associative",
        src: "plot(close > 15 ? 2 : close > 12 ? 1 : 0)",
        want: &[&[0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 2.0, 2.0]],
    },
    Case {
        name: "compound assignment operators",
        src: "x = 10.0\nx += 2\nx -= 1\nx *= 3\nx /= 11\nplot(x)\ny = 17\ny %= 5\nplot(y)",
        want: &[
            &[3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0],
            &[2.0, 2.0, 2.0, 2.0, 2.0, 2.0, 2.0, 2.0],
        ],
    },
    Case {
        name: "division by zero is na",
        src: "plot(close / (bar_index - bar_index))",
        want: &[&[NA, NA, NA, NA, NA, NA, NA, NA]],
    },
    Case {
        name: "na propagates through arithmetic",
        src: "plot(close + close[1])",
        want: &[&[NA, 22.0, 23.0, 24.0, 28.0, 29.0, 30.0, 34.0]],
    },
];

/// Loops, as statements and as values.
const LOOPS: &[Case] = &[
    Case {
        name: "for counts up",
        src: "s = 0\nfor i = 1 to 4\n    s += i\nplot(s)",
        want: &[&[10.0, 10.0, 10.0, 10.0, 10.0, 10.0, 10.0, 10.0]],
    },
    Case {
        name: "for counts down with a step",
        src: "s = 0\nfor i = 10 to 0 by 5\n    s += i\nplot(s)",
        want: &[&[15.0, 15.0, 15.0, 15.0, 15.0, 15.0, 15.0, 15.0]],
    },
    Case {
        name: "for with a series bound",
        src: "s = 0\nfor i = 0 to bar_index\n    s += 1\nplot(s)",
        want: &[&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]],
    },
    Case {
        name: "for-in over an array",
        src: "a = array.from(1, 2, 3)\ns = 0\nfor x in a\n    s += x\nplot(s)",
        want: &[&[6.0, 6.0, 6.0, 6.0, 6.0, 6.0, 6.0, 6.0]],
    },
    Case {
        name: "for-in with index and value",
        src: "a = array.from(1, 2, 3)\ns = 0\nfor [i, x] in a\n    s += i * x\nplot(s)",
        want: &[&[8.0, 8.0, 8.0, 8.0, 8.0, 8.0, 8.0, 8.0]],
    },
    Case {
        name: "for-in over a map",
        src: "m = map.new<string, int>()\nm.put(\"a\", 1)\nm.put(\"b\", 2)\ns = 0\nfor [k, v] in m\n    s += v * (k == \"b\" ? 10 : 1)\nplot(s)",
        want: &[&[21.0, 21.0, 21.0, 21.0, 21.0, 21.0, 21.0, 21.0]],
    },
    Case {
        name: "while",
        src: "n = bar_index\nc = 0\nwhile n > 0\n    n -= 2\n    c += 1\nplot(c)",
        want: &[&[0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0]],
    },
    Case {
        name: "break and continue",
        src: "s = 0\nfor i = 0 to 10\n    if i % 2 == 0\n        continue\n    if i > 7\n        break\n    s += i\nplot(s)",
        want: &[&[16.0, 16.0, 16.0, 16.0, 16.0, 16.0, 16.0, 16.0]],
    },
    Case {
        name: "while with break",
        src: "i = 0\nwhile true\n    i += 1\n    if i >= 3\n        break\nplot(i)",
        want: &[&[3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0]],
    },
    Case {
        name: "for loop as a value is its last iteration",
        src: "v = for i = 1 to 3\n    i * 2\nplot(v)",
        want: &[&[6.0, 6.0, 6.0, 6.0, 6.0, 6.0, 6.0, 6.0]],
    },
    Case {
        name: "while loop as a value",
        src: "k = 0\nv = while k < 4\n    k += 1\n    k * 10\nplot(v)",
        want: &[&[40.0, 40.0, 40.0, 40.0, 40.0, 40.0, 40.0, 40.0]],
    },
    Case {
        name: "a loop that reads history",
        src: "s = 0.0\nfor i = 0 to 2\n    s += nz(close[i])\nplot(s)",
        want: &[&[10.0, 22.0, 33.0, 36.0, 39.0, 42.0, 45.0, 48.0]],
    },
];

/// Functions, tuples, methods and per-call-site state.
const FUNCTIONS: &[Case] = &[
    Case {
        name: "single-line and multi-line functions",
        src: "sq(x) => x * x\nhyp(a, b) =>\n    s = sq(a) + sq(b)\n    math.sqrt(s)\nplot(hyp(3, 4))",
        want: &[&[5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0]],
    },
    Case {
        name: "default and named arguments",
        src: "f(x, k = 2) => x * k\nplot(f(3))\nplot(f(3, k = 5))",
        want: &[
            &[6.0, 6.0, 6.0, 6.0, 6.0, 6.0, 6.0, 6.0],
            &[15.0, 15.0, 15.0, 15.0, 15.0, 15.0, 15.0, 15.0],
        ],
    },
    Case {
        name: "tuple from a function",
        src: "f(x) => [x, x * 2]\n[a, b] = f(close)\nplot(a + b)",
        want: &[&[30.0, 36.0, 33.0, 39.0, 45.0, 42.0, 48.0, 54.0]],
    },
    Case {
        name: "tuple from an if expression",
        src: "[p, q] = if close > open\n    [1, 2]\nelse\n    [3, 4]\nplot(p * 10 + q)",
        want: &[&[34.0, 12.0, 34.0, 12.0, 12.0, 34.0, 12.0, 12.0]],
    },
    Case {
        name: "tuple discard",
        src: "f() => [1, 2, 3]\n[_, b, _] = f()\nplot(b)",
        want: &[&[2.0, 2.0, 2.0, 2.0, 2.0, 2.0, 2.0, 2.0]],
    },
    Case {
        name: "each call site keeps its own state",
        src: "cnt() =>\n    var n = 0\n    n += 1\n    n\na = cnt()\nb = cnt() + cnt()\nplot(a)\nplot(b)",
        want: &[
            &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0],
            &[2.0, 4.0, 6.0, 8.0, 10.0, 12.0, 14.0, 16.0],
        ],
    },
    Case {
        name: "a call site only advances on bars where it runs",
        src: "cnt() =>\n    var n = 0\n    n += 1\n    n\nc = 0\nif bar_index % 2 == 0\n    c := cnt()\nplot(c)",
        want: &[&[1.0, 0.0, 2.0, 0.0, 3.0, 0.0, 4.0, 0.0]],
    },
    Case {
        name: "a ta call inside a function keeps per-call-site history",
        src: "d(src) => ta.change(src)\nplot(d(close))\nplot(d(open))",
        want: &[
            &[NA, 2.0, -1.0, 2.0, 2.0, -1.0, 2.0, 2.0],
            &[NA, 0.0, 2.0, -1.0, 2.0, 2.0, -1.0, 2.0],
        ],
    },
    Case {
        name: "history of a local variable inside a function",
        src: "prev(x) =>\n    y = x * 2\n    y[1]\nplot(prev(close))",
        want: &[&[NA, 20.0, 24.0, 22.0, 26.0, 30.0, 28.0, 32.0]],
    },
    Case {
        name: "user method on a built-in type",
        src: "method twice(float this) => this * 2\nplot(close.twice())",
        want: &[&[20.0, 24.0, 22.0, 26.0, 30.0, 28.0, 32.0, 36.0]],
    },
    Case {
        name: "built-in methods on arrays",
        src: "a = array.new_float()\na.push(close)\na.push(high)\nplot(a.sum())\nplot(a.size())",
        want: &[
            &[21.0, 25.0, 24.0, 27.0, 31.0, 30.0, 33.0, 37.0],
            &[2.0, 2.0, 2.0, 2.0, 2.0, 2.0, 2.0, 2.0],
        ],
    },
];

/// User-defined types and enums.
const TYPES: &[Case] = &[
    Case {
        name: "new, copy and field defaults",
        src: "type Pt\n    float x = 1.0\n    int n\np = Pt.new(close)\nq = p.copy()\nq.x += 1\nd = Pt.new()\nplot(p.x)\nplot(q.x)\nplot(na(p.n) ? 1 : 0)\nplot(d.x)",
        want: &[
            &[10.0, 12.0, 11.0, 13.0, 15.0, 14.0, 16.0, 18.0],
            &[11.0, 13.0, 12.0, 14.0, 16.0, 15.0, 17.0, 19.0],
            &[1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0],
            &[1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0],
        ],
    },
    Case {
        name: "a var object keeps field changes across bars",
        src: "type Acc\n    float sum\n    int n\nvar acc = Acc.new(0.0, 0)\nacc.sum += close\nacc.n += 1\nplot(acc.sum)\nplot(acc.n)",
        want: &[
            &[10.0, 22.0, 33.0, 46.0, 61.0, 75.0, 91.0, 109.0],
            &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0],
        ],
    },
    Case {
        name: "named arguments to new and a method on the type",
        src: "type Pt\n    float x\n    float y\nmethod area(Pt this, float k) => this.x * this.y * k\np = Pt.new(y = 2.0, x = close)\nplot(p.area(0.5))",
        want: &[&[10.0, 12.0, 11.0, 13.0, 15.0, 14.0, 16.0, 18.0]],
    },
    Case {
        name: "nested objects and compound field assignment",
        src: "type In\n    float v\ntype Out\n    In inner\no = Out.new(In.new(close))\no.inner.v += 100\nplot(o.inner.v)",
        want: &[&[110.0, 112.0, 111.0, 113.0, 115.0, 114.0, 116.0, 118.0]],
    },
    Case {
        name: "copy is shallow",
        src: "type In\n    float v\ntype Out\n    In inner\no = Out.new(In.new(1.0))\nc = o.copy()\nc.inner.v := 5\nplot(o.inner.v)",
        want: &[&[5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0]],
    },
    Case {
        name: "an array of objects",
        src: "type Pt\n    float x\nvar pts = array.new<Pt>()\npts.push(Pt.new(close))\ns = 0.0\nfor p in pts\n    s += p.x\nplot(s)",
        want: &[&[10.0, 22.0, 33.0, 46.0, 61.0, 75.0, 91.0, 109.0]],
    },
    Case {
        name: "enum members compare and print their titles",
        src: "enum Side\n    up = \"Up\"\n    down = \"Down\"\ns = close > open ? Side.up : Side.down\nplot(s == Side.up ? 1 : 0)\nplot(str.length(str.tostring(Side.down)))",
        want: &[
            &[0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 1.0],
            &[4.0, 4.0, 4.0, 4.0, 4.0, 4.0, 4.0, 4.0],
        ],
    },
    Case {
        name: "enum in a switch",
        src: "enum Mode\n    a\n    b\n    c\nm = bar_index % 3 == 0 ? Mode.a : bar_index % 3 == 1 ? Mode.b : Mode.c\nv = switch m\n    Mode.a => 1\n    Mode.b => 2\n    Mode.c => 3\nplot(v)",
        want: &[&[1.0, 2.0, 3.0, 1.0, 2.0, 3.0, 1.0, 2.0]],
    },
];

/// Arrays, maps and matrices.
const COLLECTIONS: &[Case] = &[
    Case {
        name: "a var array as a rolling window",
        src: "var w = array.new_float()\nw.push(close)\nif w.size() > 3\n    w.shift()\nplot(w.avg())",
        want: &[&[10.0, 11.0, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0]],
    },
    Case {
        name: "array queries",
        src: "a = array.from(5.0, 1.0, 4.0, 2.0)\nplot(a.max())\nplot(a.min())\nplot(a.indexof(4.0))\nplot(a.get(-1))\nplot(a.median())\nplot(a.includes(3.0) ? 1 : 0)",
        want: &[
            &[5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0],
            &[1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0],
            &[2.0, 2.0, 2.0, 2.0, 2.0, 2.0, 2.0, 2.0],
            &[2.0, 2.0, 2.0, 2.0, 2.0, 2.0, 2.0, 2.0],
            &[3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0],
            &[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        ],
    },
    Case {
        name: "array edits: sort, insert, remove, reverse, slice",
        src: "a = array.from(3, 1, 2)\na.sort()\na.insert(0, 9)\na.remove(1)\na.reverse()\ns = a.slice(0, 2)\nplot(a.get(0) * 100 + a.get(1) * 10 + a.get(2))\nplot(s.size())\nplot(array.sum(s))",
        want: &[
            &[329.0, 329.0, 329.0, 329.0, 329.0, 329.0, 329.0, 329.0],
            &[2.0, 2.0, 2.0, 2.0, 2.0, 2.0, 2.0, 2.0],
            &[5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0],
        ],
    },
    Case {
        name: "array join, new with a size and fill",
        src: "a = array.new_int(3, 7)\nplot(a.sum())\nplot(str.length(array.join(array.from(\"a\", \"b\", \"c\"), \"-\")))",
        want: &[
            &[21.0, 21.0, 21.0, 21.0, 21.0, 21.0, 21.0, 21.0],
            &[5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0],
        ],
    },
    Case {
        name: "map put, get, contains, remove, values",
        src: "m = map.new<string, float>()\nm.put(\"a\", 1)\nm.put(\"b\", 2)\nm.put(\"a\", 5)\nplot(m.size())\nplot(m.get(\"a\"))\nplot(m.contains(\"c\") ? 1 : 0)\nplot(array.sum(m.values()))\nm.remove(\"a\")\nplot(m.size())",
        want: &[
            &[2.0, 2.0, 2.0, 2.0, 2.0, 2.0, 2.0, 2.0],
            &[5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0],
            &[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            &[7.0, 7.0, 7.0, 7.0, 7.0, 7.0, 7.0, 7.0],
            &[1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0],
        ],
    },
    Case {
        name: "a var map counts across bars",
        src: "var m = map.new<string, int>()\nk = close > open ? \"up\" : \"down\"\nm.put(k, nz(m.get(k)) + 1)\nplot(nz(m.get(\"up\")))",
        want: &[&[0.0, 1.0, 1.0, 2.0, 3.0, 3.0, 4.0, 5.0]],
    },
    Case {
        name: "matrix arithmetic",
        src: "m = matrix.new<float>(2, 2, 0)\nm.set(0, 0, 1)\nm.set(0, 1, 2)\nm.set(1, 0, 3)\nm.set(1, 1, 4)\nplot(m.det())\nplot(m.trace())\nplot(m.mult(m).get(1, 1))\nplot(m.rows() * 10 + m.columns())\nplot(m.transpose().get(0, 1))",
        want: &[
            &[-2.0, -2.0, -2.0, -2.0, -2.0, -2.0, -2.0, -2.0],
            &[5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0],
            &[22.0, 22.0, 22.0, 22.0, 22.0, 22.0, 22.0, 22.0],
            &[22.0, 22.0, 22.0, 22.0, 22.0, 22.0, 22.0, 22.0],
            &[3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0],
        ],
    },
    Case {
        name: "matrix rows and for-in over a matrix",
        src: "m = matrix.new<int>(2, 3, 1)\nm.add_row(2, array.from(5, 5, 5))\ns = 0\nfor row in m\n    s += row.sum()\nplot(s)\nplot(m.elements_count())",
        want: &[
            &[21.0, 21.0, 21.0, 21.0, 21.0, 21.0, 21.0, 21.0],
            &[9.0, 9.0, 9.0, 9.0, 9.0, 9.0, 9.0, 9.0],
        ],
    },
];

/// Strings, math, colours and `na` handling.
const VALUES: &[Case] = &[
    Case {
        name: "str functions",
        src: "b(x) => x ? 1 : 0\nplot(str.length(\"hello\"))\nplot(str.pos(\"abcabc\", \"c\"))\nplot(str.length(str.substring(\"abcdef\", 1, 3)))\nplot(str.tonumber(\"3.5\"))\nplot(b(str.replace_all(\"a-b-c\", \"-\", \"\") == \"abc\"))\nplot(str.split(\"a,b,c\", \",\").size())\nplot(b(str.format(\"{0} and {1}\", 1, 2) == \"1 and 2\"))\nplot(b(str.tostring(3.14159, \"#.##\") == \"3.14\"))\nplot(b(str.repeat(\"ab\", 3) == \"ababab\"))\nplot(b(str.startswith(\"pine\", \"pi\") and str.endswith(\"pine\", \"ne\")))\nplot(b(str.trim(\"  x \") == \"x\"))\nplot(b(str.match(\"abc123\", \"[0-9]+\") == \"123\"))\nplot(b(str.upper(\"aB\") == \"AB\" and str.lower(\"aB\") == \"ab\"))\nplot(b(str.contains(\"haystack\", \"st\")))\nplot(b(str.replace(\"aaa\", \"a\", \"b\", 1) == \"aba\"))",
        want: &[
            &[5.0; 8], &[2.0; 8], &[2.0; 8], &[3.5; 8], &[1.0; 8], &[3.0; 8], &[1.0; 8], &[1.0; 8],
            &[1.0; 8], &[1.0; 8], &[1.0; 8], &[1.0; 8], &[1.0; 8], &[1.0; 8], &[1.0; 8],
        ],
    },
    Case {
        name: "str.tostring of numbers and concatenation",
        src: "b(x) => x ? 1 : 0\nplot(b(str.tostring(close) + \"!\" == \"10!\"))\nplot(b(str.tostring(12) == \"12\"))\nplot(b(str.tostring(true) == \"true\"))",
        want: &[
            &[1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            &[1.0; 8],
            &[1.0; 8],
        ],
    },
    Case {
        name: "math functions",
        src: "plot(math.abs(-3))\nplot(math.max(1, 5, 3))\nplot(math.min(4, 2, 8))\nplot(math.round(2.5))\nplot(math.round(1.23456, 2))\nplot(math.pow(2, 10))\nplot(math.sqrt(16))\nplot(math.sign(-2))\nplot(math.floor(-1.5))\nplot(math.ceil(1.2))\nplot(math.log(math.e))\nplot(math.log10(1000))\nplot(math.avg(1, 2, 3, 4))\nplot(math.todegrees(math.pi))\nplot(math.round_to_mintick(1.23456))\nplot(math.exp(0))",
        want: &[
            &[3.0; 8],
            &[5.0; 8],
            &[2.0; 8],
            &[3.0; 8],
            &[1.23; 8],
            &[1024.0; 8],
            &[4.0; 8],
            &[-1.0; 8],
            &[-2.0; 8],
            &[2.0; 8],
            &[1.0; 8],
            &[3.0; 8],
            &[2.5; 8],
            &[180.0; 8],
            &[1.23; 8],
            &[1.0; 8],
        ],
    },
    Case {
        name: "math.sum is a rolling sum",
        src: "plot(math.sum(close, 3))",
        want: &[&[NA, NA, 33.0, 36.0, 39.0, 42.0, 45.0, 48.0]],
    },
    Case {
        name: "math.max with na is na",
        src: "plot(math.max(close, close[1]))",
        want: &[&[NA, 12.0, 12.0, 13.0, 15.0, 15.0, 16.0, 18.0]],
    },
    Case {
        name: "colour components",
        src: "c = color.rgb(10, 20, 30, 40)\nplot(color.r(c))\nplot(color.g(c))\nplot(color.b(c))\nplot(color.t(c))\nplot(color.t(color.new(color.red, 70)))\ng = color.from_gradient(50, 0, 100, color.rgb(0, 0, 0), color.rgb(200, 100, 0))\nplot(color.r(g))\nplot(color.g(g))",
        want: &[
            &[10.0; 8],
            &[20.0; 8],
            &[30.0; 8],
            &[40.0; 8],
            &[70.0; 8],
            &[100.0; 8],
            &[50.0; 8],
        ],
    },
    Case {
        name: "na, nz and fixnan",
        src: "x = bar_index % 3 == 0 ? na : close\nplot(nz(x))\nplot(nz(x, -1))\nplot(fixnan(x))\nplot(na(x) ? 1 : 0)",
        want: &[
            &[0.0, 12.0, 11.0, 0.0, 15.0, 14.0, 0.0, 18.0],
            &[-1.0, 12.0, 11.0, -1.0, 15.0, 14.0, -1.0, 18.0],
            &[NA, 12.0, 11.0, 11.0, 15.0, 14.0, 14.0, 18.0],
            &[1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0],
        ],
    },
    Case {
        name: "na compares unequal and casts",
        src: "x = float(na)\nplot(x == x ? 1 : 0)\nplot(int(3.9))\nplot(float(7) / 2)",
        want: &[&[0.0; 8], &[3.0; 8], &[3.5; 8]],
    },
];

/// The differences between v5 and v6.
const VERSIONS: &[Case] = &[
    Case {
        name: "v6 constant int division gives a fraction",
        src: "//@version=6\nindicator(\"v6\")\nplot(7 / 2)",
        want: &[&[3.5; 8]],
    },
    Case {
        name: "v5 constant int division truncates",
        src: "//@version=5\nindicator(\"v5\")\nplot(7 / 2)",
        want: &[&[3.0; 8]],
    },
    Case {
        name: "v6 and/or are lazy",
        src: "//@version=6\nindicator(\"v6\")\nvar calls = array.new_int()\ng() =>\n    calls.push(1)\n    true\nx = false and g()\ny = true or g()\nplot(calls.size())",
        want: &[&[0.0; 8]],
    },
    Case {
        name: "v5 and/or evaluate both sides",
        src: "//@version=5\nindicator(\"v5\")\nvar calls = array.new_int()\ng() =>\n    calls.push(1)\n    true\nx = false and g()\ny = true or g()\nplot(calls.size())",
        want: &[&[2.0, 4.0, 6.0, 8.0, 10.0, 12.0, 14.0, 16.0]],
    },
    Case {
        name: "v6 negative array indexes count from the end",
        src: "a = array.from(1, 2, 3)\nplot(a.get(-2))",
        want: &[&[2.0; 8]],
    },
];

/// Checks variables, history references and conditional expressions.
#[test]
fn core_language() {
    run_cases(CORE);
}

/// Checks loops as statements and as values.
#[test]
fn loops() {
    run_cases(LOOPS);
}

/// Checks user functions, tuples, methods and per-call-site state.
#[test]
fn functions_and_methods() {
    run_cases(FUNCTIONS);
}

/// Checks user-defined types and enums.
#[test]
fn types_and_enums() {
    run_cases(TYPES);
}

/// Checks arrays, maps and matrices.
#[test]
fn collections() {
    run_cases(COLLECTIONS);
}

/// Checks strings, math, colours and `na` handling.
#[test]
fn values() {
    run_cases(VALUES);
}

/// Checks the v5 and v6 differences.
#[test]
fn versions() {
    run_cases(VERSIONS);
}

/// The script of [`inputs_reach_meta`]: one input of every kind.
const INPUTS: &str = r#"//@version=6
indicator("Inputs demo", shorttitle = "ID", overlay = true)
enum Mode
    fast = "Fast"
    slow = "Slow"
i1 = input.int(14, "Length", minval = 1, maxval = 200, step = 1, group = "Main", tooltip = "Bars", inline = "a")
f1 = input.float(2.5, "Mult", minval = 0.5, maxval = 10, step = 0.5, group = "Main", inline = "a")
b1 = input.bool(true, "Show", confirm = true)
s1 = input.source(hlc3, "Source")
t1 = input.string("B", "Choice", options = ["A", "B", "C"], display = display.none)
nm = input.string("abc", "Name")
tx = input.text_area("hello", "Notes")
tf = input.timeframe("60", "Timeframe")
se = input.session("0930-1600", "Session")
tm = input.time(timestamp("2024-01-01T00:00:00"), "Start")
pr = input.price(100.5, "Level")
co = input.color(color.red, "Colour")
sy = input.symbol("DEMO:OTHER", "Symbol")
en = input.enum(Mode.slow, "Mode")
leg = input(10, "Legacy")
act = input.int(3, "Active", active = b1)
plot(i1 + f1 + leg + act, "Sum")
plot(s1, "Src")
plot(en == Mode.slow ? 1 : 0, "Slow")
plot(t1 == "B" ? 1 : 0, "Is B")
"#;

/// Checks that every `input.*` kind reaches the declaration with its
/// default, limits, group, row, tooltip and confirmation flag, and that
/// input values reach the script.
#[test]
fn inputs_reach_meta() {
    let script = compile(INPUTS);
    let meta = script.meta();
    assert_eq!(meta.name, "Inputs demo");
    assert_eq!(meta.short, "ID");
    let ids: Vec<&str> = meta.inputs.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "length",
            "mult",
            "show",
            "source",
            "choice",
            "name",
            "notes",
            "timeframe",
            "session",
            "start",
            "level",
            "colour",
            "symbol",
            "mode",
            "legacy",
            "active"
        ]
    );
    let input = |id: &str| meta.input(id).unwrap_or_else(|| panic!("no input {id}"));
    let length = input("length");
    assert_eq!(length.title, "Length");
    assert_eq!(
        length.kind,
        InputKind::Int {
            min: 1,
            max: 200,
            step: 1
        }
    );
    assert_eq!(length.default, Value::Int(14));
    assert_eq!(length.group.as_deref(), Some("Main"));
    assert_eq!(length.presentation.tooltip.as_deref(), Some("Bars"));
    assert_eq!(length.presentation.inline.as_deref(), Some("a"));
    assert!(length.shows_on(InputSurface::StatusLine));
    let mult = input("mult");
    assert_eq!(
        mult.kind,
        InputKind::Float {
            min: 0.5,
            max: 10.0,
            step: 0.5
        }
    );
    assert_eq!(mult.presentation.inline.as_deref(), Some("a"));
    let show = input("show");
    assert_eq!(show.kind, InputKind::Bool);
    assert!(show.presentation.confirm);
    assert!(!show.shows_on(InputSurface::StatusLine));
    assert_eq!(input("source").kind, InputKind::Source);
    assert_eq!(input("source").default, Value::Text("hlc3".into()));
    let choice = input("choice");
    assert_eq!(
        choice.kind,
        InputKind::Choice {
            options: vec!["A".into(), "B".into(), "C".into()]
        }
    );
    assert!(!choice.shows_on(InputSurface::StatusLine));
    assert!(!choice.shows_on(InputSurface::DataWindow));
    assert_eq!(input("name").kind, InputKind::Text);
    assert_eq!(input("notes").kind, InputKind::TextArea);
    assert!(matches!(
        input("timeframe").kind,
        InputKind::Timeframe { options: None, .. }
    ));
    assert_eq!(input("timeframe").default, Value::Text("60".into()));
    assert_eq!(input("session").kind, InputKind::Session { options: None });
    let start = input("start");
    assert_eq!(start.kind, InputKind::Time);
    let Value::Text(start_text) = &start.default else {
        panic!("input.time default is not text: {:?}", start.default);
    };
    assert_eq!(
        joseph_pine::parse_input_time(start_text, &jiff::tz::TimeZone::UTC),
        Some(T0)
    );
    assert!(matches!(input("level").kind, InputKind::Price { .. }));
    assert_eq!(input("level").default, Value::Float(100.5));
    assert_eq!(input("colour").kind, InputKind::Color);
    assert_eq!(input("colour").default, Value::Text("#F23645FF".into()));
    assert_eq!(input("symbol").kind, InputKind::Symbol);
    assert_eq!(
        input("mode").kind,
        InputKind::Choice {
            options: vec!["Fast".into(), "Slow".into()]
        }
    );
    assert_eq!(input("mode").default, Value::Text("Slow".into()));
    assert_eq!(input("legacy").default, Value::Int(10));
    assert!(input("active").presentation.has_active_rule);

    // The values reach the script; overrides replace the defaults.
    let bars = closes();
    let out = script.study(&Inputs::default()).run(&bars, h1());
    assert_eq!(out.plots[0], vec![29.5; 8]);
    let hlc3: Vec<f64> = bars
        .iter()
        .map(|b| (b.high + b.low + b.close) / 3.0)
        .collect();
    assert_series("source", &out.plots[1], &hlc3, 1e-12);
    assert_eq!(out.plots[2], vec![1.0; 8]);
    let mut inputs = Inputs::default();
    inputs.set("length", Value::Int(20));
    inputs.set("source", Value::Text("close".into()));
    inputs.set("mode", Value::Text("Fast".into()));
    inputs.set("choice", Value::Text("C".into()));
    let out = script.study(&inputs).run(&bars, h1());
    assert_eq!(out.plots[0], vec![35.5; 8]);
    let close: Vec<f64> = bars.iter().map(|b| b.close).collect();
    assert_series("source", &out.plots[1], &close, 0.0);
    assert_eq!(out.plots[2], vec![0.0; 8]);
    assert_eq!(out.plots[3], vec![0.0; 8]);
}

/// The script of [`plots_reach_meta_and_output`]: every kind of output.
const PLOTS: &str = r#"//@version=6
indicator("Plots demo", overlay = true)
p1 = plot(close, "Close", color = close > open ? color.green : color.red, linewidth = 2, style = plot.style_stepline)
p2 = plot(open, "Open", color = color.blue)
plotshape(close > open, "Up", shape.triangleup, location.belowbar, color.green, text = "U")
plotchar(close < open, "Down", "x", location.abovebar, color.red)
plotarrow(close - open, "Arrow")
plotcandle(open, high, low, close, "Candle", color = color.orange)
plotbar(open, high, low, close, "Bar")
h1 = hline(10, "Ten", color = color.gray, linestyle = hline.style_dotted, linewidth = 2)
h2 = hline(20, "Twenty")
fill(p1, p2, color = color.new(color.blue, 90), title = "Band")
fill(h1, h2, color = color.new(color.red, 80), title = "Zone")
bgcolor(bar_index % 2 == 0 ? color.new(color.yellow, 50) : na, title = "Bg")
barcolor(close > open ? color.lime : na, title = "Bars")
plot(close * 2, "Raw", color = color.rgb(bar_index, 2, 3))
"#;

/// Checks plots, shapes, candles, levels, fills and colours in the
/// declaration and in the per-bar output.
#[test]
fn plots_reach_meta_and_output() {
    let script = compile(PLOTS);
    let meta = script.meta();
    let plots: Vec<(&str, PlotStyle)> = meta
        .plots
        .iter()
        .map(|p| (p.title.as_str(), p.style))
        .collect();
    assert_eq!(
        plots,
        [
            ("Close", PlotStyle::StepLine),
            ("Open", PlotStyle::Line),
            ("Up", PlotStyle::Shape),
            ("Down", PlotStyle::Shape),
            ("Arrow up", PlotStyle::Shape),
            ("Arrow down", PlotStyle::Shape),
            ("Candle", PlotStyle::Candle),
            ("Candle high", PlotStyle::Hidden),
            ("Candle low", PlotStyle::Hidden),
            ("Candle close", PlotStyle::Hidden),
            ("Bar", PlotStyle::OhlcBar),
            ("Bar high", PlotStyle::Hidden),
            ("Bar low", PlotStyle::Hidden),
            ("Bar close", PlotStyle::Hidden),
            ("Bg", PlotStyle::Background),
            ("Bars", PlotStyle::BarColor),
            ("Raw", PlotStyle::Line),
        ]
    );
    // v6 colours: green #4CAF50, red #F23645, blue #2196F3, gray #787B86.
    let close_plot = &meta.plots[0];
    assert_eq!(close_plot.width, 2);
    let palette: Vec<u32> = close_plot.colors.iter().map(|c| c.1).collect();
    assert_eq!(palette, [0x4CAF_50FF, 0xF236_45FF]);
    assert_eq!(meta.plots[1].colors[0].1, 0x2196_F3FF);
    let up = meta.plots[2].shape.as_ref().expect("plotshape marker");
    assert_eq!(up.text, "U");
    assert_eq!(meta.hlines.len(), 2);
    assert_eq!(meta.hlines[0].title, "Ten");
    assert_eq!(meta.hlines[0].value, 10.0);
    assert_eq!(meta.hlines[0].color, 0x787B_86FF);
    assert_eq!(meta.hlines[0].width, 2);
    assert_eq!(meta.hlines[0].style, LineStyle::Dotted);
    assert_eq!(meta.fills.len(), 2);
    assert_eq!(meta.fills[0].title, "Band");
    assert_eq!(meta.fills[0].between, FillBetween::Plots(0, 1));
    assert_eq!(meta.fills[0].colors[0].1, 0x2196_F31A);
    assert_eq!(meta.fills[1].between, FillBetween::HLines(0, 1));

    let bars = closes();
    let out = script.study(&Inputs::default()).run(&bars, h1());
    let close: Vec<f64> = bars.iter().map(|b| b.close).collect();
    let open: Vec<f64> = bars.iter().map(|b| b.open).collect();
    let highs: Vec<f64> = bars.iter().map(|b| b.high).collect();
    let lows: Vec<f64> = bars.iter().map(|b| b.low).collect();
    assert_series("close", &out.plots[0], &close, 0.0);
    assert_series("open", &out.plots[1], &open, 0.0);
    // Palette index per bar: green (0) on up bars, red (1) otherwise.
    assert_eq!(out.colors[0], [1, 0, 1, 0, 0, 1, 0, 0]);
    assert_eq!(out.plots[2], [0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 1.0]);
    assert_eq!(out.plots[3], [0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    assert_series("candle open", &out.plots[6], &open, 0.0);
    assert_series("candle high", &out.plots[7], &highs, 0.0);
    assert_series("candle low", &out.plots[8], &lows, 0.0);
    assert_series("candle close", &out.plots[9], &close, 0.0);
    assert_series("bar close", &out.plots[13], &close, 0.0);
    // bgcolor and barcolor: na where the script gives no colour.
    let bg: Vec<bool> = out.plots[14].iter().map(|v| v.is_nan()).collect();
    assert_eq!(bg, [false, true, false, true, false, true, false, true]);
    let bar_colours: Vec<bool> = out.plots[15].iter().map(|v| v.is_nan()).collect();
    assert_eq!(
        bar_colours,
        [true, false, true, false, false, true, false, false]
    );
    // A colour known only at run time is written raw.
    let raw: Vec<u32> = (0..8u32).map(|i| (i << 24) | 0x0002_03FF).collect();
    assert_eq!(out.raw[16], raw);
}

/// Checks labels, lines, boxes, tables, polylines, line fills and
/// `chart.point` coordinates, and the label count limit.
#[test]
fn drawings() {
    let src = r#"//@version=6
indicator("Drawings demo", overlay = true, max_labels_count = 3)
label.new(bar_index, high, str.tostring(close), style = label.style_label_down, color = color.blue, textcolor = color.white, size = size.small, tooltip = "tip")
if barstate.islast
    l1 = line.new(0, 1.0, bar_index, close, color = color.red, width = 2, style = line.style_dashed, extend = extend.right)
    l2 = line.new(chart.point.from_index(0, 0.5), chart.point.from_index(bar_index, low))
    linefill.new(l1, l2, color.new(color.green, 80))
    box.new(1, 5.0, 3, 2.0, border_color = color.purple, bgcolor = color.new(color.purple, 90), text = "B")
    t = table.new(position.top_right, 2, 2, bgcolor = color.black)
    table.cell(t, 0, 0, "A", text_color = color.white)
    table.cell(t, 1, 1, str.tostring(bar_index))
    pts = array.from(chart.point.from_index(0, 1.0), chart.point.from_index(2, 3.0), chart.point.from_index(4, 2.0))
    polyline.new(pts, closed = true, line_color = color.orange)
    label.new(chart.point.from_time(time, close), "time", xloc = xloc.bar_time)
"#;
    let script = compile(src);
    let bars = closes();
    let mut instance = script.instance(&Inputs::default());
    instance.recompute(&bars, h1(), false);
    assert!(instance.error().is_none(), "{:?}", instance.error());
    let d = instance.drawings().expect("drawings");
    // Three labels at most: the per-bar labels of bars 6 and 7, then the
    // time label; the older ones were deleted.
    let labels: Vec<(i64, f64, &str)> = d.labels.iter().map(|l| (l.x, l.y, &*l.text)).collect();
    assert_eq!(
        labels,
        [
            (6, 17.0, "16"),
            (7, 19.0, "18"),
            (T0 + 7 * HOUR, 18.0, "time")
        ]
    );
    assert_eq!(&*d.labels[0].style, "label_down");
    assert_eq!(&*d.labels[0].size, "small");
    assert_eq!(&*d.labels[0].tooltip, "tip");
    assert_eq!(d.labels[0].textcolor, 0xFFFF_FFFF);
    assert_eq!(d.labels[2].xloc, XLoc::BarTime);
    assert_eq!(d.lines.len(), 2);
    let l1 = &d.lines[0];
    assert_eq!((l1.x1, l1.y1, l1.x2, l1.y2), (0, 1.0, 7, 18.0));
    assert_eq!(
        (&*l1.extend, &*l1.style, l1.width),
        ("right", "dashed", 2.0)
    );
    assert_eq!(l1.color, 0xF236_45FF);
    let l2 = &d.lines[1];
    assert_eq!((l2.x1, l2.y1, l2.x2, l2.y2), (0, 0.5, 7, 15.0));
    assert_eq!(d.linefills.len(), 1);
    assert_eq!(d.linefills[0].a.id, l1.id);
    assert_eq!(d.linefills[0].b.id, l2.id);
    assert_eq!(d.boxes.len(), 1);
    let b = &d.boxes[0];
    assert_eq!((b.left, b.top, b.right, b.bottom), (1, 5.0, 3, 2.0));
    assert_eq!(&*b.text, "B");
    assert_eq!(d.tables.len(), 1);
    let t = &d.tables[0];
    assert_eq!((t.columns, t.rows, &*t.position), (2, 2, "top_right"));
    assert_eq!(&*t.cells[0].text, "A");
    assert_eq!(&*t.cells[3].text, "7");
    assert_eq!(d.polylines.len(), 1);
    assert_eq!(d.polylines[0].points, [(0, 1.0), (2, 3.0), (4, 2.0)]);
    assert!(d.polylines[0].closed);
}

/// Checks `time`, `time_close`, `timestamp`, calendar fields,
/// `timeframe.*`, `barstate.*` and `time(tf, session)` on bars that cross
/// midnight UTC.
#[test]
fn time_and_timeframe() {
    let src = r#"//@version=6
indicator("Time demo")
plot(time)
plot(time_close)
plot(timestamp(2024, 1, 2, 3, 4, 5))
plot(timestamp("UTC", 2024, 1, 1, 0, 0))
plot(year * 10000 + month * 100 + dayofmonth)
plot(hour * 100 + minute)
plot(dayofweek)
plot(timeframe.multiplier)
plot(timeframe.isintraday ? 1 : 0)
plot(timeframe.in_seconds())
plot(timeframe.period == "60" ? 1 : 0)
plot(timeframe.change("D") ? 1 : 0)
plot(na(time("60", "0000-0300")) ? 0 : 1)
plot(barstate.isfirst ? 1 : 0)
plot(barstate.islast ? 1 : 0)
plot(barstate.isconfirmed and barstate.ishistory and not barstate.isrealtime ? 1 : 0)
plot(last_bar_index)
plot(str.format_time(time, "yyyy-MM-dd HH:mm", "UTC") == "2024-01-01 00:00" ? 1 : 0)
"#;
    // Six hourly bars from 22:00 on Sunday 2023-12-31 UTC.
    let bars: Vec<Bar> = closes()
        .into_iter()
        .take(6)
        .enumerate()
        .map(|(i, b)| Bar {
            time: T0 - 2 * HOUR + i as i64 * HOUR,
            ..b
        })
        .collect();
    let out = common::run(src, &bars, h1());
    let times: Vec<f64> = bars.iter().map(|b| b.time as f64).collect();
    let ends: Vec<f64> = times.iter().map(|t| t + HOUR as f64).collect();
    assert_eq!(out.plots[0], times);
    assert_eq!(out.plots[1], ends);
    let stamp = T0 + DAY + 3 * HOUR + 4 * 60_000 + 5_000;
    assert_eq!(out.plots[2], vec![stamp as f64; 6]);
    assert_eq!(out.plots[3], vec![T0 as f64; 6]);
    assert_eq!(
        out.plots[4],
        [
            20231231.0, 20231231.0, 20240101.0, 20240101.0, 20240101.0, 20240101.0
        ]
    );
    assert_eq!(out.plots[5], [2200.0, 2300.0, 0.0, 100.0, 200.0, 300.0]);
    assert_eq!(out.plots[6], [1.0, 1.0, 2.0, 2.0, 2.0, 2.0]);
    assert_eq!(out.plots[7], [60.0; 6]);
    assert_eq!(out.plots[8], [1.0; 6]);
    assert_eq!(out.plots[9], [3600.0; 6]);
    assert_eq!(out.plots[10], [1.0; 6]);
    assert_eq!(out.plots[11], [0.0, 0.0, 1.0, 0.0, 0.0, 0.0]);
    assert_eq!(out.plots[12], [0.0, 0.0, 1.0, 1.0, 1.0, 0.0]);
    assert_eq!(out.plots[13], [1.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
    assert_eq!(out.plots[14], [0.0, 0.0, 0.0, 0.0, 0.0, 1.0]);
    assert_eq!(out.plots[15], [1.0; 6]);
    assert_eq!(out.plots[16], [5.0; 6]);
    assert_eq!(out.plots[17], [0.0, 0.0, 1.0, 0.0, 0.0, 0.0]);
}

/// Checks `syminfo.*`, `ticker.new` and the exchange time zone of the
/// chart symbol the environment describes.
#[test]
fn syminfo_and_ticker() {
    let info = SymbolInfo {
        tickerid: "TEST:ABC".into(),
        description: "A test stock".into(),
        mintick: 0.25,
        currency: "EUR".into(),
        kind: "stock".into(),
        pointvalue: 50.0,
        timezone: "America/New_York".into(),
        ..SymbolInfo::default()
    };
    let src = r#"//@version=6
indicator("Symbol demo")
b(x) => x ? 1 : 0
plot(b(syminfo.ticker == "ABC"))
plot(b(syminfo.tickerid == "TEST:ABC"))
plot(b(syminfo.prefix == "TEST"))
plot(b(syminfo.currency == "EUR"))
plot(b(syminfo.type == "stock"))
plot(b(syminfo.timezone == "America/New_York"))
plot(b(syminfo.description == "A test stock"))
plot(syminfo.mintick)
plot(b(ticker.new("TEST", "XYZ") == "TEST:XYZ"))
plot(hour)
plot(math.round_to_mintick(10.3))
"#;
    let script = compile_with(src, Env::new(info));
    let bars = closes();
    let mut study = script.study(&Inputs::default());
    let out = study.run(&bars[..1], h1());
    assert!(study.error().is_none(), "{:?}", study.error());
    let firsts: Vec<f64> = out.plots.iter().map(|p| p[0]).collect();
    // 00:00 UTC on 2024-01-01 is 19:00 the day before in New York (EST).
    assert_eq!(
        firsts,
        [1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.25, 1.0, 19.0, 10.25]
    );
}

/// Checks `alertcondition` titles and events, `alert()` frequencies and
/// messages, `log.*` levels and lines, and that `runtime.error` stops the
/// script with its line.
#[test]
fn alerts_logs_and_runtime_errors() {
    let src = r#"//@version=6
indicator("Alerts demo")
up = close > open
alertcondition(up, "Up bar", "Close {{close}} above open on {{ticker}}")
if close > 15
    alert("big " + str.tostring(close), alert.freq_once_per_bar_close)
if bar_index == 2
    log.warning("warn {0}", bar_index)
    log.error("err")
log.info("bar {0}", bar_index)
if bar_index == 6
    runtime.error("stop here")
plot(close)
"#;
    let script = compile(src);
    assert_eq!(script.alert_conditions(), ["Up bar"]);
    let bars = closes();
    let mut study = script.study(&Inputs::default());
    let out = study.run(&bars, h1());
    let err = study.error().expect("runtime.error stops the script");
    assert_eq!(err.line, 12);
    assert_eq!(err.message, "stop here");
    assert_eq!(out.plots[0][5], 14.0);
    assert!(out.plots[0][6].is_nan() && out.plots[0][7].is_nan());
    let alerts: Vec<(usize, &str, &str, &str)> = study
        .alerts()
        .iter()
        .map(|a| (a.bar, a.title.as_str(), a.message.as_str(), a.freq.as_str()))
        .collect();
    assert_eq!(
        alerts,
        [
            (
                1,
                "Up bar",
                "Close 12.00 above open on DEMO",
                "once_per_bar"
            ),
            (
                3,
                "Up bar",
                "Close 13.00 above open on DEMO",
                "once_per_bar"
            ),
            (
                4,
                "Up bar",
                "Close 15.00 above open on DEMO",
                "once_per_bar"
            ),
            // Bar 6 stops at runtime.error, before its alertcondition
            // is checked.
            (6, "", "big 16", "once_per_bar_close"),
        ]
    );
    assert!(study.alerts().iter().all(|a| !a.forming));
    let logs: Vec<(LogLevel, usize, usize, &str)> = study
        .logs()
        .iter()
        .map(|l| (l.level, l.bar, l.line, l.message.as_str()))
        .collect();
    assert_eq!(
        logs,
        [
            (LogLevel::Info, 0, 10, "bar 0"),
            (LogLevel::Info, 1, 10, "bar 1"),
            (LogLevel::Warning, 2, 8, "warn 2"),
            (LogLevel::Error, 2, 9, "err"),
            (LogLevel::Info, 2, 10, "bar 2"),
            (LogLevel::Info, 3, 10, "bar 3"),
            (LogLevel::Info, 4, 10, "bar 4"),
            (LogLevel::Info, 5, 10, "bar 5"),
            (LogLevel::Info, 6, 10, "bar 6"),
        ]
    );
    assert_eq!(study.logs()[0].time, T0);
}

/// Checks that compile errors carry the line and column of the mistake.
#[test]
fn compile_errors_have_a_place() {
    let src = "//@version=6\nindicator(\"e\")\nx = 1\ny = nosuchname + 1\nplot(y)";
    let err = joseph_pine::compile(src, "e", Env::default()).expect_err("unknown name");
    assert_eq!(err.line, 4, "{err:?}");
    assert!(err.message.contains("nosuchname"), "{err:?}");
    let src = "//@version=6\nindicator(\"e\")\nplot((1 + 2)";
    let err = joseph_pine::compile(src, "e", Env::default()).expect_err("unclosed bracket");
    assert!(err.line >= 3, "{err:?}");
    let src = "//@version=6\nplot(close)";
    let err = joseph_pine::compile(src, "e", Env::default()).expect_err("no declaration");
    assert!(!err.message.is_empty());
}

/// Checks that `syminfo.*` reads every field of the chart symbol's
/// [`SymbolInfo`], not only the ticker, currency and price step.
#[test]
#[ignore = "engine bug: syminfo.pointvalue/basecurrency/country/sector/industry ignore SymbolInfo"]
fn syminfo_reads_every_symbol_field() {
    let info = SymbolInfo {
        tickerid: "TEST:ABCEUR".into(),
        currency: "EUR".into(),
        basecurrency: "XBT".into(),
        pointvalue: 50.0,
        country: "DE".into(),
        sector: "Tech".into(),
        industry: "Software".into(),
        ..SymbolInfo::default()
    };
    let src = r#"//@version=6
indicator("Symbol fields")
b(x) => x ? 1 : 0
plot(syminfo.pointvalue)
plot(b(syminfo.basecurrency == "XBT"))
plot(b(syminfo.country == "DE"))
plot(b(syminfo.sector == "Tech"))
plot(b(syminfo.industry == "Software"))
"#;
    let script = compile_with(src, Env::new(info));
    let out = script.study(&Inputs::default()).run(&closes()[..1], h1());
    let firsts: Vec<f64> = out.plots.iter().map(|p| p[0]).collect();
    assert_eq!(firsts, [50.0, 1.0, 1.0, 1.0, 1.0]);
}

/// Checks that a compile error for an unknown name points at its column.
#[test]
#[ignore = "engine bug: name-resolution errors report column 0"]
fn unknown_name_errors_have_a_column() {
    let src = "//@version=6\nindicator(\"e\")\ny = nosuchname + 1\nplot(y)";
    let err = joseph_pine::compile(src, "e", Env::default()).expect_err("unknown name");
    assert_eq!((err.line, err.column), (3, 5), "{err:?}");
}

/// Twelve hourly bars closing at 1, 2, …, 12: three four-hour bars that
/// close at 4, 8 and 12.
fn twelve() -> Vec<Bar> {
    from_closes(&(1..=12).map(f64::from).collect::<Vec<_>>())
}

/// Checks `request.security` on the chart symbol at a longer interval,
/// built from the chart's own bars: no lookahead, gaps, history inside the
/// request, and the `[1]` with lookahead idiom.
#[test]
fn security_same_symbol_higher_timeframe() {
    let src = r#"//@version=6
indicator("HTF")
plot(request.security(syminfo.tickerid, "240", close))
plot(request.security(syminfo.tickerid, "240", close, gaps = barmerge.gaps_on))
plot(request.security(syminfo.tickerid, "240", ta.sma(close, 2)))
plot(request.security(syminfo.tickerid, "240", close[1], lookahead = barmerge.lookahead_on))
plot(request.security(syminfo.tickerid, "240", high))
"#;
    let out = common::run(src, &twelve(), h1());
    let want: [&[f64]; 5] = [
        &[NA, NA, NA, 4.0, 4.0, 4.0, 4.0, 8.0, 8.0, 8.0, 8.0, 12.0],
        &[NA, NA, NA, 4.0, NA, NA, NA, 8.0, NA, NA, NA, 12.0],
        &[NA, NA, NA, NA, NA, NA, NA, 6.0, 6.0, 6.0, 6.0, 10.0],
        &[NA, NA, NA, NA, 4.0, 4.0, 4.0, 4.0, 8.0, 8.0, 8.0, 8.0],
        &[NA, NA, NA, 5.0, 5.0, 5.0, 5.0, 9.0, 9.0, 9.0, 9.0, 13.0],
    ];
    for (i, w) in want.iter().enumerate() {
        assert_series(&format!("plot {i}"), &out.plots[i], w, 0.0);
    }
}

/// Checks that `lookahead = barmerge.lookahead_on` on the chart symbol
/// gives each chart bar the whole longer bar's close, as it does for a
/// series the host supplies (see [`security_other_symbol_from_host`]).
#[test]
#[ignore = "engine bug: lookahead_on on the chart symbol returns the partial longer bar"]
fn security_same_symbol_lookahead_sees_the_whole_bar() {
    let src = r#"//@version=6
indicator("HTF lookahead")
plot(request.security(syminfo.tickerid, "240", close, lookahead = barmerge.lookahead_on))
"#;
    let out = common::run(src, &twelve(), h1());
    let want = [
        4.0, 4.0, 4.0, 4.0, 8.0, 8.0, 8.0, 8.0, 12.0, 12.0, 12.0, 12.0,
    ];
    assert_series("lookahead", &out.plots[0], &want, 0.0);
}

/// Checks `request.security` on another symbol served by a
/// [`MemoryHost`], at the chart's interval and at a longer one, the
/// prefetch list, and the requests a host has not loaded.
#[test]
fn security_other_symbol_from_host() {
    let src = r#"//@version=6
indicator("Other")
plot(request.security("DEMO:OTHER", "60", close))
plot(request.security("DEMO:OTHER", "240", close))
plot(request.security("DEMO:OTHER", "240", close, lookahead = barmerge.lookahead_on))
plot(request.security("DEMO:OTHER", "60", syminfo.ticker == "OTHER" ? 1 : 0))
"#;
    let chart = closes();
    let hourly_other: Vec<Bar> = chart
        .iter()
        .enumerate()
        .map(|(i, b)| Bar::new(b.time, 100.0, 120.0, 90.0, 100.0 + i as f64, 10.0))
        .collect();
    let four_hour = vec![
        Bar::new(T0, 500.0, 510.0, 490.0, 500.0, 1.0),
        Bar::new(T0 + 4 * HOUR, 600.0, 610.0, 590.0, 600.0, 1.0),
    ];
    let host = Arc::new(MemoryHost::new());
    host.set_bars("DEMO:OTHER", h1(), hourly_other);
    host.set_bars("DEMO:OTHER", Timeframe::new(4, Unit::Hour), four_hour);
    let script = compile_with(src, Env::default().with_host(host));
    let mut requests: Vec<(String, Timeframe)> = script
        .requests()
        .into_iter()
        .map(|r| (r.symbol, r.timeframe))
        .collect();
    requests.sort_by_key(|r| r.1.millis());
    requests.dedup();
    assert_eq!(
        requests,
        [
            ("DEMO:OTHER".to_string(), h1()),
            ("DEMO:OTHER".to_string(), Timeframe::new(4, Unit::Hour)),
        ]
    );
    let mut study = script.study(&Inputs::default());
    let out = study.run(&chart, h1());
    assert!(study.error().is_none(), "{:?}", study.error());
    let want: [&[f64]; 4] = [
        &[100.0, 101.0, 102.0, 103.0, 104.0, 105.0, 106.0, 107.0],
        &[NA, NA, NA, 500.0, 500.0, 500.0, 500.0, 600.0],
        &[500.0, 500.0, 500.0, 500.0, 600.0, 600.0, 600.0, 600.0],
        &[1.0; 8],
    ];
    for (i, w) in want.iter().enumerate() {
        assert_series(&format!("plot {i}"), &out.plots[i], w, 0.0);
    }
    assert!(study.wanted().is_empty());

    // Without the series, the request is na and the instance asks for it.
    let script = compile(src);
    let mut instance = script.instance(&Inputs::default());
    instance.recompute(&chart, h1(), false);
    assert!(instance.output().plots[0].iter().all(|v| v.is_nan()));
    let wanted: Vec<String> = instance.wanted().into_iter().map(|r| r.symbol).collect();
    assert!(wanted.iter().any(|s| s == "DEMO:OTHER"), "{wanted:?}");
}

/// Checks `request.security_lower_tf`: an array of the shorter bars inside
/// each chart bar, from the host.
#[test]
fn security_lower_timeframe() {
    let src = r#"//@version=6
indicator("LTF")
arr = request.security_lower_tf(syminfo.tickerid, "15", close)
plot(arr.size())
plot(arr.sum())
plot(arr.size() > 0 ? arr.last() : na)
plot(arr.size() > 0 ? arr.first() : na)
"#;
    let chart = closes();
    let quarter = 15 * 60_000;
    let mut lower = Vec::new();
    for (i, b) in chart.iter().enumerate() {
        for k in 0..4 {
            let c = (10 * i + k) as f64;
            lower.push(Bar::new(b.time + k as i64 * quarter, c, c, c, c, 1.0));
        }
    }
    let host = Arc::new(MemoryHost::new());
    host.set_bars("DEMO:DEMO", Timeframe::new(15, Unit::Minute), lower);
    let script = compile_with(src, Env::default().with_host(host));
    let out = script.study(&Inputs::default()).run(&chart, h1());
    let sums: Vec<f64> = (0..8).map(|i| (40 * i + 6) as f64).collect();
    let lasts: Vec<f64> = (0..8).map(|i| (10 * i + 3) as f64).collect();
    let firsts: Vec<f64> = (0..8).map(|i| (10 * i) as f64).collect();
    assert_series("size", &out.plots[0], &[4.0; 8], 0.0);
    assert_series("sum", &out.plots[1], &sums, 0.0);
    assert_series("last", &out.plots[2], &lasts, 0.0);
    assert_series("first", &out.plots[3], &firsts, 0.0);
}

/// A small user library: a function, a type with a method, and a constant.
const UTILS_LIBRARY: &str = r#"//@version=6
// @description Small helpers for the tests.
library("Utils")

// @function Doubles a value.
export double(float x) => x * 2

export type Pair
    float a
    float b

export method total(Pair p) => p.a + p.b

export counter() =>
    var int n = 0
    n += 1
    n
"#;

/// Checks a user library served by a [`MemoryHost`] by its full path:
/// exported functions, types, methods and per-call-site state.
#[test]
fn user_library_from_host() {
    let host = Arc::new(MemoryHost::new());
    host.add_library(
        LibraryPath::parse("alice/Utils/1").expect("library path"),
        UTILS_LIBRARY,
    );
    assert_eq!(
        joseph_pine::library_title(UTILS_LIBRARY).as_deref(),
        Some("Utils")
    );
    let lib = compile_with(UTILS_LIBRARY, Env::default());
    assert_eq!(lib.kind(), joseph_pine::Kind::Library);
    let src = r#"//@version=6
indicator("Uses a library")
import alice/Utils/1 as u
plot(u.double(close))
p = u.Pair.new(close, 1)
plot(p.total())
plot(u.counter() + u.counter())
"#;
    let script = compile_with(src, Env::default().with_host(host));
    let out = script.study(&Inputs::default()).run(&closes(), h1());
    assert_series(
        "double",
        &out.plots[0],
        &[20.0, 24.0, 22.0, 26.0, 30.0, 28.0, 32.0, 36.0],
        0.0,
    );
    assert_series(
        "total",
        &out.plots[1],
        &[11.0, 13.0, 12.0, 14.0, 16.0, 15.0, 17.0, 19.0],
        0.0,
    );
    assert_series(
        "counter",
        &out.plots[2],
        &[2.0, 4.0, 6.0, 8.0, 10.0, 12.0, 14.0, 16.0],
        0.0,
    );

    // An unknown path is a compile error naming it.
    let missing = "//@version=6\nindicator(\"x\")\nimport alice/Nope/1 as n\nplot(n.f())";
    let err = joseph_pine::compile(missing, "x", Env::default()).expect_err("missing library");
    assert_eq!(err.line, 3, "{err:?}");
}

/// Checks the bundled `TradingView/ta/9` library against the same
/// formulas written with built-ins.
#[test]
fn bundled_ta_library() {
    let src = r#"//@version=6
indicator("ta library")
import TradingView/ta/9 as tv
e1 = ta.ema(close, 5)
plot(tv.dema(close, 5))
plot(2 * e1 - ta.ema(e1, 5))
e2 = ta.ema(e1, 5)
plot(tv.tema(close, 5))
plot(3 * (e1 - e2) + ta.ema(e2, 5))
plot(tv.trima(close, 6))
plot(ta.sma(ta.sma(close, 3), 4))
"#;
    let bars = common::hourly(200);
    let out = common::run(src, &bars, h1());
    assert_series("dema", &out.plots[0], &out.plots[1], 1e-12);
    assert_series("tema", &out.plots[2], &out.plots[3], 1e-12);
    assert_series("trima", &out.plots[4], &out.plots[5], 1e-12);
    assert!(out.plots[0][199].is_finite());
}
