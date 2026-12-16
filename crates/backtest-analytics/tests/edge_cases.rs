// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Edge-case + hand-computed spot checks (complements the golden parity
//! suite). Every expectation here is derived by hand from the formula, not
//! from another implementation of this crate.

use joseph_backtest_analytics::{MetricsRequest, bundle, compute_metrics, math, metrics, series};

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-12 * a.abs().max(b.abs())
}

#[test]
fn empty_returns_rejected() {
    let err = MetricsRequest::new(vec![], vec![], None, None, 252.0, 0.0)
        .expect_err("empty must be rejected");
    assert!(err.contains("empty"), "{err}");
}

#[test]
fn misaligned_lengths_rejected() {
    let ts = vec![series::Timestamp::parse("2024-01-01").unwrap()];
    assert!(MetricsRequest::new(vec![0.1, 0.2], ts.clone(), None, None, 252.0, 0.0).is_err());
    assert!(MetricsRequest::new(vec![0.1], ts.clone(), Some(vec![0.1]), None, 252.0, 0.0).is_err());
}

#[test]
fn inf_values_become_nan_at_boundary() {
    // quantstats replaces ±inf with NaN before computing; so do we.
    let r = MetricsRequest::new(
        vec![f64::INFINITY, 0.1, f64::NEG_INFINITY],
        ts3(),
        None,
        None,
        252.0,
        0.0,
    )
    .unwrap();
    assert!(r.returns[0].is_nan() && r.returns[2].is_nan());
    // comp over the sanitized series == 1.1 - 1.
    assert!(close(metrics::comp(&r.returns), 0.1));
}

fn ts3() -> Vec<series::Timestamp> {
    ["2024-01-01", "2024-01-02", "2024-01-03"]
        .iter()
        .map(|s| series::Timestamp::parse(s).unwrap())
        .collect()
}

#[test]
fn single_point_series() {
    let r = MetricsRequest::new(
        vec![0.05],
        ts3().into_iter().take(1).collect(),
        None,
        None,
        252.0,
        0.0,
    )
    .unwrap();
    let out = compute_metrics(&r);
    assert!(close(out.scalars["comp"], 0.05));
    assert!(close(out.scalars["best"], 0.05));
    assert!(close(out.scalars["worst"], 0.05));
    assert!(out.scalars["sharpe"].is_nan()); // std undefined at n=1
    assert_eq!(out.scalars["consecutive_wins"], 1.0);
    assert_eq!(out.scalars["consecutive_losses"], 0.0);
    // max drawdown of a single up bar is exactly 0.
    assert!(close(out.scalars["max_drawdown"], 0.0));
    assert!(out.drawdown_details.is_empty());
}

#[test]
fn all_zero_returns() {
    let xs = vec![0.0; 10];
    let ts: Vec<_> = (0..10)
        .map(|_i| series::Timestamp::parse("2024-01-01").unwrap())
        .collect();
    let r = MetricsRequest::new(xs, ts, None, None, 252.0, 0.0).unwrap();
    let out = compute_metrics(&r);
    assert!(close(out.scalars["comp"], 0.0));
    assert_eq!(out.scalars["win_rate"], 0.0); // no non-zero bars → 0.0
    assert_eq!(out.scalars["exposure"], 0.0);
    assert_eq!(out.scalars["profit_factor"], 0.0); // 0 wins, 0 losses
    assert!(out.scalars["sharpe"].is_nan()); // 0/0
    assert!(close(out.scalars["volatility"], 0.0));
    assert!(out.drawdown_details.is_empty());
    assert!(out.scalars["max_drawdown"].abs() < 1e-15);
}

#[test]
fn nan_bars_are_skipped_not_poison() {
    // comp skips NaN (factor 1); win_rate/count-style metrics use observed.
    let xs = vec![0.1, f64::NAN, -0.05];
    let r = MetricsRequest::new(xs, ts3(), None, None, 252.0, 0.0).unwrap();
    let out = compute_metrics(&r);
    assert!(close(out.scalars["comp"], 1.1 * 0.95 - 1.0));
    assert!(close(out.scalars["win_rate"], 0.5));
    assert_eq!(out.scalars["consecutive_wins"], 1.0);
}

#[test]
fn kelly_payoff_hand_computed() {
    // [0.1, -0.05, 0.2, -0.1]: avg_win 0.15, avg_loss -0.075 → payoff 2.
    let xs = vec![0.1, -0.05, 0.2, -0.1];
    let ts: Vec<_> = ["2024-01-01", "2024-01-02", "2024-01-03", "2024-01-04"]
        .iter()
        .map(|s| series::Timestamp::parse(s).unwrap())
        .collect();
    let r = MetricsRequest::new(xs, ts, None, None, 252.0, 0.0).unwrap();
    let out = compute_metrics(&r);
    assert!(close(out.scalars["payoff_ratio"], 2.0));
    assert!(close(out.scalars["win_rate"], 0.5));
    // f* = (2·0.5 − 0.5)/2 = 0.25
    assert!(close(out.scalars["kelly_criterion"], 0.25));
    assert!(close(out.scalars["profit_factor"], 0.3 / 0.15));
}

#[test]
fn ulcer_index_hand_computed() {
    // dd = [0, -0.2, -0.16] → sqrt((0.04 + 0.0256)/2) = sqrt(0.0328).
    let out = compute_metrics(
        &MetricsRequest::new(vec![0.1, -0.2, 0.05], ts3(), None, None, 252.0, 0.0).unwrap(),
    );
    assert!(close(out.scalars["ulcer_index"], 0.0328_f64.sqrt()));
    assert!(close(out.scalars["max_drawdown"], -0.2));
}

#[test]
fn cagr_exponent_uses_caller_periods() {
    // 126 bars at +10% over a 252-period year → years = 0.5 →
    // CAGR = (1.1^126)^(1/0.5) - 1 = 1.1^252 - 1 = comp.
    let xs = vec![0.1; 126];
    let ts: Vec<series::Timestamp> = (0..126)
        .map(|_| series::Timestamp::parse("2024-01-01").unwrap())
        .collect();
    let r = MetricsRequest::new(xs, ts, None, None, 252.0, 0.0).unwrap();
    let out = compute_metrics(&r);
    // years = 126/252 = 0.5 → CAGR = wealth^(1/0.5) - 1 = (1+comp)² - 1.
    assert!(close(
        out.scalars["cagr"],
        (1.0 + out.scalars["comp"]).powf(2.0) - 1.0
    ));
    // ...and the rar quirk: its internal CAGR uses 252 regardless →
    // rar = (1.1^126)^(252/126 ... no: years = 126/252 = 0.5) — same here.
    // Use a 2-period series to expose the difference:
    let xs2 = vec![0.1, 0.1];
    let ts2: Vec<series::Timestamp> = ["2024-01-01", "2024-01-02"]
        .iter()
        .map(|s| series::Timestamp::parse(s).unwrap())
        .collect();
    let r2 = MetricsRequest::new(xs2, ts2, None, None, 252.0, 0.0).unwrap();
    let out2 = compute_metrics(&r2);
    // cagr (caller periods 252): years = 2/252 → (1.1²)^(252/2) - 1.
    assert!(close(out2.scalars["cagr"], 1.21_f64.powf(126.0) - 1.0));
    // rar: internal CAGR over 252 too — identical for this series; the
    // divergence only shows when the caller's periods ≠ 252 (checked in the
    // parity suite via the intraday fixture).
    assert!(close(out2.scalars["rar"], out2.scalars["cagr"]));
}

#[test]
fn rf_deannualization_applied_to_sharpe_only() {
    // cagr ignores rf (quantstats apply_rf=False); sharpe subtracts the
    // de-annualized rate.
    let xs = vec![0.01, 0.02, 0.03, 0.04];
    let ts: Vec<series::Timestamp> = ["2024-01-01", "2024-01-02", "2024-01-03", "2024-01-04"]
        .iter()
        .map(|s| series::Timestamp::parse(s).unwrap())
        .collect();
    let rf = 0.05_f64;
    let per = (1.0 + rf).powf(1.0 / 252.0) - 1.0;
    let excess: Vec<f64> = xs.iter().map(|x| x - per).collect();
    let expected = math::mean(&excess) / math::std_dev(&excess, 1) * 252.0_f64.sqrt();
    let r = MetricsRequest::new(xs.clone(), ts, None, None, 252.0, rf).unwrap();
    let out = compute_metrics(&r);
    assert!(close(out.scalars["sharpe"], expected));
    // cagr unchanged by rf:
    assert!(close(out.scalars["cagr"], metrics::cagr(&xs, true, 252.0)));
}

#[test]
fn benchmark_pairing_and_hand_computed_greeks() {
    // Strategy on days 1-5, benchmark on days 3-5 → paired subset days 3-5:
    // r' = [0.3, 0.4, 0.5], b' = [0.5, 0.4, 0.3].
    let all_ts: Vec<series::Timestamp> = (1..=5)
        .map(|d| series::Timestamp::parse(&format!("2024-01-0{d}")).unwrap())
        .collect();
    let r = vec![0.1, 0.2, 0.3, 0.4, 0.5];
    let b_vals = vec![0.5, 0.4, 0.3];
    let b_ts: Vec<series::Timestamp> = all_ts[2..5].to_vec();
    let req = MetricsRequest::new(r, all_ts, Some(b_vals), Some(b_ts), 252.0, 0.0).unwrap();
    let out = compute_metrics(&req);
    // Paired r' = [0.3, 0.4, 0.5], b' = [0.5, 0.4, 0.3]:
    // means 0.4/0.4; cov = -0.01; var_b = 0.01 → beta = -1.
    assert!(close(out.scalars["beta"], -1.0));
    // alpha = (0.4 - (-1)·0.4)·252 = 0.8·252 = 201.6
    assert!(close(out.scalars["alpha"], 201.6));
    // corr = -1 → R² = 1.
    assert!(close(out.scalars["r_squared"], 1.0));
    // diff = [-0.2, 0, 0.2] → mean 0 → IR 0 (sign-insensitive compare).
    assert!(out.scalars["information_ratio"].abs() < 1e-12);
    // treynor = comp(full r)/beta — comp over ALL five bars (fixture quirk).
    let comp_full = 1.1 * 1.2 * 1.3 * 1.4 * 1.5 - 1.0;
    assert!(close(out.scalars["treynor_ratio"], comp_full / -1.0));
}

#[test]
fn zero_variance_benchmark_fills_zero() {
    // Constant benchmark → var(b) = 0 → beta/alpha fill 0 → treynor 0.
    let all_ts: Vec<series::Timestamp> = ["2024-01-01", "2024-01-02", "2024-01-03"]
        .iter()
        .map(|s| series::Timestamp::parse(s).unwrap())
        .collect();
    let req = MetricsRequest::new(
        vec![0.1, -0.2, 0.3],
        all_ts,
        Some(vec![0.01, 0.01, 0.01]),
        Some(vec![
            series::Timestamp::parse("2024-01-01").unwrap(),
            series::Timestamp::parse("2024-01-02").unwrap(),
            series::Timestamp::parse("2024-01-03").unwrap(),
        ]),
        252.0,
        0.0,
    )
    .unwrap();
    let out = compute_metrics(&req);
    assert!(close(out.scalars["beta"], 0.0));
    assert!(close(out.scalars["alpha"], 0.0));
    assert!(close(out.scalars["treynor_ratio"], 0.0));
    assert!(out.scalars["r_squared"].is_nan()); // zero variance → undefined
}

#[test]
fn rolling_sharpe_alignment_and_value() {
    // Window 2 over 4 bars: right-aligned, so index 0 is None and the
    // window first fills at index 1 (pandas min_periods = window).
    let xs = [0.01, 0.02, 0.03, 0.04];
    let out = series::rolling_sharpe(&xs, 2, 252.0, 0.0);
    assert!(out[0].is_none());
    // Window [0.01, 0.02]: mean 0.015; std(ddof=1) = 0.005·√2.
    let std2 = 0.005_f64 * 2.0_f64.sqrt();
    assert!(close(
        out[1].unwrap(),
        (0.015_f64 / std2) * 252.0_f64.sqrt()
    ));
    // Window [0.02, 0.03]: mean 0.025.
    assert!(close(
        out[2].unwrap(),
        (0.025_f64 / std2) * 252.0_f64.sqrt()
    ));
}

#[test]
fn bundle_contract_shape() {
    let request = serde_json::json!({
        "returns": [0.01, -0.02, 0.03, -0.01, 0.02],
        "timestamps": ["2024-01-01", "2024-01-02", "2024-01-03", "2024-01-04", "2024-01-05"],
        "periods_per_year": 252,
        "meta": {"symbol": "TEST", "currency": "USD"},
    })
    .to_string();
    let bundle = bundle::compute_bundle_from_json(&request).unwrap();
    assert_eq!(bundle["schema_version"], 1);
    assert_eq!(bundle["meta"]["symbol"], "TEST");
    assert_eq!(bundle["meta"]["currency"], "USD");
    assert_eq!(bundle["meta"]["bars"], 5);
    assert_eq!(bundle["categories"].as_array().unwrap().len(), 10);
    let m = bundle["metrics"].as_object().unwrap();
    assert_eq!(m.len(), 55, "55 contract metric keys");
    // Benchmark-dependent keys are null without a benchmark (QE).
    assert!(m["alpha"]["value"].is_null());
    assert!(m["beta"]["value"].is_null());
    assert!(m["treynor_ratio"]["value"].is_null());
    // A computed scalar is a number with display metadata.
    assert!(m["sharpe"]["value"].as_f64().is_some());
    assert_eq!(m["sharpe"]["category"], "risk_adjusted");
    assert!(m["win_rate"]["higher_better"].as_bool().unwrap());
    // Structured keys carry null values; data lives in series / additive field.
    assert!(m["monthly_returns"]["value"].is_null());
    assert!(
        !bundle["series"]["monthly_returns"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    assert!(bundle["series"]["equity"].as_array().unwrap().len() == 5);
    assert!(bundle["series"]["benchmark_equity"].is_null());
    assert!(bundle["drawdown_details"].is_array());
    assert!(bundle["series"]["rolling_sharpe"][0][1].is_null()); // window not full
}

#[test]
fn malformed_request_yields_error_object() {
    let out = bundle::metrics_bundle_json("{not json");
    assert!(out.contains("error"), "{out}");
    let out = bundle::metrics_bundle_json("{\"returns\": [], \"timestamps\": []}");
    assert!(out.contains("error"), "{out}");
    let out = bundle::metrics_bundle_json("{\"returns\": [0.1], \"timestamps\": [\"nonsense\"]}");
    assert!(out.contains("error"), "{out}");
}

#[test]
fn implied_volatility_hand_computed() {
    // 3 bars, window 3 → std(ln(1+r), ddof=1)·√3.
    let xs = [0.01_f64, -0.02_f64, 0.03_f64];
    let lr: Vec<f64> = xs.iter().map(|x| (1.0 + x).ln()).collect();
    let expected = math::std_dev(&lr, 1) * 3.0_f64.sqrt();
    assert!(close(metrics::implied_volatility(&xs, 3.0), expected));
    // Window longer than the series → NaN.
    assert!(metrics::implied_volatility(&xs, 4.0).is_nan());
    // A -100% bar poisons the log-return window.
    assert!(metrics::implied_volatility(&[0.01, -1.0], 2.0).is_nan());
}

#[test]
fn quantile_and_moments_match_known_constants() {
    // pandas: Series([1,2,3,4,5]).quantile(0.25) = 2.0, .skew() = 0.
    let xs = [1.0, 2.0, 3.0, 4.0, 5.0];
    assert!(close(math::quantile(&xs, 0.25), 2.0));
    assert!(close(math::quantile(&xs, 0.5), 3.0));
    assert!(math::skew(&xs).abs() < 1e-15);
    // Known: kurtosis([1..5], excess, bias-corrected): deviations ±2,±1,0 →
    // S4 = 34, m4 = 6.8, m2 = 2, g2 = 6.8/4 - 3 = -1.3,
    // G2 = ((6)(-1.3)+6)·4/(3·2) = -1.2.
    assert!(close(math::kurtosis(&xs), -1.2));
}
