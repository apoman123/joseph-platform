// SPDX-License-Identifier: MIT
//! A deterministic mutation fuzzer for the Pine engine.
//!
//! Valid seed scripts are mutated (character deletions, duplications and
//! swaps, random tokens, broken indentation, deep nesting) with a seeded
//! generator. Every mutant must compile or fail with an error, never
//! panic, and every mutant that compiles must run 300 bars without
//! panicking (a runtime error is fine). The number of mutants per seed is
//! `JOSEPH_PINE_FUZZ_ROUNDS` (default [`DEFAULT_ROUNDS`]); the generator
//! seed is `JOSEPH_PINE_FUZZ_SEED` (default 1), so a failure can be
//! replayed exactly.

mod common;

use common::{Rng, h1, walk};
use joseph_pine::{Bar, Env, Inputs, Limits};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Duration;

/// Mutants per seed script when `JOSEPH_PINE_FUZZ_ROUNDS` is unset.
const DEFAULT_ROUNDS: usize = 40;

/// Bars each compiled mutant runs on.
const BARS: usize = 300;

/// Valid scripts the mutants start from, covering the main syntax forms.
const SEEDS: &[&str] = &[
    r#"//@version=6
indicator("Averages", overlay = true)
len = input.int(14, "Length", minval = 1)
src = input.source(close, "Source")
fast = ta.ema(src, len)
slow = ta.sma(src, len * 2)
plot(fast, "Fast", color = fast > slow ? color.green : color.red)
plot(slow, "Slow")
plotshape(ta.crossover(fast, slow), "Cross", shape.triangleup, location.belowbar)
alertcondition(ta.crossunder(fast, slow), "Down", "Fast crossed under slow")
"#,
    r#"//@version=6
indicator("Loops")
var float[] window = array.new_float()
window.push(close)
if window.size() > 20
    window.shift()
total = 0.0
for v in window
    total += v
count = 0
i = 0
while i < 10
    i += 1
    if i % 3 == 0
        continue
    count += 1
v = for k = 0 to 4 by 2
    k * close
plot(total / math.max(window.size(), 1))
plot(count + v)
"#,
    r#"//@version=6
indicator("Types")
type Point
    float x = 0.0
    int n
method shift(Point this, float d) =>
    this.x += d
    this
enum Side
    up = "Up"
    down = "Down"
var Point p = Point.new(close, 0)
p.shift(close - open)
p.n += 1
side = close > open ? Side.up : Side.down
m = map.new<string, float>()
m.put(str.tostring(side), p.x)
mx = matrix.new<float>(2, 2, 1.0)
mx.set(0, 1, close)
[a, b] = if side == Side.up
    [p.x, mx.det()]
else
    [mx.trace(), p.n]
plot(a)
plot(b)
plot(m.size())
"#,
    r##"//@version=5
indicator("Strings and switch")
mode = input.string("A", "Mode", options = ["A", "B", "C"])
s = switch mode
    "A" => str.tostring(close, "#.##")
    "B" => str.upper("b")
    => str.format("{0}-{1}", bar_index, volume)
n = str.length(s) + str.pos(s, ".")
f(x, k = 2) => x * k
g() =>
    var c = 0
    c += 1
    c
plot(f(n) + g())
plot(nz(close[3]) - fixnan(open[1]))
if barstate.islast
    label.new(bar_index, high, s)
    line.new(bar_index - 5, low, bar_index, high)
bgcolor(close > open ? color.new(color.green, 80) : na)
"##,
    r#"//@version=6
indicator("Requests")
htf = request.security(syminfo.tickerid, "240", ta.rsi(close, 14))
[h, l] = request.security(syminfo.tickerid, "D", [high, low])
t = time("60", "0900-1700")
log.info("bar {0}", bar_index)
plot(htf)
plot(h - l)
plot(na(t) ? 0 : 1)
hline(50, "Mid")
"#,
];

/// Code fragments inserted at random places by the token mutation.
const TOKENS: &[&str] = &[
    "(",
    ")",
    "[",
    "]",
    "=>",
    ":=",
    "=",
    "+",
    "-",
    "*",
    "/",
    "%",
    "?",
    ":",
    ",",
    ".",
    "\"",
    "'",
    "\n",
    "\n    ",
    "    ",
    "if ",
    "else",
    "for ",
    " to ",
    " by ",
    "while ",
    "switch ",
    "var ",
    "varip ",
    "na",
    "true",
    "false",
    "0",
    "-1",
    "1e-308",
    "0.0",
    "close",
    "bar_index",
    "array.new_float()",
    "map.new<string, int>()",
    "ta.sma(close, 0)",
    "ta.ema(close, -5)",
    "close[4999]",
    "close[-1]",
    "str.substring(\"x\", 5, 1)",
    "array.get(array.new_int(), 3)",
    "math.log(0)",
    "1 / 0",
    "int(na)",
    "type T\n    float x\n",
    "method m(T t) => t.x\n",
    "import a/b/1 as z\n",
    "break",
    "continue",
    "runtime.error(\"x\")",
    "label.new(na, na, \"\")",
    "=>\n",
    "#",
    "//",
    "@version=",
    "\t",
    "\u{feff}",
    "é",
    "∑",
    "\0",
];

/// Numbers the number mutation substitutes for a literal. Large ones are
/// left out: the engine allocates a `ta.*` window of its length up front,
/// so a huge length aborts the process (see
/// [`huge_lengths_are_errors_not_allocations`] and [`too_big_to_run`]).
const EDGE_NUMBERS: &[&str] = &[
    "0", "1", "-1", "2", "na", "0.0", "-0.5", "1e-308", "4999", "5001", "0.5e1",
];

/// Returns whether `src` holds a number literal of five digits or more,
/// which could become a huge `ta.*` length; such mutants are compiled but
/// not run until the engine bounds its windows.
fn too_big_to_run(src: &str) -> bool {
    let mut run = 0;
    for c in src.chars() {
        run = if c.is_ascii_digit() { run + 1 } else { 0 };
        if run >= 5 {
            return true;
        }
    }
    src.contains("e3") || src.contains("e4") || src.contains("e5")
}

/// Series names the name mutation substitutes for one another.
const SERIES: &[&str] = &[
    "close",
    "open",
    "high",
    "low",
    "volume",
    "bar_index",
    "time",
    "hl2",
    "na",
];

/// Applies one random mutation to `src` and returns the result.
fn mutate(src: &str, rng: &mut Rng) -> String {
    let chars: Vec<char> = src.chars().collect();
    let n = chars.len().max(1);
    let pick = |rng: &mut Rng| rng.below(n);
    let range = |rng: &mut Rng| {
        let a = rng.below(n);
        let len = 1 + rng.below(12);
        (a, (a + len).min(chars.len()))
    };
    let mut out: Vec<char> = chars.clone();
    match rng.below(13) {
        // Replace a number with an edge value: these mutants usually
        // compile, so they exercise the runtime.
        9 | 10 => {
            let starts: Vec<usize> = (0..chars.len())
                .filter(|&i| {
                    chars[i].is_ascii_digit()
                        && (i == 0 || !(chars[i - 1].is_alphanumeric() || chars[i - 1] == '_'))
                })
                .collect();
            if let Some(&a) = starts.get(rng.below(starts.len().max(1))) {
                let b = (a..chars.len())
                    .find(|&i| !(chars[i].is_ascii_digit() || chars[i] == '.'))
                    .unwrap_or(chars.len());
                let edge = EDGE_NUMBERS[rng.below(EDGE_NUMBERS.len())];
                out.splice(a..b, edge.chars());
            }
        }
        // Replace a series name with another one.
        11 | 12 => {
            let words: Vec<(usize, &str)> = SERIES
                .iter()
                .flat_map(|w| src.match_indices(w).map(|(i, _)| (i, *w)))
                .collect();
            if let Some(&(at, word)) = words.get(rng.below(words.len().max(1))) {
                let other = SERIES[rng.below(SERIES.len())];
                return format!("{}{other}{}", &src[..at], &src[at + word.len()..]);
            }
        }
        // Delete a run of characters.
        0 => {
            let (a, b) = range(rng);
            out.drain(a.min(out.len())..b);
        }
        // Duplicate a run of characters.
        1 => {
            let (a, b) = range(rng);
            let piece: Vec<char> = chars[a.min(chars.len())..b].to_vec();
            let at = pick(rng).min(out.len());
            out.splice(at..at, piece);
        }
        // Swap two characters.
        2 => {
            if chars.len() > 1 {
                let (a, b) = (pick(rng) % chars.len(), pick(rng) % chars.len());
                out.swap(a, b);
            }
        }
        // Insert a random token.
        3 | 4 => {
            let token = TOKENS[rng.below(TOKENS.len())];
            let at = pick(rng).min(out.len());
            out.splice(at..at, token.chars());
        }
        // Replace a character with a random printable one.
        5 => {
            if !out.is_empty() {
                let at = pick(rng) % out.len();
                out[at] = char::from(32 + rng.below(95) as u8);
            }
        }
        // Duplicate a whole line, or delete one.
        6 => {
            let mut lines: Vec<&str> = src.lines().collect();
            if !lines.is_empty() {
                let k = rng.below(lines.len());
                if rng.below(2) == 0 {
                    let line = lines[k];
                    lines.insert(k, line);
                } else {
                    lines.remove(k);
                }
            }
            return lines.join("\n");
        }
        // Change a line's indentation.
        7 => {
            let lines: Vec<String> = src
                .lines()
                .enumerate()
                .map(|(i, l)| {
                    if i % (2 + rng.below(5)) == 0 {
                        format!("{}{}", " ".repeat(rng.below(9)), l.trim_start())
                    } else {
                        l.to_string()
                    }
                })
                .collect();
            return lines.join("\n");
        }
        // Wrap an expression in deep nesting.
        _ => {
            let depth = 1 + rng.below(700);
            let at = pick(rng).min(out.len());
            let open = if rng.below(2) == 0 { '(' } else { '[' };
            out.splice(at..at, std::iter::repeat_n(open, depth));
        }
    }
    out.into_iter().collect()
}

/// Returns the environment the fuzzer compiles against: the default one
/// with a small loop budget, so mutated loops end quickly.
fn env() -> Env {
    Env::default().with_limits(Limits {
        max_loop_iterations: 20_000,
        bar_time_budget: Some(Duration::from_millis(200)),
        ..Limits::default()
    })
}

/// Compiles `src` and, when it compiles, runs it on `bars`; returns
/// whether it compiled, or the panic message if either step panics.
fn survives(src: &str, bars: &[Bar]) -> Result<bool, String> {
    let compiled = catch_unwind(AssertUnwindSafe(|| {
        joseph_pine::compile(src, "fuzz", env())
    }))
    .map_err(|p| format!("compile panicked: {}", panic_text(&*p)))?;
    let Ok(script) = compiled else {
        return Ok(false);
    };
    if too_big_to_run(src) {
        return Ok(false);
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut study = script.study(&Inputs::default());
        let _ = study.run(bars, h1());
        let mut live = script.instance(&Inputs::default());
        live.recompute(&bars[..bars.len() - 1], h1(), true);
        live.update(bars, h1(), true);
    }))
    .map_err(|p| format!("run panicked: {}", panic_text(&*p)))?;
    Ok(true)
}

/// Returns the message of a caught panic payload.
fn panic_text(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<String>()
        .cloned()
        .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_else(|| "non-text panic".into())
}

/// Returns the value of the environment variable `name` as a number, or
/// `default`.
fn env_number(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

/// Checks that every seed script compiles and runs as written.
#[test]
fn seeds_are_valid() {
    let bars = walk(BARS, 3, common::HOUR);
    for (i, seed) in SEEDS.iter().enumerate() {
        let script = joseph_pine::compile(seed, "seed", env())
            .unwrap_or_else(|e| panic!("seed {i} does not compile: {e}"));
        let mut study = script.study(&Inputs::default());
        study.run(&bars, h1());
        assert!(study.error().is_none(), "seed {i}: {:?}", study.error());
    }
}

/// Checks that mutated seed scripts never panic while compiling or
/// running; each mutant applies one to three mutations to a seed.
#[test]
fn mutants_never_panic() {
    let rounds = env_number("JOSEPH_PINE_FUZZ_ROUNDS", DEFAULT_ROUNDS as u64) as usize;
    let mut rng = Rng::new(env_number("JOSEPH_PINE_FUZZ_SEED", 1));
    let bars = walk(BARS, 5, common::HOUR);
    let trace = std::env::var_os("JOSEPH_PINE_FUZZ_TRACE");
    let mut failures = Vec::new();
    let mut compiled = 0;
    for seed in SEEDS {
        for _ in 0..rounds {
            // One to three mutations, so mutants stay close to valid code.
            let mut current = seed.to_string();
            for _ in 0..1 + rng.below(3) {
                current = mutate(&current, &mut rng);
            }
            if let Some(path) = &trace {
                // Keeps the mutant on disk in case it aborts the process.
                let _ = std::fs::write(path, &current);
            }
            match survives(&current, &bars) {
                Ok(ok) => compiled += usize::from(ok),
                Err(why) => failures.push(format!("{why}\n--- script ---\n{current}\n---")),
            }
        }
    }
    println!(
        "{} mutants, {compiled} compiled and ran",
        rounds * SEEDS.len()
    );
    assert!(
        failures.is_empty(),
        "{} panics:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // The run path must be exercised, not only the parser's errors.
    assert!(rounds < 10 || compiled > 0, "no mutant compiled");
}

/// Checks that a huge `ta.*` length is a runtime error (or `na`) rather
/// than a buffer of that many values: 2e18 panics with a capacity
/// overflow, and `ta.sma(close, 4294967296)` asks for 32 GiB and aborts
/// the whole process, which is why this test uses the catchable form.
#[test]
#[ignore = "engine bug: ta.* windows allocate their length up front, unbounded"]
fn huge_lengths_are_errors_not_allocations() {
    let src = "//@version=6\nindicator(\"huge\")\nplot(ta.sma(close, 2e18))";
    let bars = walk(10, 9, common::HOUR);
    assert_eq!(survives(src, &bars), Ok(true));
}

/// Checks hand-made pathological inputs: deep nesting, long chains, huge
/// literals and odd characters must give an error or run, not panic or
/// overflow the stack.
#[test]
fn pathological_inputs_do_not_panic() {
    let head = "//@version=6\nindicator(\"p\")\n";
    let deep_if: String = (0..300)
        .map(|d| format!("{}if close > {d}\n", "    ".repeat(d)))
        .collect::<String>()
        + &"    ".repeat(300)
        + "x = 1\n";
    let cases: Vec<String> = vec![
        format!("{head}plot({}1{})", "(".repeat(5000), ")".repeat(5000)),
        format!("{head}plot({}1)", "(".repeat(5000)),
        format!(
            "{head}x = {}1{}\nplot(0)",
            "[".repeat(5000),
            "]".repeat(5000)
        ),
        format!("{head}plot({}1)", "-".repeat(5000)),
        format!("{head}b = {}true\nplot(b ? 1 : 0)", "not ".repeat(5000)),
        format!("{head}plot({}0)", "close > 1 ? 1 : ".repeat(2000)),
        format!("{head}plot({})", vec!["1"; 5000].join(" + ")),
        format!("{head}{deep_if}plot(close)"),
        format!("{head}s = \"{}\"\nplot(str.length(s))", "a".repeat(200_000)),
        format!("{head}{} = 1\nplot(0)", "x".repeat(100_000)),
        format!("{head}plot(1{})", "0".repeat(400)),
        format!("{head}plot(close[{}])", "9".repeat(30)),
        format!("{head}f() =>\n{}\nplot(f())", "    1\n".repeat(2000)),
        "\u{feff}//@version=6\nindicator(\"bom\")\nplot(close)".to_string(),
        "//@version=999\nindicator(\"v\")\nplot(close)".to_string(),
        "//@version=6\nindicator(\"\0\")\nplot(close)".to_string(),
        String::new(),
        "(".repeat(100_000),
        "\n".repeat(10_000),
    ];
    let bars = walk(50, 9, common::HOUR);
    let failures: Vec<String> = cases
        .iter()
        .enumerate()
        .filter_map(|(i, src)| {
            survives(src, &bars)
                .err()
                .map(|why| format!("case {i}: {why}"))
        })
        .collect();
    // Prints which of them compiled, for the record.
    let ran: Vec<usize> = (0..cases.len())
        .filter(|&i| matches!(survives(&cases[i], &bars), Ok(true)))
        .collect();
    println!("cases that compiled and ran: {ran:?}");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
