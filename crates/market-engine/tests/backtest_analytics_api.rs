// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The backtest analytics API (`/v1/backtests/compare`,
//! `/v1/backtests/tearsheet`, `/v1/backtests/walk-forward`),
//! replaying the Python service's `tests/unit/scripts/test_tearsheet.py`,
//! `test_compare_service.py` and `test_walk_forward_service.py` cases:
//! the ranking rule and the warnings, the fold mechanics and the
//! robustness verdict, the tearsheet formatting and escaping, and the
//! endpoints' refusals. The full race and fold runs go through the
//! Market service's Python environment and skip without one.

mod support;

use joseph_market_core::Market;
use joseph_market_engine::{
    api::{
        V1Options,
        auth::{AuthPolicy, StaticTokens},
        backtest_analytics::{
            compare::{self, LeaderboardRow},
            tearsheet, walk_forward,
        },
        instruments::StaticDirectory,
    },
    app_with,
    demo::{self, DemoVenue},
};
use reqwest::{Client, Method};
use serde_json::{Value, json};
use std::{path::PathBuf, process::Command, sync::Arc};
use support::{TestClock, serve};

/// One day in milliseconds.
const DAY_MS: i64 = 86_400_000;
/// The markers a self-contained document must not carry (Python
/// `test_tearsheet.EXTERNAL_MARKERS`).
const EXTERNAL_MARKERS: [&str; 8] = [
    "http://",
    "https://",
    "<link",
    "src=",
    "@import",
    "url(",
    "fetch(",
    "XMLHttpRequest",
];

/// Builds one synthetic metric (Python `test_tearsheet._metric`).
fn metric(value: Option<f64>, fmt: &str, category: &str, higher: Option<bool>) -> Value {
    json!({
        "value": value,
        "fmt": fmt,
        "category": category,
        "higher_better": higher,
        "label": "Label",
        "description": "Description.",
    })
}

/// Builds the synthetic tearsheet bundle (Python `test_tearsheet._synthetic`).
fn synthetic_bundle() -> Value {
    synthetic_with(
        "SYNTH:X",
        None,
        None,
        None,
        json!({"2026-01": 0.05}),
        None,
        None,
    )
}

/// Builds a synthetic bundle with the section overrides (Python
/// `test_tearsheet._synthetic`).
#[allow(clippy::too_many_arguments)]
fn synthetic_with(
    symbol: &str,
    equity: Option<Value>,
    benchmark: Option<Value>,
    drawdown: Option<Value>,
    monthly: Value,
    rolling: Option<Value>,
    metrics: Option<Value>,
) -> Value {
    json!({
        "schema_version": 1,
        "meta": {
            "symbol": symbol,
            "strategy_id": "s",
            "bars": 3,
            "bar_seconds": 86400,
            "periods_per_year": 365,
            "start": "2026-01-01",
            "end": "2026-01-03",
            "currency": "USD",
        },
        "categories": [
            {"key": "returns", "label": "Returns", "order": 1},
            {"key": "win_loss", "label": "Win/Loss", "order": 2},
            {"key": "volatility", "label": "Volatility", "order": 3},
            {"key": "risk_adjusted", "label": "Risk-Adjusted", "order": 4},
            {"key": "probabilistic", "label": "Probabilistic", "order": 5},
            {"key": "tail_risk", "label": "Tail Risk", "order": 6},
            {"key": "distribution_shape", "label": "Distribution Shape", "order": 7},
            {"key": "benchmark_relative", "label": "Benchmark-Relative", "order": 8},
            {"key": "drawdown", "label": "Drawdown", "order": 9},
            {"key": "montecarlo", "label": "Monte Carlo", "order": 10},
        ],
        "metrics": metrics.unwrap_or(json!({
            "comp": metric(Some(0.1234), "pct", "returns", Some(true)),
            "sharpe": metric(Some(1.5), "ratio", "risk_adjusted", Some(true)),
            "consecutive_wins": metric(Some(3.0), "count", "win_loss", Some(true)),
            "avg_win": metric(Some(1234.5), "currency", "win_loss", Some(true)),
            "under_water": metric(Some(5.0), "days", "drawdown", None),
            "skew": metric(Some(0.2), "ratio", "distribution_shape", None),
            "max_drawdown": metric(Some(-0.25), "pct", "drawdown", Some(true)),
            "alpha": metric(None, "pct", "benchmark_relative", Some(true)),
        })),
        "series": {
            "equity": equity.unwrap_or(json!([[0, 1.0], [DAY_MS, 1.1], [2 * DAY_MS, 0.99]])),
            "benchmark_equity": benchmark,
            "drawdown": drawdown.unwrap_or(json!([[0, 0.0], [DAY_MS, -0.1], [2 * DAY_MS, 0.0]])),
            "monthly_returns": monthly,
            "rolling_sharpe": rolling.unwrap_or(json!([[0, 0.5], [DAY_MS, -0.2], [2 * DAY_MS, 1.0]])),
        },
    })
}

/// Serves the DEMO market with the analytics routes and returns the
/// base URL. The tearsheet routes need no script worker.
async fn start() -> String {
    let clock = TestClock::at(support::NOW_MS);
    let venue = Arc::new(DemoVenue::new(clock.clone(), demo::STREAM_INTERVAL));
    let directory = Arc::new(StaticDirectory::new(venue.listings(support::NOW_MS)));
    let options = V1Options {
        venues: vec![joseph_contracts::Venue::Mock],
        auth: AuthPolicy {
            authenticator: Arc::new(StaticTokens::parse("alpha:tenant-01:user-01").unwrap()),
            required: false,
        },
        instruments: directory,
        ..V1Options::default()
    };
    let market = Market::new(venue, clock.clone());
    // The lib.rs router merge already serves this module's routes over
    // the v1 services; the test app is the merged router itself.
    let (app, _v1) = app_with(market, clock, PathBuf::new(), true, options);
    let (addr, _) = serve(app).await;
    format!("http://{addr}")
}

/// Sends `method path` with the optional token and JSON body.
async fn send(
    base: &str,
    method: Method,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (u16, Value, Option<String>) {
    let mut request = Client::new().request(method, format!("{base}{path}"));
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.unwrap();
    let status = response.status().as_u16();
    let disposition = response
        .headers()
        .get("content-disposition")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let text = response.text().await.unwrap();
    let parsed = if text.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&text).unwrap_or(Value::String(text.clone()))
    };
    (status, parsed, disposition)
}

/// Returns the command that starts the Market service's Python, or None
/// without one.
fn python() -> Option<Vec<String>> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let project = root.join("joseph-market-engine");
    for venv in [
        project.join(".venv/Scripts/python.exe"),
        project.join(".venv/bin/python"),
    ] {
        if venv.is_file() {
            return Some(vec![venv.display().to_string()]);
        }
    }
    if Command::new("uv")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
    {
        return Some(vec![
            "uv".to_owned(),
            "run".to_owned(),
            "--frozen".to_owned(),
            "--project".to_owned(),
            project.display().to_string(),
            "python".to_owned(),
        ]);
    }
    assert!(
        std::env::var("JOSEPH_REQUIRE_PYTHON_COMPAT").as_deref() != Ok("1"),
        "uv or a synced joseph-market-engine/.venv is required for the worker-backed tests"
    );
    eprintln!("skipping the worker-backed tests: no Market Python environment");
    None
}

/// Each fmt kind formats per the contract's rendering rules (Python
/// `test_tearsheet.test_formats`).
#[test]
fn formats() {
    assert_eq!(
        tearsheet::format_value(Some(0.1234), "pct", "USD"),
        "12.34%"
    );
    assert_eq!(tearsheet::format_value(Some(1.5), "ratio", "USD"), "1.50");
    assert_eq!(tearsheet::format_value(Some(3.0), "count", "USD"), "3");
    assert_eq!(
        tearsheet::format_value(Some(1234.5), "currency", "USD"),
        "$1,234.50"
    );
    assert_eq!(
        tearsheet::format_value(Some(1234.5), "currency", "EUR"),
        "\u{20ac}1,234.50"
    );
    assert_eq!(
        tearsheet::format_value(Some(5000.0), "currency", "XYZ"),
        "XYZ 5,000.00"
    );
    assert_eq!(tearsheet::format_value(Some(5.0), "days", "USD"), "5 days");
    assert_eq!(tearsheet::format_value(None, "pct", "USD"), "\u{2014}");
    assert_eq!(tearsheet::format_value(Some(1.5), "weird", "USD"), "1.5");
}

/// The higher_better colouring rule classifies every case (Python
/// `test_tearsheet.test_row_classes`).
#[test]
fn row_classes() {
    let row = |value: Option<f64>, higher: Option<bool>| {
        json!({"value": value, "fmt": "pct", "category": "returns",
               "higher_better": higher, "label": "L", "description": "D."})
    };
    let classify = |value: Value| {
        let metric: joseph_market_engine::api::backtest_analytics::bundle::AnalyticsMetric =
            serde_json::from_value(value).unwrap();
        tearsheet::row_class(&metric).to_owned()
    };
    assert_eq!(classify(row(Some(0.5), Some(true))), "good");
    assert_eq!(classify(row(Some(-0.5), Some(true))), "bad");
    assert_eq!(classify(row(Some(0.5), Some(false))), "bad");
    assert_eq!(classify(row(Some(-0.5), Some(false))), "good");
    assert_eq!(classify(row(Some(0.5), None)), "neutral");
    assert_eq!(classify(row(None, Some(true))), "null");
}

/// Oversized series stride down, keeping both endpoints (Python
/// `test_tearsheet.test_downsample`).
#[test]
fn downsample_keeps_both_endpoints() {
    let points: Vec<(i64, f64)> = (0..5000).map(|i| (i * DAY_MS, i as f64)).collect();
    let sampled = tearsheet::downsample(&points, tearsheet::MAX_CHART_POINTS);
    assert!(sampled.len() <= tearsheet::MAX_CHART_POINTS);
    assert_eq!(sampled[0], points[0]);
    assert_eq!(*sampled.last().unwrap(), points[points.len() - 1]);
    assert_eq!(
        tearsheet::downsample(&points[..10], tearsheet::MAX_CHART_POINTS),
        points[..10]
    );
}

/// Filenames are slug-safe: no spaces, colons or path separators
/// (Python `test_tearsheet.test_filename_for`).
#[test]
fn filename_is_slug_safe() {
    let meta: joseph_market_engine::api::backtest_analytics::bundle::AnalyticsMeta =
        serde_json::from_value(json!({
            "symbol": "SYNTH:X", "strategy_id": "s", "bars": 3,
            "bar_seconds": 86400, "periods_per_year": 365,
            "start": "2024-01-02 00:00:00", "end": "2025-12-05 00:00:00",
            "currency": "USD",
        }))
        .unwrap();
    let name = tearsheet::filename_for(&meta);
    assert!(name.ends_with(".html"));
    assert!(
        !name
            .chars()
            .any(|ch| !ch.is_ascii_alphanumeric() && !".-_".contains(ch))
    );
}

/// Traded strategies sort by return, highest first (Python
/// `test_compare_service.test_traded_strategies_rank_by_return`).
#[test]
fn traded_strategies_rank_by_return() {
    let row = |sid: &str, trades: i64, ret: f64| LeaderboardRow {
        strategy: sid.into(),
        total_trades: trades,
        total_return_pct: ret,
        ..LeaderboardRow::default()
    };
    let mut rows = vec![
        row("rsi", 1, -5.0),
        row("bollinger", 1, -3.0),
        row("macd", 1, -10.0),
        row("keltner", 1, -11.0),
    ];
    compare::rank_results(&mut rows);
    let ids: Vec<&str> = rows.iter().map(|row| row.strategy.as_str()).collect();
    assert_eq!(ids, ["bollinger", "rsi", "macd", "keltner"]);
    let ranks: Vec<usize> = rows.iter().map(|row| row.rank).collect();
    assert_eq!(ranks, [1, 2, 3, 4]);
}

/// A 0% no-trade strategy cannot outrank a trading loss (Python
/// `test_compare_service.test_no_trade_strategies_rank_last_and_never_win`).
#[test]
fn no_trade_strategies_rank_last_and_never_win() {
    let row = |sid: &str, trades: i64, ret: f64| LeaderboardRow {
        strategy: sid.into(),
        total_trades: trades,
        total_return_pct: ret,
        ..LeaderboardRow::default()
    };
    let mut rows = vec![row("loser", 1, -3.0), row("idle", 0, 0.0)];
    compare::rank_results(&mut rows);
    assert_eq!(rows[0].strategy, "loser");
    assert_eq!(rows.last().unwrap().strategy, "idle");
    assert_eq!(compare::pick_winner(&rows).as_deref(), Some("loser"));
}

/// With no trades at all there is no winner (Python
/// `test_compare_service.test_winner_is_none_when_nothing_traded`).
#[test]
fn winner_is_none_when_nothing_traded() {
    let row = |sid: &str| LeaderboardRow {
        strategy: sid.into(),
        ..LeaderboardRow::default()
    };
    let mut rows = vec![row("a"), row("b")];
    compare::rank_results(&mut rows);
    assert_eq!(compare::pick_winner(&rows), None);
}

/// A strategy in profit outranks the losers (Python
/// `test_compare_service.test_profitable_strategy_wins`).
#[test]
fn profitable_strategy_wins() {
    let row = |sid: &str, trades: i64, ret: f64| LeaderboardRow {
        strategy: sid.into(),
        total_trades: trades,
        total_return_pct: ret,
        ..LeaderboardRow::default()
    };
    let mut rows = vec![row("loss", 1, -3.0), row("win", 1, 10.0)];
    compare::rank_results(&mut rows);
    assert_eq!(compare::pick_winner(&rows).as_deref(), Some("win"));
}

/// The warning lists the strategies that did not trade (Python
/// `test_compare_service.test_warning_names_no_trade_strategies`).
#[test]
fn warning_names_no_trade_strategies() {
    let row = |sid: &str, trades: i64, ret: f64| LeaderboardRow {
        strategy: sid.into(),
        total_trades: trades,
        total_return_pct: ret,
        ..LeaderboardRow::default()
    };
    let rows = vec![row("a", 1, 1.0), row("b", 0, 0.0)];
    let script_ids: Vec<String> = ["a", "b"].iter().map(|s| s.to_string()).collect();
    let warnings = compare::build_warnings(&rows, Some(300), &script_ids);
    assert!(warnings.is_some());
    assert!(warnings.unwrap().contains("No trades in this period: b."));
}

/// Fewer than 220 bars warns that the SMA200 strategies cannot trade
/// (Python `test_compare_service.test_sma200_warning_on_short_history`).
#[test]
fn sma200_warning_on_short_history() {
    let row = LeaderboardRow {
        strategy: "plugin:classic:classic_rsi_pullback".into(),
        ..LeaderboardRow::default()
    };
    let script_ids = vec!["plugin:classic:classic_rsi_pullback".to_string()];
    let warnings = compare::build_warnings(&[row], Some(100), &script_ids).unwrap();
    assert!(warnings.contains("220"));
}

/// A long history where every strategy traded warns about nothing
/// (Python
/// `test_compare_service.test_no_warning_when_everything_traded_on_long_history`).
#[test]
fn no_warning_when_everything_traded_on_long_history() {
    let row = |sid: &str, trades: i64, ret: f64| LeaderboardRow {
        strategy: sid.into(),
        total_trades: trades,
        total_return_pct: ret,
        ..LeaderboardRow::default()
    };
    let rows = vec![row("a", 2, 1.0), row("b", 1, 0.5)];
    let script_ids: Vec<String> = ["a", "b"].iter().map(|s| s.to_string()).collect();
    assert_eq!(compare::build_warnings(&rows, Some(300), &script_ids), None);
}

/// An out-of-range commission is refused before any run (Python
/// `test_compare_service.test_compare_rejects_bad_costs`); the cost
/// scaling maps TradingMCP's percentages onto basis points.
#[test]
fn bad_costs_are_refused() {
    assert!(compare::validate_costs(10_000.0, 50.0, 0.0).is_some());
    assert!(compare::validate_costs(0.0, 0.1, 0.0).is_some());
    assert!(compare::validate_costs(-1.0, 0.1, 0.0).is_some());
    assert!(compare::validate_costs(10_000.0, -0.1, 0.0).is_some());
    assert!(compare::validate_costs(10_000.0, 0.1, 11.0).is_some());
    assert_eq!(compare::validate_costs(10_000.0, 0.1, 0.05), None);
    assert!((compare::commission_bps(0.1) - 10.0).abs() < f64::EPSILON);
    assert!((compare::slippage_bps(0.05) - 5.0).abs() < f64::EPSILON);
}

/// Two hundred bars in two folds split seventy thirty each (Python
/// `test_walk_forward_service.test_split_folds_boundaries`).
#[test]
fn split_folds_boundaries() {
    let folds = walk_forward::split_folds(200, 2, 0.7);
    assert_eq!(folds.len(), 2);
    assert_eq!(folds[0].start, 0);
    assert_eq!(folds[0].end, 100);
    assert_eq!(folds[0].split, 70);
    assert_eq!(folds[0].test_start, 70);
    assert_eq!(folds[1].start, 100);
    assert_eq!(folds[1].end, 200);
}

/// A fold whose train or test window is too small is skipped (Python
/// `test_walk_forward_service.test_split_folds_skips_tiny_windows`).
#[test]
fn split_folds_skips_tiny_windows() {
    assert!(walk_forward::split_folds(40, 2, 0.7).is_empty());
}

/// The robustness score's branches, ported exactly (Python
/// `test_walk_forward_service.test_losing_more_out_of_sample_is_not_robust`
/// and its siblings).
#[test]
fn fold_robustness_branches() {
    assert!((walk_forward::fold_robustness(-1.0, -2.0) - 0.5).abs() < 1e-9);
    assert!((walk_forward::fold_robustness(-2.0, -1.0) - 2.0).abs() < 1e-9);
    assert!((walk_forward::fold_robustness(2.0, 1.0) - 0.5).abs() < 1e-9);
    assert_eq!(walk_forward::fold_robustness(0.0, 0.0), 1.0);
    assert_eq!(walk_forward::fold_robustness(0.0, 1.0), 0.0);
    assert_eq!(walk_forward::fold_robustness(-1.0, 1.0), 0.0);
}

/// The average score maps to the four verdict bands (Python
/// `test_walk_forward_service.test_verdict_bands`).
#[test]
fn verdict_bands() {
    assert!(walk_forward::verdict(0.9).starts_with("ROBUST"));
    assert!(walk_forward::verdict(0.6).starts_with("MODERATE"));
    assert!(walk_forward::verdict(0.3).starts_with("WEAK"));
    assert!(walk_forward::verdict(0.1).starts_with("OVERFITTED"));
}

/// Trade returns compound into the total and the win rate (Python
/// `test_walk_forward_service.test_aggregate_trades_compounds_and_counts`
/// and `test_aggregate_trades_empty_is_flat`).
#[test]
fn aggregate_trades_compounds_and_counts() {
    let metrics = walk_forward::aggregate_trades(&[10.0, -5.0], 100.0, 252);
    assert_eq!(metrics.total_trades, 2);
    assert!((metrics.win_rate_pct - 50.0).abs() < 1e-9);
    assert!((metrics.total_return_pct - 4.5).abs() < 1e-9);
    let empty = walk_forward::aggregate_trades(&[], 100.0, 252);
    assert_eq!(empty.total_return_pct, 0.0);
    assert_eq!(empty.total_trades, 0);
}

/// A daily timeframe annualises over 365 bars (Python
/// `walk_forward.periods_per_year`).
#[test]
fn daily_annualisation() {
    assert_eq!(
        walk_forward::periods_per_year(joseph_contracts::Timeframe::Day),
        365
    );
}

/// The tearsheet endpoint renders the synthetic bundle's envelope and
/// document (Python `test_tearsheet` structural cases).
#[tokio::test]
async fn tearsheet_renders_the_synthetic_bundle() {
    let base = start().await;
    let bundle = synthetic_bundle();
    let (status, envelope, _) = send(
        &base,
        Method::POST,
        "/v1/backtests/tearsheet",
        Some("alpha"),
        Some(bundle.clone()),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(envelope["content_type"], json!("text/html"));
    assert_eq!(
        envelope["size_bytes"],
        json!(envelope["html"].as_str().unwrap().len())
    );
    let document = envelope["html"].as_str().unwrap();
    assert!(document.starts_with("<!doctype html>"));
    for marker in EXTERNAL_MARKERS {
        assert!(!document.contains(marker), "{marker}");
    }
    for section in [
        "chart-equity",
        "chart-drawdown",
        "chart-monthly",
        "chart-rolling",
    ] {
        assert!(document.contains(&format!("id=\"{section}\"")), "{section}");
    }
    assert!(document.matches("<svg").count() >= 5);
    assert!(document.contains("id=\"eq-toggle\""));
    assert!(document.contains("jtToggleLog"));
    assert!(document.contains("id=\"eq-log\""));
    assert!(document.contains("style=\"display:none\""));
    assert!(document.contains("<tr class=\"good\">"));
    assert!(document.contains("<tr class=\"bad\">"));
    assert!(document.contains("<tr class=\"neutral\">"));
    assert!(document.contains("<tr class=\"null\">"));
    assert!(document.contains("12.34%"));
    assert!(document.contains("1.50"));
    assert!(document.contains("$1,234.50"));
    assert!(document.contains("5 days"));
    assert!(document.contains("Joseph Backtest Tearsheet"));
    assert!(document.contains("SYNTH:X"));
    assert!(document.contains("2026-01-01"));
    assert!(document.contains("v1"));
    // The same bundle always renders the same bytes.
    let (_, again, _) = send(
        &base,
        Method::POST,
        "/v1/backtests/tearsheet",
        Some("alpha"),
        Some(bundle.clone()),
    )
    .await;
    assert_eq!(again["html"], envelope["html"]);
    // The download button gets the document with attachment headers.
    let (status, document, disposition) = send(
        &base,
        Method::POST,
        "/v1/backtests/tearsheet?mode=html",
        Some("alpha"),
        Some(bundle),
    )
    .await;
    assert_eq!(status, 200);
    let document = match document {
        Value::String(text) => text,
        other => panic!("the html mode answers a document, not JSON: {other}"),
    };
    assert!(document.starts_with("<!doctype html>"));
    let disposition = disposition.unwrap_or_default();
    assert!(
        disposition.starts_with("attachment; filename=\"tearsheet-"),
        "{disposition}"
    );
    assert!(disposition.ends_with(".html\""), "{disposition}");
}

/// The endpoint's refusals: anonymous, a bad mode and an invalid body
/// (Python parity: the route needs a token and a contract bundle).
#[tokio::test]
async fn tearsheet_refusals() {
    let base = start().await;
    let bundle = synthetic_bundle();
    let (status, _, _) = send(
        &base,
        Method::POST,
        "/v1/backtests/tearsheet",
        None,
        Some(bundle.clone()),
    )
    .await;
    assert_eq!(status, 401);
    let (status, refusal, _) = send(
        &base,
        Method::POST,
        "/v1/backtests/tearsheet?mode=bogus",
        Some("alpha"),
        Some(bundle.clone()),
    )
    .await;
    assert_eq!(status, 422, "{refusal}");
    assert_eq!(refusal["code"], json!("VALIDATION_FAILED"));
    let (status, refusal, _) = send(
        &base,
        Method::POST,
        "/v1/backtests/tearsheet",
        Some("alpha"),
        Some(json!({"schema_version": 1})),
    )
    .await;
    assert_eq!(status, 422, "{refusal}");
    assert_eq!(refusal["code"], json!("VALIDATION_FAILED"));
}

/// Dynamic strings are escaped; injected markup never renders (Python
/// `test_tearsheet.test_escaping`).
#[tokio::test]
async fn tearsheet_escapes_dynamic_strings() {
    let base = start().await;
    let (_, envelope, _) = send(
        &base,
        Method::POST,
        "/v1/backtests/tearsheet",
        Some("alpha"),
        Some(synthetic_with(
            "<img src=x onerror=alert(1)>",
            None,
            None,
            None,
            json!({}),
            None,
            None,
        )),
    )
    .await;
    let document = envelope["html"].as_str().unwrap();
    assert!(!document.contains("<img src=x"));
    assert!(document.contains("&lt;img"));
}

/// The benchmark line draws only when a benchmark series exists
/// (Python `test_tearsheet.test_benchmark_line_conditional`).
#[tokio::test]
async fn benchmark_line_is_conditional() {
    let base = start().await;
    let (_, with_bench, _) = send(
        &base,
        Method::POST,
        "/v1/backtests/tearsheet",
        Some("alpha"),
        Some(synthetic_with(
            "SYNTH:X",
            None,
            Some(json!([[0, 1.0], [DAY_MS, 1.05]])),
            None,
            json!({}),
            None,
            None,
        )),
    )
    .await;
    let document = with_bench["html"].as_str().unwrap();
    assert!(document.contains("class=\"bench\""));
    assert!(document.contains("Benchmark"));
    let (_, without, _) = send(
        &base,
        Method::POST,
        "/v1/backtests/tearsheet",
        Some("alpha"),
        Some(synthetic_with(
            "SYNTH:X",
            None,
            None,
            None,
            json!({}),
            None,
            None,
        )),
    )
    .await;
    assert!(
        !without["html"]
            .as_str()
            .unwrap()
            .contains("class=\"bench\"")
    );
}

/// Monthly returns render as labelled, signed heatmap cells (Python
/// `test_tearsheet.test_heatmap_cells`).
#[tokio::test]
async fn heatmap_cells() {
    let base = start().await;
    let (_, envelope, _) = send(
        &base,
        Method::POST,
        "/v1/backtests/tearsheet",
        Some("alpha"),
        Some(synthetic_with(
            "SYNTH:X",
            None,
            None,
            None,
            json!({"2024-01": 0.05, "2024-02": -0.03}),
            None,
            None,
        )),
    )
    .await;
    let document = envelope["html"].as_str().unwrap();
    assert!(document.contains("5.0%"));
    assert!(document.contains("-3.0%"));
}

/// Empty series render notes instead of crashing (Python
/// `test_tearsheet.test_empty_states`).
#[tokio::test]
async fn empty_states() {
    let base = start().await;
    let (_, envelope, _) = send(
        &base,
        Method::POST,
        "/v1/backtests/tearsheet",
        Some("alpha"),
        Some(synthetic_with(
            "SYNTH:X",
            Some(json!([])),
            None,
            Some(json!([])),
            json!({}),
            Some(json!([])),
            None,
        )),
    )
    .await;
    let document = envelope["html"].as_str().unwrap();
    assert!(document.contains("No equity data."));
    assert!(document.contains("No drawdown data."));
    assert!(document.contains("No monthly data."));
    assert!(document.contains("No rolling Sharpe data."));
}
/// Serves the DEMO market with the scripts API and the analytics
/// routes on an in-memory store.
async fn start_worker(command: Vec<String>) -> String {
    use joseph_market_engine::scripts::{
        ScriptsHost, ScriptsSettings, docker::DockerSettings, python::WorkerSettings,
    };
    use joseph_market_store::SqlStore;
    let clock = TestClock::at(support::NOW_MS);
    let venue = Arc::new(DemoVenue::new(clock.clone(), demo::STREAM_INTERVAL));
    let store = Arc::new(SqlStore::connect("sqlite://").await.unwrap());
    store.migrate().await.unwrap();
    let directory = Arc::new(StaticDirectory::new(venue.listings(support::NOW_MS)));
    let project = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../joseph-market-engine");
    let settings = ScriptsSettings {
        worker: WorkerSettings {
            command,
            env: vec![(
                "PYTHONPATH".to_owned(),
                project.join("src").display().to_string(),
            )],
            processes: 2,
            timeout: std::time::Duration::from_secs(120),
            startup: std::time::Duration::from_secs(300),
        },
        strategy_interval: std::time::Duration::from_secs(3_600),
        activations_enabled: false,
        alert_interval: std::time::Duration::from_secs(3_600),
        execution_url: None,
        service_token: None,
        forward_signals: true,
        docker: DockerSettings::default(),
        wasm_dir: None,
        disabled: Vec::new(),
        required: Vec::new(),
    };
    let host = ScriptsHost::start(settings, Some(store)).await.unwrap();
    let options = V1Options {
        venues: vec![joseph_contracts::Venue::Mock],
        auth: AuthPolicy {
            authenticator: Arc::new(StaticTokens::parse("alpha:tenant-01:user-01").unwrap()),
            required: false,
        },
        instruments: directory,
        scripts: Some(host),
        ..V1Options::default()
    };
    let market = Market::new(venue, clock.clone());
    // The lib.rs router merge already serves this module's routes over
    // the v1 services; the test app is the merged router itself.
    let (app, _v1) = app_with(market, clock, PathBuf::new(), true, options);
    let (addr, _) = serve(app).await;
    format!("http://{addr}")
}

/// The race and the fold validation run through the Python worker over
/// the DEMO venue: the leaderboard and the fold results keep the
/// contract shapes (the Python service-level tests pin the rules).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn race_and_walk_forward_run_through_the_worker() {
    let Some(command) = python() else { return };
    let base = start_worker(command).await;
    let (status, body, _) = send(
        &base,
        Method::POST,
        "/v1/backtests/compare",
        Some("alpha"),
        Some(json!({
            "instrument_id": "mock:perp:BTCUSD",
            "timeframe": "1d",
            "limit": 200,
            "script_ids": ["plugin:classic:classic_rsi", "plugin:classic:classic_macd"],
        })),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["instrument_id"], json!("mock:perp:BTCUSD"));
    assert_eq!(body["timeframe"], json!("1d"));
    assert_eq!(body["initial_capital"], json!(10_000.0));
    assert_eq!(body["commission_pct"], json!(0.1));
    assert_eq!(body["slippage_pct"], json!(0.05));
    let ranking = body["ranking"].as_array().unwrap().clone();
    let failed = body["failed"].as_array().unwrap().clone();
    assert_eq!(ranking.len() + failed.len(), 2);
    for (index, row) in ranking.iter().enumerate() {
        assert_eq!(row["rank"], json!(index + 1));
        assert!(row["strategy_label"].is_string());
        assert!(row["total_return_pct"].is_number());
        assert!(row["win_rate_pct"].is_number());
        assert!(row["total_trades"].is_number());
    }
    if let Some(winner) = body["winner"].as_str() {
        assert!(
            ranking
                .iter()
                .any(|row| row["strategy"] == winner && row["total_trades"].as_i64() > Some(0))
        );
    }
    let (status, body, _) = send(
        &base,
        Method::POST,
        "/v1/backtests/walk-forward",
        Some("alpha"),
        Some(json!({
            "instrument_id": "mock:perp:BTCUSD",
            "timeframe": "1d",
            "limit": 300,
            "script_id": "plugin:classic:classic_rsi",
            "n_splits": 2,
        })),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["script_id"], json!("plugin:classic:classic_rsi"));
    assert_eq!(body["n_splits"], json!(2));
    // `limit` caps the CLOSED bars: the newest DemoVenue bar is still
    // forming at the test clock, and both services filter provisional
    // bars the same way in production (Python `source_bars` keeps only
    // `is_final` bars unless asked otherwise), so the count lands at or
    // one below the limit. The service refuses fewer than 60 bars for
    // two splits, which bounds the low end.
    let total = body["total_candles"].as_i64().unwrap();
    assert!((60..=300).contains(&total), "total_candles {total}");
    let folds = body["folds"].as_array().unwrap().clone();
    assert_eq!(folds.len(), 2);
    assert_eq!(folds[0]["fold"], json!(1));
    assert!(folds[0]["train_candles"].as_i64().unwrap() >= 20);
    assert!(folds[0]["test_candles"].as_i64().unwrap() >= 5);
    assert!(!body["verdict"].as_str().unwrap().is_empty());
    assert!(!body["caveat"].as_str().unwrap().is_empty());
    assert_eq!(
        body["scored_folds"].as_i64().unwrap() + body["insufficient_data_folds"].as_i64().unwrap(),
        2
    );
}

/// The endpoints' refusals need no worker: anonymous callers, the
/// over-long strategy list, the cost range, the SMA200 refusal and the
/// fold bounds (Python `test_compare_service` and
/// `test_walk_forward_service` refusals).
#[tokio::test]
async fn analytics_refusals() {
    let base = start().await;
    let (status, _, _) = send(
        &base,
        Method::POST,
        "/v1/backtests/compare",
        None,
        Some(json!({"instrument_id": "mock:perp:BTCUSD", "timeframe": "1d"})),
    )
    .await;
    assert_eq!(status, 401);
    let many: Vec<String> = (0..17)
        .map(|index| format!("plugin:classic:classic_rsi{index}"))
        .collect();
    let (status, refusal, _) = send(
        &base,
        Method::POST,
        "/v1/backtests/compare",
        Some("alpha"),
        Some(json!({
            "instrument_id": "mock:perp:BTCUSD",
            "timeframe": "1d",
            "script_ids": many,
        })),
    )
    .await;
    assert_eq!(status, 422, "{refusal}");
    assert_eq!(
        refusal["message"],
        json!("compare runs at most 16 strategies, got 17")
    );
    let (status, refusal, _) = send(
        &base,
        Method::POST,
        "/v1/backtests/compare",
        Some("alpha"),
        Some(json!({
            "instrument_id": "mock:perp:BTCUSD",
            "timeframe": "1d",
            "settings": {"commission_pct": 50.0},
        })),
    )
    .await;
    assert_eq!(status, 422, "{refusal}");
    assert_eq!(
        refusal["message"],
        json!("commission_pct must be between 0 and 10.0, got 50.0")
    );
    let (status, refusal, _) = send(
        &base,
        Method::POST,
        "/v1/backtests/walk-forward",
        None,
        Some(json!({
            "instrument_id": "mock:perp:BTCUSD",
            "timeframe": "1d",
            "script_id": "plugin:classic:classic_rsi",
        })),
    )
    .await;
    assert_eq!(status, 401);
    assert_eq!(refusal["code"], json!("UNAUTHENTICATED"));
    let (status, refusal, _) = send(
        &base,
        Method::POST,
        "/v1/backtests/walk-forward",
        Some("alpha"),
        Some(json!({
            "instrument_id": "mock:perp:BTCUSD",
            "timeframe": "1d",
            "script_id": "plugin:classic:classic_rsi_pullback",
        })),
    )
    .await;
    assert_eq!(status, 422, "{refusal}");
    assert!(refusal["message"].as_str().unwrap().contains("SMA200"));
    let (status, refusal, _) = send(
        &base,
        Method::POST,
        "/v1/backtests/walk-forward",
        Some("alpha"),
        Some(json!({
            "instrument_id": "mock:perp:BTCUSD",
            "timeframe": "1d",
            "script_id": "plugin:classic:classic_rsi",
            "n_splits": 1,
        })),
    )
    .await;
    assert_eq!(status, 422, "{refusal}");
    assert_eq!(refusal["message"], json!("The request is invalid."));
    assert_eq!(
        refusal["field_errors"][0]["message"],
        json!("Input should be between 2 and 10")
    );
    let (status, refusal, _) = send(
        &base,
        Method::POST,
        "/v1/backtests/walk-forward",
        Some("alpha"),
        Some(json!({
            "instrument_id": "mock:perp:BTCUSD",
            "timeframe": "1d",
            "script_id": "plugin:classic:classic_rsi",
            "train_ratio": 0.3,
        })),
    )
    .await;
    assert_eq!(status, 422, "{refusal}");
    assert_eq!(
        refusal["field_errors"][0]["message"],
        json!("Input should be greater than or equal to 0.5")
    );
    let (status, refusal, _) = send(
        &base,
        Method::POST,
        "/v1/backtests/walk-forward",
        Some("alpha"),
        Some(json!({
            "instrument_id": "mock:perp:BTCUSD",
            "timeframe": "1d",
            "script_id": "plugin:classic:classic_rsi",
            "settings": {"commission_pct": 50.0},
        })),
    )
    .await;
    assert_eq!(status, 422, "{refusal}");
    assert_eq!(
        refusal["message"],
        json!("commission_pct must be between 0 and 10.0, got 50.0")
    );
}
