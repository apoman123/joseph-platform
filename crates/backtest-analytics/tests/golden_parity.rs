// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! GOLDEN PARITY SUITE — the heart of Phase Q2.
//!
//! Replays every committed golden fixture (CSV return series + JSON values
//! recorded from quantstats 0.0.86, the measurement instrument used outside
//! this repo) through `joseph-backtest-analytics` and compares each metric
//! at **1e-8 relative tolerance** (exact for counts/bools, which are
//! integer-valued here anyway). Benchmark-dependent metrics are checked on
//! `daily_2y_with_bench` only; the other fixtures assert their absence
//! (acceptance criterion QE: null, never a crash).
//!
//! Fixture quirks pinned here (documented in the crate root docs):
//!
//! * The generator's `m_alpha`/`m_beta` lookups (`g["Alpha"]`/`g["Beta"]`)
//!   miss quantstats' lowercase keys and fall back to positional indexing
//!   into `greeks()`'s `{"beta": …, "alpha": …}` Series — so the fixture's
//!   **`alpha` key holds the true beta and vice versa**. Proven internally:
//!   `treynor = comp / beta_true`, and golden
//!   `treynor_ratio × golden["alpha"] == comp`. This crate computes alpha
//!   and beta correctly; the test cross-checks accordingly.
//! * `intraday_5m.implied_volatility` is `NaN` (rolling window 105120 >
//!   8640 bars). The committed JSON keeps Python's bare `NaN` literal
//!   byte-identical; the loader maps it to `null` and the test asserts the
//!   Rust side is `NaN`.

use std::fs;

use joseph_backtest_analytics::{MetricsRequest, compute_metrics, series::Timestamp};

const TOL: f64 = 1e-8;
/// Both values below this are treated as "zero" (float64 underflow floor),
/// so e.g. an underflowed risk-of-ruin compares equal on both sides.
const UNDERFLOW_FLOOR: f64 = 1e-292;

fn fixtures_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

struct Fixture {
    #[allow(dead_code)]
    name: &'static str,
    returns: Vec<f64>,
    ts: Vec<Timestamp>,
    benchmark: Option<Vec<f64>>,
    bench_ts: Option<Vec<Timestamp>>,
    ppy: f64,
    golden: serde_json::Value,
    /// Metric keys whose golden value was the literal `NaN`.
    nan_keys: Vec<String>,
}

impl Fixture {
    fn load(name: &'static str, has_benchmark: bool) -> Fixture {
        let (ts, returns) = load_csv(&format!("{name}_returns"));
        let (benchmark, bench_ts) = if has_benchmark {
            let (bt, bv) = load_csv(&format!("{name}_benchmark"));
            (Some(bv), Some(bt))
        } else {
            (None, None)
        };
        let raw = fs::read_to_string(fixtures_dir().join(format!("{name}.json")))
            .unwrap_or_else(|e| panic!("fixture {name}.json unreadable: {e}"));
        let (json_text, nan_keys) = strip_nan_literals(&raw);
        let golden: serde_json::Value = serde_json::from_str(&json_text)
            .unwrap_or_else(|e| panic!("fixture {name}.json unparseable: {e}"));
        Fixture {
            name,
            returns,
            ts,
            benchmark,
            bench_ts,
            ppy: golden["periods_per_year"]
                .as_f64()
                .expect("periods_per_year"),
            golden,
            nan_keys,
        }
    }

    fn request(&self) -> MetricsRequest {
        MetricsRequest::new(
            self.returns.clone(),
            self.ts.clone(),
            self.benchmark.clone(),
            self.bench_ts.clone(),
            self.ppy,
            self.golden["rf"].as_f64().unwrap_or(0.0),
        )
        .expect("fixture request must be valid")
    }

    /// Compares every scalar metric in the golden JSON; returns the number
    /// checked.
    fn check_scalars(&self, out: &joseph_backtest_analytics::MetricsOutput) -> usize {
        let golden_metrics = self
            .golden
            .get("metrics")
            .and_then(serde_json::Value::as_object)
            .unwrap_or_else(|| panic!("{}: no metrics object", self.name));
        let mut checked = 0usize;
        for (key, _golden_val) in golden_metrics {
            // The generator recorded alpha/beta swapped (see module docs);
            // cross-check the crate's correct values against the swapped
            // keys.
            let want_key = match key.as_str() {
                "alpha" => "beta",
                "beta" => "alpha",
                other => other,
            };
            let want = &golden_metrics[want_key];
            if want.is_null() {
                // A NaN literal (mapped to null by the loader): the Rust
                // side must be NaN too.
                assert!(
                    self.nan_keys.iter().any(|k| k == key),
                    "{}: golden {key} is null but was not a recorded NaN",
                    self.name
                );
                let got = out
                    .scalars
                    .get(key)
                    .unwrap_or_else(|| panic!("{}: metric {key} missing", self.name));
                assert!(
                    got.is_nan(),
                    "{}: {key} should be NaN (fixture convention), got {got}",
                    self.name
                );
                checked += 1;
                continue;
            }
            let want_f = want
                .as_f64()
                .unwrap_or_else(|| panic!("{}: golden {key} is not a number", self.name));
            let got = out
                .scalars
                .get(key)
                .unwrap_or_else(|| panic!("{}: metric {key} missing from output", self.name));
            assert_close(&format!("{}:{key}", self.name), *got, want_f);
            checked += 1;
        }
        assert_eq!(
            checked,
            golden_metrics.len(),
            "{}: every golden metric must be checked",
            self.name
        );
        checked
    }

    fn check_monthly(&self, out: &joseph_backtest_analytics::MetricsOutput) -> usize {
        let golden = self
            .golden
            .get("structured")
            .and_then(|s| s.get("monthly_returns"))
            .and_then(serde_json::Value::as_object)
            .unwrap_or_else(|| panic!("{}: no monthly_returns", self.name));
        assert_eq!(
            out.monthly_returns.len(),
            golden.len(),
            "{}: monthly key count",
            self.name
        );
        for (k, v) in golden {
            let got = out
                .monthly_returns
                .get(k)
                .unwrap_or_else(|| panic!("{}: monthly {k} missing", self.name));
            assert_close(
                &format!("{}:monthly[{k}]", self.name),
                *got,
                v.as_f64().expect("monthly value"),
            );
        }
        golden.len()
    }

    fn check_drawdown_details(&self, out: &joseph_backtest_analytics::MetricsOutput) -> usize {
        let golden = self
            .golden
            .get("structured")
            .and_then(|s| s.get("drawdown_details"))
            .and_then(serde_json::Value::as_array)
            .unwrap_or_else(|| panic!("{}: no drawdown_details", self.name));
        assert_eq!(
            out.drawdown_details.len(),
            golden.len(),
            "{}: drawdown episode count",
            self.name
        );
        for (i, (got, want)) in out.drawdown_details.iter().zip(golden.iter()).enumerate() {
            let ctx = format!("{}:dd[{i}]", self.name);
            assert_eq!(got.start, want["start"].as_str().unwrap(), "{ctx} start");
            assert_eq!(got.valley, want["valley"].as_str().unwrap(), "{ctx} valley");
            assert_eq!(got.end, want["end"].as_str().unwrap(), "{ctx} end");
            assert_close(
                &format!("{ctx} days"),
                got.days,
                want["days"].as_f64().unwrap(),
            );
            assert_close(
                &format!("{ctx} max_drawdown"),
                got.max_drawdown,
                want["max drawdown"].as_f64().unwrap(),
            );
            // Golden `null` marks episodes where the outlier-cleaned slice
            // is empty (pandas `.min()` of nothing → NaN); our side must be
            // NaN there, and parity-checked otherwise.
            match want["99% max drawdown"].as_f64() {
                Some(w) => assert_close(&format!("{ctx} max_drawdown_99"), got.max_drawdown_99, w),
                None => assert!(
                    got.max_drawdown_99.is_nan(),
                    "{ctx} 99% dd: golden null, got {:?}",
                    got.max_drawdown_99
                ),
            }
        }
        golden.len()
    }
}

fn assert_close(context: &str, got: f64, want: f64) {
    let both_tiny = got.abs() < UNDERFLOW_FLOOR && want.abs() < UNDERFLOW_FLOOR;
    assert!(
        both_tiny || (got - want).abs() <= TOL * got.abs().max(want.abs()),
        "{context}: got {got:?}, want {want:?} (rel tol {TOL})"
    );
}

fn load_csv(name: &str) -> (Vec<Timestamp>, Vec<f64>) {
    let path = fixtures_dir().join(format!("{name}.csv"));
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{name}.csv: {e}"));
    let mut ts = Vec::new();
    let mut vals = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if i == 0 || line.trim().is_empty() {
            continue; // header + trailing newline
        }
        let (t, v) = line
            .split_once(',')
            .unwrap_or_else(|| panic!("{name}.csv line {}: no comma", i + 1));
        ts.push(Timestamp::parse(t.trim()).expect("csv timestamp"));
        vals.push(v.trim().parse::<f64>().expect("csv return value"));
    }
    assert!(!ts.is_empty(), "{name}.csv empty");
    (ts, vals)
}

/// Maps bare `NaN` value literals (outside JSON strings) to `null`,
/// reporting the keys they belonged to. The committed fixtures keep Python's
/// `NaN` byte-identical; serde_json refuses it, so the loader normalizes.
fn strip_nan_literals(raw: &str) -> (String, Vec<String>) {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut in_string = false;
    let mut escaped = false;
    let mut nan_keys = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i] as char;
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            i += 1;
        } else if c == '"' {
            in_string = true;
            out.push(c);
            i += 1;
        } else if raw[i..].starts_with("NaN") {
            // Value position: the key is the nearest quoted string before it.
            let key = out
                .rfind('"')
                .and_then(|close| {
                    out[..close]
                        .rfind('"')
                        .map(|open| out[open + 1..close].to_string())
                })
                .unwrap_or_else(|| "<unknown>".to_string());
            nan_keys.push(key);
            out.push_str("null");
            i += 3;
        } else {
            out.push(c);
            i += 1;
        }
    }
    (out, nan_keys)
}

const BENCH_KEYS: [&str; 5] = [
    "treynor_ratio",
    "r_squared",
    "information_ratio",
    "alpha",
    "beta",
];

#[test]
fn daily_2y_scalar_parity() {
    let fx = Fixture::load("daily_2y", false);
    let out = compute_metrics(&fx.request());
    let checked = fx.check_scalars(&out);
    assert!(
        checked >= 48,
        "daily_2y should check ≥48 metrics, got {checked}"
    );
    // QE: benchmark-dependent keys absent without a benchmark.
    for key in BENCH_KEYS {
        assert!(
            !out.scalars.contains_key(key),
            "daily_2y: {key} must be absent without a benchmark"
        );
    }
}

#[test]
fn daily_2y_with_bench_scalar_parity() {
    let fx = Fixture::load("daily_2y_with_bench", true);
    let out = compute_metrics(&fx.request());
    let checked = fx.check_scalars(&out);
    assert!(
        checked >= 53,
        "bench fixture should check ≥53 metrics, got {checked}"
    );
    // The alpha/beta cross-check is inside check_scalars (fixture keys are
    // swapped by the generator); verify the swap proof internally too:
    // treynor = comp / beta_true, and golden["alpha"] holds beta_true.
    let comp = out.scalars["comp"];
    let beta = out.scalars["beta"];
    let treynor = out.scalars["treynor_ratio"];
    assert_close("treynor identity", treynor, comp / beta);
    let golden_alpha_key = fx.golden["metrics"]["alpha"].as_f64().unwrap();
    assert_close("golden alpha key == true beta", golden_alpha_key, beta);
}

#[test]
fn intraday_5m_scalar_parity() {
    let fx = Fixture::load("intraday_5m", false);
    let out = compute_metrics(&fx.request());
    let checked = fx.check_scalars(&out);
    assert!(
        checked >= 48,
        "intraday should check ≥48 metrics, got {checked}"
    );
    // Pinned NaN: rolling window (105120) exceeds the series (8640 bars).
    assert!(out.scalars["implied_volatility"].is_nan());
    assert!(fx.nan_keys.iter().any(|k| k == "implied_volatility"));
}

#[test]
fn zero_heavy_scalar_parity() {
    let fx = Fixture::load("zero_heavy", false);
    let out = compute_metrics(&fx.request());
    let checked = fx.check_scalars(&out);
    assert!(
        checked >= 48,
        "zero_heavy should check ≥48 metrics, got {checked}"
    );
    // Pinned edge conventions: 60% zeros → exposure rounds up to 0.36 and
    // win_rate excludes flat bars from both sides.
    assert_close("zero_heavy:exposure", out.scalars["exposure"], 0.36);
}

#[test]
fn monthly_returns_parity_all_fixtures() {
    for (name, has_bench) in [
        ("daily_2y", false),
        ("daily_2y_with_bench", true),
        ("intraday_5m", false),
        ("zero_heavy", false),
    ] {
        let fx = Fixture::load(name, has_bench);
        let out = compute_metrics(&fx.request());
        let checked = fx.check_monthly(&out);
        assert!(checked >= 1, "{name}: monthly pivot checked");
    }
}

#[test]
fn drawdown_details_parity_all_fixtures() {
    for (name, has_bench) in [
        ("daily_2y", false),
        ("daily_2y_with_bench", true),
        ("intraday_5m", false),
        ("zero_heavy", false),
    ] {
        let fx = Fixture::load(name, has_bench);
        let out = compute_metrics(&fx.request());
        let checked = fx.check_drawdown_details(&out);
        assert!(checked >= 2, "{name}: drawdown episodes checked");
    }
}

#[test]
fn benchmark_absent_yields_null_not_crash() {
    // QE acceptance: without a benchmark the five benchmark-dependent keys
    // are absent from scalars and serialize as JSON null.
    for name in ["daily_2y", "intraday_5m", "zero_heavy"] {
        let fx = Fixture::load(name, false);
        let out = compute_metrics(&fx.request());
        for key in BENCH_KEYS {
            assert!(!out.scalars.contains_key(key), "{name}: {key} present?!");
        }
        let bundle = joseph_backtest_analytics::compute_bundle_from_json(
            &serde_json::json!({
                "returns": fx.returns,
                "timestamps": fx.ts.iter().map(|t| t.raw()).collect::<Vec<_>>(),
                "periods_per_year": fx.ppy,
            })
            .to_string(),
        )
        .expect("bundle builds");
        for key in BENCH_KEYS {
            assert!(
                bundle["metrics"][key]["value"].is_null(),
                "{name}: bundle {key} must be null without a benchmark"
            );
        }
    }
}
