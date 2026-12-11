// SPDX-License-Identifier: MIT
//! The realtime execution model and input semantics, through
//! [`joseph_pine::Instance`] and the declaration.
//!
//! A forming bar is computed on a copy of the committed state and thrown
//! away on its next tick, so `var` state counts each closed bar once while
//! `varip` state counts every execution; `barstate.*` tells the script
//! which kind of run it is in. The input tests cover ids and titles,
//! presentation (inline, group, tooltip, display, confirm), options and
//! defaults, saved-value normalization and `active=` rules.

mod common;

use common::{HOUR, compile, h1, hourly};
use joseph_pine::study::{InputKind, InputSurface, Value};
use joseph_pine::{Bar, Inputs, Instance};

/// Returns the ticks of the forming bar `b`: two partial snapshots, then
/// `b` itself.
fn ticks(b: &Bar) -> [Bar; 3] {
    let first = Bar {
        high: b.open,
        low: b.open,
        close: b.open,
        volume: b.volume / 3.0,
        ..*b
    };
    let mid = (b.open + b.close) / 2.0;
    let second = Bar {
        high: b.open.max(mid),
        low: b.open.min(mid),
        close: mid,
        volume: b.volume * 2.0 / 3.0,
        ..*b
    };
    [first, second, *b]
}

/// Feeds `tick` to `instance` as the forming bar after the closed `history`.
fn feed(instance: &mut Instance, history: &[Bar], tick: Bar) {
    let mut bars = history.to_vec();
    bars.push(tick);
    instance.update(&bars, h1(), true);
}

/// Returns plot `p` of `instance` at bar `i`.
fn at(instance: &Instance, p: usize, i: usize) -> f64 {
    instance.output().plots[p][i]
}

/// A script whose state mixes `var`, plain variables, a `var` array,
/// `ta.*` calls and history, none of which may depend on whether a bar
/// was seen live or from history.
const LIVE: &str = r#"//@version=6
indicator("live")
var int n = 0
n += 1
m = 0
m += 1
var arr = array.new_float()
arr.push(close)
if arr.size() > 5
    arr.shift()
s = ta.sma(close, 5)
var int crosses = 0
if ta.crossover(close, s)
    crosses += 1
plot(n)
plot(m)
plot(arr.avg())
plot(s)
plot(ta.ema(close, 8))
plot(ta.highest(high, 10))
plot(crosses)
plot(close[2])
plot(volume)
plot(ta.cum(volume))
"#;

/// Checks that a `var` counter counts each closed bar once however many
/// ticks the forming bar gets, while a plain variable is recomputed.
#[test]
fn var_counts_each_closed_bar_once() {
    let bars = hourly(8);
    let script = compile(LIVE);
    let mut live = script.instance(&Inputs::default());
    live.recompute(&bars[..5], h1(), false);
    assert_eq!(at(&live, 0, 4), 5.0);
    for _ in 0..4 {
        for t in ticks(&bars[5]) {
            feed(&mut live, &bars[..5], t);
            assert_eq!(at(&live, 0, 5), 6.0, "var on a tick");
            assert_eq!(at(&live, 1, 5), 1.0, "plain variable on a tick");
        }
    }
    // The committed state did not see the ticks.
    assert_eq!(live.committed().error(), None);
    // Bar 5 closes and bar 6 starts forming.
    feed(&mut live, &bars[..6], ticks(&bars[6])[0]);
    assert_eq!(at(&live, 0, 5), 6.0);
    assert_eq!(at(&live, 0, 6), 7.0);
    // The volume total counts the closed bar's volume once.
    let total: f64 = bars[..6].iter().map(|b| b.volume).sum::<f64>() + bars[6].volume / 3.0;
    assert!((at(&live, 9, 6) - total).abs() < 1e-9);
}

/// Checks that a series fed live, three ticks per bar, ends with the same
/// outputs as the same series run from history.
#[test]
fn forming_bars_end_equal_to_history() {
    let bars = hourly(120);
    let script = compile(LIVE);
    let history = script.study(&Inputs::default()).run(&bars, h1());
    let mut live = script.instance(&Inputs::default());
    live.recompute(&bars[..60], h1(), false);
    for i in 60..bars.len() {
        for t in ticks(&bars[i]) {
            feed(&mut live, &bars[..i], t);
        }
    }
    live.update(&bars, h1(), false);
    assert!(live.last_is_closed());
    assert_eq!(live.output().len(), bars.len());
    for (p, (a, b)) in live.output().plots.iter().zip(&history.plots).enumerate() {
        common::assert_series(&format!("plot {p}"), a, b, 1e-12);
    }
}

/// Checks that recomputing with the newest bar forming gives that bar the
/// same values as stepping it from history, and that re-feeding a final
/// snapshot does not count it twice.
#[test]
fn recompute_with_a_forming_bar() {
    let bars = hourly(30);
    let script = compile(LIVE);
    let history = script.study(&Inputs::default()).run(&bars, h1());
    let mut live = script.instance(&Inputs::default());
    live.recompute(&bars, h1(), true);
    for (p, (a, b)) in live.output().plots.iter().zip(&history.plots).enumerate() {
        common::assert_series(&format!("plot {p}"), a, b, 1e-12);
    }
    // The same snapshot again, then confirmed: still one count per bar.
    live.update(&bars, h1(), true);
    live.update(&bars, h1(), false);
    live.update(&bars, h1(), false);
    assert_eq!(at(&live, 0, 29), 30.0);
    assert_eq!(at(&live, 9, 29), history.plots[9][29]);
}

/// The script of the `varip` tests: tick counters, a `varip` array and map,
/// and a `var` array for contrast.
const VARIP: &str = r#"//@version=6
indicator("varip")
varip int ticks = 0
ticks += 1
varip a = array.new_int()
a.push(1)
varip m = map.new<string, int>()
m.put("k", nz(m.get("k")) + 1)
var b = array.new_int()
b.push(1)
plot(ticks)
plot(a.size())
plot(m.get("k"))
plot(b.size())
"#;

/// Checks that `varip` counts every execution, history bars, ticks and the
/// closing run included, while `var` counts bars.
#[test]
fn varip_counts_ticks() {
    let bars = hourly(8);
    let script = compile(VARIP);
    let mut live = script.instance(&Inputs::default());
    live.recompute(&bars[..5], h1(), false);
    assert_eq!(at(&live, 0, 4), 5.0);
    for (k, t) in ticks(&bars[5]).into_iter().enumerate() {
        feed(&mut live, &bars[..5], t);
        assert_eq!(at(&live, 0, 5), 6.0 + k as f64, "tick {k}");
        assert_eq!(at(&live, 3, 5), 6.0, "var array on tick {k}");
    }
    // Bar 5 closes (one more run) and bar 6 gets its first tick.
    feed(&mut live, &bars[..6], ticks(&bars[6])[0]);
    assert_eq!(at(&live, 0, 5), 9.0);
    assert_eq!(at(&live, 0, 6), 10.0);
    assert_eq!(at(&live, 3, 6), 7.0);
}

/// Checks that `varip` arrays and maps keep what earlier ticks added.
#[test]
fn varip_collections_survive_ticks() {
    let bars = hourly(8);
    let script = compile(VARIP);
    let mut live = script.instance(&Inputs::default());
    live.recompute(&bars[..5], h1(), false);
    for (k, t) in ticks(&bars[5]).into_iter().enumerate() {
        feed(&mut live, &bars[..5], t);
        let want = 6.0 + k as f64;
        assert_eq!(at(&live, 1, 5), want, "varip array on tick {k}");
        assert_eq!(at(&live, 2, 5), want, "varip map on tick {k}");
    }
}

/// The script of the `barstate` tests: one flag per plot.
const BARSTATE: &str = r#"//@version=6
indicator("barstate")
b(x) => x ? 1 : 0
plot(b(barstate.isnew))
plot(b(barstate.isconfirmed))
plot(b(barstate.isrealtime))
plot(b(barstate.ishistory))
plot(b(barstate.islast))
plot(b(barstate.islastconfirmedhistory))
plot(b(barstate.isfirst))
"#;

/// Returns the seven `barstate` flags of `instance` at bar `i`.
fn flags(instance: &Instance, i: usize) -> [f64; 7] {
    std::array::from_fn(|p| at(instance, p, i))
}

/// Checks `barstate.*` on history, on each tick of a forming bar and on
/// the closing run: `isnew` only on a bar's first tick, `isconfirmed` only
/// on closed bars, `isrealtime` from the first live bar on.
#[test]
fn barstate_through_history_ticks_and_close() {
    let bars = hourly(8);
    let script = compile(BARSTATE);
    let mut live = script.instance(&Inputs::default());
    live.recompute(&bars[..5], h1(), false);
    // isnew, isconfirmed, isrealtime, ishistory, islast, islastconfirmedhistory, isfirst
    assert_eq!(flags(&live, 0), [1.0, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0]);
    assert_eq!(flags(&live, 3), [1.0, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0]);
    assert_eq!(flags(&live, 4), [1.0, 1.0, 0.0, 1.0, 1.0, 1.0, 0.0]);
    let [first, second, last] = ticks(&bars[5]);
    feed(&mut live, &bars[..5], first);
    assert_eq!(flags(&live, 5), [1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0]);
    feed(&mut live, &bars[..5], second);
    assert_eq!(flags(&live, 5), [0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0]);
    feed(&mut live, &bars[..5], last);
    assert_eq!(flags(&live, 5), [0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0]);
    // The bar closes: its closing run is confirmed and not new.
    live.update(&bars[..6], h1(), false);
    assert_eq!(flags(&live, 5), [0.0, 1.0, 1.0, 0.0, 1.0, 0.0, 0.0]);
    // The next bar's first tick is new again.
    feed(&mut live, &bars[..6], ticks(&bars[6])[0]);
    assert_eq!(flags(&live, 6), [1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0]);
    assert_eq!(flags(&live, 5)[1], 1.0);
}

/// Checks that alerts and logs raised on a forming bar are flagged as such
/// and replaced on the next tick rather than piling up.
#[test]
fn alerts_and_logs_on_ticks() {
    let src = r#"//@version=6
indicator("tick events")
if barstate.isrealtime
    alert("live " + str.tostring(close), alert.freq_all)
    log.info("tick {0}", close)
plot(close)
"#;
    let bars = hourly(6);
    let script = compile(src);
    let mut live = script.instance(&Inputs::default());
    live.recompute(&bars[..5], h1(), false);
    assert!(live.alerts().is_empty());
    for t in ticks(&bars[5]) {
        feed(&mut live, &bars[..5], t);
        let alerts: Vec<_> = live.alerts().iter().filter(|a| a.bar == 5).collect();
        assert_eq!(alerts.len(), 1, "{:?}", live.alerts());
        assert!(alerts[0].forming);
        assert_eq!(alerts[0].message, format!("live {}", fmt_price(t.close)));
        let logs: Vec<_> = live.logs().iter().filter(|l| l.bar == 5).collect();
        assert_eq!(logs.len(), 1, "{:?}", live.logs());
        assert!(logs[0].forming);
    }
}

/// Returns `x` as Pine's `str.tostring` prints it: up to ten decimals,
/// without trailing zeros.
fn fmt_price(x: f64) -> String {
    let s = format!("{x:.10}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    s.to_string()
}

/// Checks that a runtime error on a forming bar is reported, and that the
/// committed state survives it.
#[test]
fn runtime_error_on_a_tick() {
    let src = r#"//@version=6
indicator("tick error")
if barstate.isrealtime and close > 0
    runtime.error("live only")
plot(close)
"#;
    let bars = hourly(6);
    let script = compile(src);
    let mut live = script.instance(&Inputs::default());
    live.recompute(&bars[..5], h1(), false);
    assert!(live.error().is_none());
    feed(&mut live, &bars[..5], ticks(&bars[5])[0]);
    let err = live.error().expect("error on the tick");
    assert_eq!(err.line, 4);
    assert!(live.committed().error().is_none());
    assert_eq!(at(&live, 0, 4), bars[4].close);
}

/// The script of the input tests.
const INPUTS: &str = r#"//@version=6
indicator("Input semantics")
a = input.int(14, "Length", minval = 1, maxval = 50, group = "Main", inline = "row", tooltip = "How many bars")
b = input.int(6, "Length")
c = input.float(1.5)
d = input.int(2, title = "Fast Length (bars)")
e = input.float(0.5, "Step", options = [0.25, 0.5, 1.0])
f = input.string("x", "Mode", options = ["x", "y"])
g = input.int(3, "G", active = f == "y")
h = input.bool(false, "Use h", inline = "row", group = "Main")
i = input.int(9, "I", active = h and a > 3)
j = input.int(1, "J", display = display.data_window)
k = input.timeframe("D", "TF", options = ["60", "D"])
src = input.source(close, "Source")
col = input.color(color.blue, "Colour", confirm = true)
txt = input.string("free", "Text")
ses = input.session("0930-1600", "Session")
mult = input.float(2.0, "Mult", minval = 0.5, maxval = 4.0)
plot(a)
plot(mult)
plot(e)
plot(src)
"#;

/// Checks input ids and titles: ids follow titles, repeated titles get a
/// suffix, and an untitled input takes its variable's name as its title.
#[test]
fn input_ids_and_titles() {
    let script = compile(INPUTS);
    let meta = script.meta();
    let pairs: Vec<(&str, &str)> = meta
        .inputs
        .iter()
        .map(|i| (i.id.as_str(), i.title.as_str()))
        .collect();
    assert_eq!(
        &pairs[..4],
        [
            ("length", "Length"),
            ("length_2", "Length"),
            ("input_3", "c"),
            ("fast_length_bars", "Fast Length (bars)"),
        ]
    );
    let ids: std::collections::HashSet<&str> = pairs.iter().map(|p| p.0).collect();
    assert_eq!(ids.len(), pairs.len(), "ids are unique");
}

/// Checks presentation: group and inline rows, tooltip, display masks,
/// the legacy display rule for booleans and colours, and `confirm`.
#[test]
fn input_presentation() {
    let script = compile(INPUTS);
    let meta = script.meta();
    let input = |id: &str| meta.input(id).unwrap_or_else(|| panic!("no input {id}"));
    let length = input("length");
    assert_eq!(length.group.as_deref(), Some("Main"));
    assert_eq!(length.presentation.inline.as_deref(), Some("row"));
    assert_eq!(
        length.presentation.tooltip.as_deref(),
        Some("How many bars")
    );
    let use_h = input("use_h");
    assert_eq!(use_h.group.as_deref(), Some("Main"));
    assert_eq!(use_h.presentation.inline.as_deref(), Some("row"));
    assert!(length.shows_on(InputSurface::StatusLine));
    assert!(length.shows_on(InputSurface::DataWindow));
    assert!(!use_h.shows_on(InputSurface::StatusLine));
    let j = input("j");
    assert!(j.shows_on(InputSurface::DataWindow));
    assert!(!j.shows_on(InputSurface::StatusLine));
    let colour = input("colour");
    assert!(!colour.shows_on(InputSurface::StatusLine));
    assert!(colour.presentation.confirm);
    assert!(!length.presentation.confirm);
}

/// Checks options and defaults: numeric and text options become choices,
/// timeframe options are kept, and the defaults reach the script.
#[test]
fn input_options_and_defaults() {
    let script = compile(INPUTS);
    let meta = script.meta();
    let input = |id: &str| meta.input(id).unwrap_or_else(|| panic!("no input {id}"));
    assert_eq!(
        input("step").kind,
        InputKind::Choice {
            options: vec!["0.25".into(), "0.5".into(), "1".into()]
        }
    );
    assert_eq!(input("step").default, Value::Text("0.5".into()));
    assert_eq!(
        input("mode").kind,
        InputKind::Choice {
            options: vec!["x".into(), "y".into()]
        }
    );
    assert!(matches!(
        &input("tf").kind,
        InputKind::Timeframe { options: Some(o), .. } if o == &["60", "D"]
    ));
    let defaults = meta.default_inputs();
    assert_eq!(defaults.int("length"), 14);
    assert_eq!(defaults.float("mult"), 2.0);
    assert_eq!(defaults.text("mode"), "x");
    assert!(!defaults.bool("use_h"));
    let out = script.study(&Inputs::default()).run(&hourly(3), h1());
    assert_eq!(out.plots[0], [14.0; 3]);
    assert_eq!(out.plots[1], [2.0; 3]);
    assert_eq!(out.plots[2], [0.5; 3]);
    // A chosen numeric option reaches the script as its number.
    let mut inputs = Inputs::default();
    inputs.set("step", Value::Text("0.25".into()));
    let out = script.study(&inputs).run(&hourly(3), h1());
    assert_eq!(out.plots[2], [0.25; 3]);
}

/// Checks that saved values are normalized against the declaration:
/// numbers clamped and converted, unknown ids dropped, and values of the
/// wrong kind or outside the options replaced by the default.
#[test]
fn saved_values_are_normalized() {
    let script = compile(INPUTS);
    let meta = script.meta();
    let mut saved = Inputs::default();
    saved.set("length", Value::Int(500));
    saved.set("length_2", Value::Float(7.9));
    saved.set("input_3", Value::Int(3));
    saved.set("fast_length_bars", Value::Bool(true));
    saved.set("step", Value::Text("0.3".into()));
    saved.set("mode", Value::Text("y".into()));
    saved.set("tf", Value::Text("5".into()));
    saved.set("source", Value::Text("bogus".into()));
    saved.set("colour", Value::Text("blue".into()));
    saved.set("text", Value::Text("kept".into()));
    saved.set("session", Value::Text("0000-2359".into()));
    saved.set("mult", Value::Float(0.1));
    saved.set("gone", Value::Int(1));
    let n = saved.normalized(meta);
    assert_eq!(n.values.get("length"), Some(&Value::Int(50)));
    assert_eq!(n.values.get("length_2"), Some(&Value::Int(7)));
    assert_eq!(n.values.get("input_3"), Some(&Value::Float(3.0)));
    assert_eq!(n.values.get("fast_length_bars"), Some(&Value::Int(2)));
    assert_eq!(n.values.get("step"), Some(&Value::Text("0.5".into())));
    assert_eq!(n.values.get("mode"), Some(&Value::Text("y".into())));
    assert_eq!(n.values.get("tf"), Some(&Value::Text("D".into())));
    assert_eq!(n.values.get("source"), Some(&Value::Text("close".into())));
    assert_eq!(
        n.values.get("colour"),
        meta.input("colour").map(|i| &i.default)
    );
    assert_eq!(n.values.get("text"), Some(&Value::Text("kept".into())));
    assert_eq!(
        n.values.get("session"),
        Some(&Value::Text("0000-2359".into()))
    );
    assert_eq!(n.values.get("mult"), Some(&Value::Float(0.5)));
    assert!(!n.values.contains_key("gone"));
    assert_eq!(n.values.len(), meta.inputs.len());
    let mut low = Inputs::default();
    low.set("length", Value::Int(0));
    low.set("source", Value::Text("hl2".into()));
    low.set("colour", Value::Text("#00FF00FF".into()));
    let n = low.normalized(meta);
    assert_eq!(n.values.get("length"), Some(&Value::Int(1)));
    assert_eq!(n.values.get("source"), Some(&Value::Text("hl2".into())));
    assert_eq!(
        n.values.get("colour"),
        Some(&Value::Text("#00FF00FF".into()))
    );

    // An instance runs with the normalized values.
    let instance = script.instance(&saved);
    assert_eq!(instance.inputs().int("length"), 50);
    let mut instance = instance;
    instance.recompute(&hourly(3), h1(), false);
    assert_eq!(instance.output().plots[0], [50.0; 3]);
    assert_eq!(instance.output().plots[1], [0.5; 3]);
}

/// Checks `active=` rules, evaluated from input values on the server:
/// a rule on a choice, a rule combining a checkbox and a number, and
/// inputs without a rule.
#[test]
fn active_rules() {
    let script = compile(INPUTS);
    let meta = script.meta();
    let input = |id: &str| meta.input(id).unwrap_or_else(|| panic!("no input {id}"));
    let defaults = meta.default_inputs();
    assert!(!input("g").is_active(&defaults));
    assert!(!input("i").is_active(&defaults));
    assert!(input("length").is_active(&defaults));
    assert!(!input("length").presentation.has_active_rule);
    let mut on = defaults.clone();
    on.set("mode", Value::Text("y".into()));
    on.set("use_h", Value::Bool(true));
    assert!(input("g").is_active(&on));
    assert!(input("i").is_active(&on));
    on.set("length", Value::Int(2));
    assert!(!input("i").is_active(&on));
}

/// Checks that a time gap between bars does not disturb the forming-bar
/// rollback: the bar after the gap counts once.
#[test]
fn forming_bar_after_a_gap() {
    let mut bars = hourly(6);
    bars[5].time += 10 * HOUR;
    let script = compile(LIVE);
    let mut live = script.instance(&Inputs::default());
    live.recompute(&bars[..5], h1(), false);
    for t in ticks(&bars[5]) {
        feed(&mut live, &bars[..5], t);
    }
    live.update(&bars, h1(), false);
    assert_eq!(at(&live, 0, 5), 6.0);
}
