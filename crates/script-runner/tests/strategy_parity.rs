// SPDX-License-Identifier: MIT
//! Pine, Python and Rust strategies with the same logic get the same fills
//! and the same Strategy Report.
//!
//! `tests/parity/` holds one generic strategy three times: the Rust guest
//! `guest-strategy-orders` (`crates/script-sdk/guests/strategy-orders`), its
//! Python twin `strategy_orders.py` and its Pine twin `strategy_orders.pine`.
//! Each enters on a moving-average cross with a limit or a stop order, keeps
//! an exit bracket (a trailing stop on longs) and closes everything every
//! 5 bars, with declared properties (percent-of-equity sizing, pyramiding,
//! commission, slippage).
//!
//! - The Python twin's order record is the one `tests/parity/generate.py`
//!   recorded from the Python runner's worker in `expected.json`.
//! - The Rust guest runs in the Wasm runner on the same bars.
//! - The Pine twin runs through `joseph-pine-host`, as both Market services
//!   run Pine.
//!
//! Both SDK records go through `joseph_backtest::verify_run`, the check
//! both Market services apply, and the test compares the hosts' fills,
//! Strategy Reports (every tab but Properties) and result fields with the
//! Pine run's.

use joseph_backtest::{
    Backtest, Bar as BrokerBar, HostRun, InputValue, ReportContext, RunRequest, RunSettings,
    verify_run,
};
use joseph_script_runner::guest_build::{GuestBuild, Toolchain, build_guests};
use joseph_script_runner::{Job, Limits, Runner};
use joseph_script_sdk::Role;
use joseph_script_sdk::wire::{Bar, PlotSeries, RunResult};
use serde_json::{Value, json};
use std::path::Path;

/// Directory of the parity fixtures.
fn parity_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/parity")
}

/// One plotted reader series: its name, then each point's time and value.
type ReaderSeries = (String, Vec<(i64, Option<f64>)>);

/// The case `strategy-orders` of `expected.json`: its bars and the Python
/// twin's order record.
fn python_case() -> (Vec<Bar>, Backtest) {
    let text =
        std::fs::read_to_string(parity_dir().join("expected.json")).expect("expected.json exists");
    let fixture: Value = serde_json::from_str(&text).expect("expected.json is JSON");
    let bars: Vec<Bar> =
        serde_json::from_value(fixture["series"]["main"].clone()).expect("main bars");
    let case = fixture["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .find(|case| case["name"] == "strategy-orders")
        .expect("expected.json has the strategy-orders case; run generate.py");
    let record = serde_json::from_value(case["expected"]["main"]["backtest"].clone())
        .expect("the Python twin reported its orders");
    (bars, record)
}

/// The instrument every leg runs on: a perpetual with a tick of 0.01, which
/// trades in fractions (as the SDK fallback without an instrument does).
fn instrument() -> Value {
    json!({
        "instrument_id": "parity:perp:MAIN",
        "tick_size": "0.01",
        "key": {"venue": "parity", "market_type": "perp", "venue_market_id": "MAIN"},
    })
}

/// Returns `bars` as broker bars.
fn broker_bars(bars: &[Bar]) -> Vec<BrokerBar> {
    bars.iter()
        .map(|bar| {
            BrokerBar::new(
                bar.time_ms,
                bar.open,
                bar.high,
                bar.low,
                bar.close,
                bar.volume,
            )
        })
        .collect()
}

/// Verifies an SDK `record` over `bars` as a Market service does and
/// returns the outcome as JSON (`strategy` and `summary`).
fn host_outcome(bars: &[Bar], record: Backtest) -> Value {
    host_outcome_with(bars, &[], record, base_settings())
}

/// [`host_outcome`] with the bar magnifier's `intrabars`, aligned with
/// `bars`, and the run settings the engines resolve them with.
fn host_outcome_with(
    bars: &[Bar],
    intrabars: &[Vec<Bar>],
    record: Backtest,
    settings: RunSettings,
) -> Value {
    let run = HostRun {
        settings,
        bars: broker_bars(bars),
        timeframe: "1h".into(),
        record,
        context: ReportContext {
            symbol: Some("parity:perp:MAIN".into()),
            timeframe: Some("1h".into()),
            inputs: vec![InputValue {
                name: "fast".into(),
                value: "5".into(),
            }],
            benchmark: None,
        },
        intrabars: intrabars.iter().map(|bars| broker_bars(bars)).collect(),
    };
    let verified = verify_run(&run).unwrap_or_else(|error| panic!("the record verifies: {error}"));
    json!({"strategy": verified.report, "summary": verified.summary})
}

/// The run settings every parity run resolves with: the instrument's tick
/// and fractional quantities, 10,000 equity and no costs.
fn base_settings() -> RunSettings {
    RunSettings::from_request(&RunRequest {
        instrument: instrument(),
        initial_equity: Some(10_000.0),
        commission_bps: Some(0.0),
        slippage_bps: Some(0.0),
        ..RunRequest::default()
    })
}

/// [`base_settings`] with `use_bar_magnifier` declared, as the Strategy
/// Tester's Properties dialog turns it on.
fn magnifier_settings() -> RunSettings {
    RunSettings {
        strategy_properties: Some(serde_json::Map::from_iter([(
            "use_bar_magnifier".to_owned(),
            json!(true),
        )])),
        ..base_settings()
    }
}

/// Runs the Rust guest on `bars` and returns its order record.
fn rust_record(bars: &[Bar]) -> Backtest {
    guest_record(bars, &[], None)
}

/// [`rust_record`] with `use_bar_magnifier` declared and the magnifier's
/// `intrabars` fed to the guest, as a Market service job carries them.
fn rust_record_magnified(bars: &[Bar], intrabars: &[Vec<Bar>]) -> Backtest {
    guest_record(bars, intrabars, Some(magnifier_settings()))
}

/// Runs the `strategy-orders` guest on `bars`, optionally with run
/// settings, and returns its order record.
fn guest_record(bars: &[Bar], intrabars: &[Vec<Bar>], settings: Option<RunSettings>) -> Backtest {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-sdk/guests/Cargo.toml");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("strategy-parity-guests");
    let request = GuestBuild::new(manifest, target).toolchain(Toolchain::Current);
    let artifacts = build_guests(&request).unwrap_or_else(|error| panic!("building: {error}"));
    let wasm = artifacts
        .iter()
        .find(|artifact| artifact.name == "guest_strategy_orders")
        .expect("the strategy-orders guest is built");
    let bytes = std::fs::read(&wasm.path).expect("readable module");
    let runner = Runner::new(Limits::default()).expect("engine starts");
    let module = runner.load(&bytes).expect("module loads");
    let mut job = Job::new("strategy-orders", 1, "sha256:parity", Role::Strategy)
        .with_bars(bars.to_vec())
        .with_param("fast", 5)
        .with_param("slow", 20);
    job.instrument_id = "parity:spot:main".to_owned();
    job.timeframe = "1h".to_owned();
    job.intrabars = intrabars.to_vec();
    job.strategy_settings = settings;
    let output = runner.run(&module, &job).expect("the guest runs");
    output
        .result
        .backtest
        .expect("the guest reports its orders")
}

/// Runs the Pine twin on `bars` through the Pine host and returns its
/// result.
fn pine_result(bars: &[Bar]) -> Value {
    let source = std::fs::read_to_string(parity_dir().join("strategy_orders.pine"))
        .expect("the Pine twin exists");
    let request = json!({
        "source": source,
        "script_id": "strategy-orders",
        "kind": "strategy",
        "instrument": instrument(),
        "timeframe": "1h",
        "bars": bars,
    });
    let outcome: Value = serde_json::from_str(&joseph_pine_host::run_json(&request.to_string()))
        .expect("the Pine host answers JSON");
    assert!(
        outcome["error"].is_null(),
        "Pine failed: {}",
        outcome["error"]
    );
    outcome["result"].clone()
}

/// Runs the Pine twin with `use_bar_magnifier` on `bars` and the flat
/// intrabar feed the Market service prefetches, and returns its result.
fn pine_magnifier_result(bars: &[Bar], intrabars: &[Vec<Bar>]) -> Value {
    let source = std::fs::read_to_string(parity_dir().join("strategy_orders.pine"))
        .expect("the Pine twin exists");
    let flat: Vec<Value> = intrabars.iter().flatten().map(|bar| json!(bar)).collect();
    let request = json!({
        "source": source,
        "script_id": "strategy-orders",
        "kind": "strategy",
        "instrument": instrument(),
        "timeframe": "1h",
        "bars": bars,
        "strategy_properties": {"use_bar_magnifier": true},
        "series": [{
            "symbol": "parity:perp:MAIN",
            "timeframe": {"count": 10, "unit": "Minute"},
            "bars": flat,
        }],
    });
    let outcome: Value = serde_json::from_str(&joseph_pine_host::run_json(&request.to_string()))
        .expect("the Pine host answers JSON");
    assert!(
        outcome["error"].is_null(),
        "Pine failed: {}",
        outcome["error"]
    );
    outcome["result"].clone()
}

/// Builds the bar magnifier's intrabars of `bars`: two 10-minute rows per
/// chart bar — TradingView walks 10m on an hourly chart — visiting the
/// bar's extremes in the opposite order to the standard four-point path,
/// so a fill that depends on the path's order diverges unless both
/// engines walk the same rows.
fn magnifier_intrabars(bars: &[Bar]) -> Vec<Vec<Bar>> {
    bars.iter()
        .map(|bar| {
            let step = 600_000;
            if bar.close >= bar.open {
                vec![
                    Bar::new(
                        bar.time_ms,
                        bar.open,
                        bar.high,
                        bar.open,
                        bar.high,
                        bar.volume,
                    ),
                    Bar::new(
                        bar.time_ms + step,
                        bar.high,
                        bar.high,
                        bar.low,
                        bar.close,
                        bar.volume,
                    ),
                ]
            } else {
                vec![
                    Bar::new(
                        bar.time_ms,
                        bar.open,
                        bar.open,
                        bar.low,
                        bar.low,
                        bar.volume,
                    ),
                    Bar::new(
                        bar.time_ms + step,
                        bar.low,
                        bar.high,
                        bar.low,
                        bar.close,
                        bar.volume,
                    ),
                ]
            }
        })
        .collect()
}

/// Returns `report` without its Properties tab, which names the language's
/// own symbol, timeframe and inputs.
fn without_properties(report: &Value) -> Value {
    let mut report = report.clone();
    if let Some(object) = report.as_object_mut() {
        object.remove("properties");
    }
    report
}

/// The case `strategy-htf` of `expected.json`: its chart bars, the 4h
/// series its request reads and the Python twin's order record.
fn htf_case() -> (Vec<Bar>, Vec<Bar>, Backtest) {
    let text =
        std::fs::read_to_string(parity_dir().join("expected.json")).expect("expected.json exists");
    let fixture: Value = serde_json::from_str(&text).expect("expected.json is JSON");
    let bars: Vec<Bar> =
        serde_json::from_value(fixture["series"]["main"].clone()).expect("main bars");
    let htf: Vec<Bar> =
        serde_json::from_value(fixture["series"]["htf4h"].clone()).expect("htf4h bars");
    let case = fixture["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .find(|case| case["name"] == "strategy-htf")
        .expect("expected.json has the strategy-htf case; run generate.py");
    let record = serde_json::from_value(case["expected"]["main"]["backtest"].clone())
        .expect("the Python twin reported its orders");
    (bars, htf, record)
}

/// [`host_outcome`] for scripts without inputs.
fn htf_outcome(bars: &[Bar], record: Backtest) -> Value {
    let run = HostRun {
        settings: base_settings(),
        bars: broker_bars(bars),
        timeframe: "1h".into(),
        record,
        context: ReportContext {
            symbol: Some("parity:perp:MAIN".into()),
            timeframe: Some("1h".into()),
            inputs: vec![],
            benchmark: None,
        },
        intrabars: vec![],
    };
    let verified = verify_run(&run).unwrap_or_else(|error| panic!("the record verifies: {error}"));
    json!({"strategy": verified.report, "summary": verified.summary})
}

/// Runs the `strategy-htf` guest on `bars` with its 4h series and returns
/// its order record.
fn htf_guest_record(bars: &[Bar], htf: &[Bar]) -> Backtest {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-sdk/guests/Cargo.toml");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("strategy-parity-guests");
    let request = GuestBuild::new(manifest, target).toolchain(Toolchain::Current);
    let artifacts = build_guests(&request).unwrap_or_else(|error| panic!("building: {error}"));
    let wasm = artifacts
        .iter()
        .find(|artifact| artifact.name == "guest_strategy_htf")
        .expect("the strategy-htf guest is built");
    let bytes = std::fs::read(&wasm.path).expect("readable module");
    let runner = Runner::new(Limits::default()).expect("engine starts");
    let module = runner.load(&bytes).expect("module loads");
    let mut job =
        Job::new("strategy-htf", 1, "sha256:parity", Role::Strategy).with_bars(bars.to_vec());
    job.instrument_id = "parity:spot:main".to_owned();
    job.timeframe = "1h".to_owned();
    job.extra_series.insert("htf".to_owned(), htf.to_vec());
    let output = runner.run(&module, &job).expect("the guest runs");
    output
        .result
        .backtest
        .expect("the guest reports its orders")
}

/// Runs the Pine HTF twin on `bars` through the Pine host and returns its
/// result.
fn pine_htf_result(bars: &[Bar]) -> Value {
    let source = std::fs::read_to_string(parity_dir().join("strategy_htf.pine"))
        .expect("the Pine HTF twin exists");
    let request = json!({
        "source": source,
        "script_id": "strategy-htf",
        "kind": "strategy",
        "instrument": instrument(),
        "timeframe": "1h",
        "bars": bars,
    });
    let outcome: Value = serde_json::from_str(&joseph_pine_host::run_json(&request.to_string()))
        .expect("the Pine host answers JSON");
    assert!(
        outcome["error"].is_null(),
        "Pine failed: {}",
        outcome["error"]
    );
    outcome["result"].clone()
}

/// The case `strategy-readers` of `expected.json`: its bars, the Python
/// twin's plotted reader values and its order record.
fn readers_case() -> (Vec<Bar>, Value, Backtest) {
    let text =
        std::fs::read_to_string(parity_dir().join("expected.json")).expect("expected.json exists");
    let fixture: Value = serde_json::from_str(&text).expect("expected.json is JSON");
    let bars: Vec<Bar> =
        serde_json::from_value(fixture["series"]["main"].clone()).expect("main bars");
    let case = fixture["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .find(|case| case["name"] == "strategy-readers")
        .expect("expected.json has the strategy-readers case; run generate.py");
    let plots = case["expected"]["main"]["plots"].clone();
    let record = serde_json::from_value(case["expected"]["main"]["backtest"].clone())
        .expect("the Python twin reported its orders");
    (bars, plots, record)
}

/// Runs the `strategy-readers` guest on `bars` and returns its result.
fn readers_guest(bars: &[Bar]) -> RunResult {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-sdk/guests/Cargo.toml");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("strategy-parity-guests");
    let request = GuestBuild::new(manifest, target).toolchain(Toolchain::Current);
    let artifacts = build_guests(&request).unwrap_or_else(|error| panic!("building: {error}"));
    let wasm = artifacts
        .iter()
        .find(|artifact| artifact.name == "guest_strategy_readers")
        .expect("the strategy-readers guest is built");
    let bytes = std::fs::read(&wasm.path).expect("readable module");
    let runner = Runner::new(Limits::default()).expect("engine starts");
    let module = runner.load(&bytes).expect("module loads");
    let mut job =
        Job::new("strategy-readers", 1, "sha256:parity", Role::Strategy).with_bars(bars.to_vec());
    job.instrument_id = "parity:spot:main".to_owned();
    job.timeframe = "1h".to_owned();
    runner.run(&module, &job).expect("the guest runs").result
}

/// Runs the `strategy-readers` Pine twin on `bars` and returns its
/// result.
fn pine_readers_result(bars: &[Bar]) -> Value {
    let source = std::fs::read_to_string(parity_dir().join("strategy_readers.pine"))
        .expect("the Pine readers twin exists");
    let request = json!({
        "source": source,
        "script_id": "strategy-readers",
        "kind": "strategy",
        "instrument": instrument(),
        "timeframe": "1h",
        "bars": bars,
    });
    let outcome: Value = serde_json::from_str(&joseph_pine_host::run_json(&request.to_string()))
        .expect("the Pine host answers JSON");
    assert!(
        outcome["error"].is_null(),
        "Pine failed: {}",
        outcome["error"]
    );
    outcome["result"].clone()
}

/// Returns the plotted values of `plots` as comparable records: series
/// name, then each point's time and value.
fn reader_plot_values(plots: &Value) -> Vec<ReaderSeries> {
    plots
        .as_array()
        .expect("plots")
        .iter()
        .map(|series| {
            let name = series["name"].as_str().expect("plot name").to_owned();
            let points = series["points"]
                .as_array()
                .expect("plot points")
                .iter()
                .map(|point| {
                    (
                        point["time_ms"].as_i64().expect("time"),
                        point["value"].as_f64(),
                    )
                })
                .collect();
            (name, points)
        })
        .collect()
}

/// Returns [`reader_plot_values`] records from the guest's `plots`.
fn guest_plot_values(plots: &[PlotSeries]) -> Vec<ReaderSeries> {
    plots
        .iter()
        .map(|series| {
            (
                series.name.clone(),
                series
                    .points
                    .iter()
                    .map(|point| (point.time_ms, point.value))
                    .collect(),
            )
        })
        .collect()
}

/// Checks that all three languages fill alike and report alike, and that
/// the strategy exercised limit and stop entries, every bracket leg and the
/// periodic close.
#[test]
fn pine_python_and_rust_strategies_agree() {
    let (bars, python) = python_case();
    let python = host_outcome(&bars, python);
    let rust = host_outcome(&bars, rust_record(&bars));
    let pine = pine_result(&bars);
    let pine_strategy = &pine["strategy"];
    for (label, sdk) in [("python", &python), ("rust", &rust)] {
        assert_eq!(
            sdk["strategy"]["fills"], pine_strategy["fills"],
            "{label} fills differ from Pine's"
        );
        assert_eq!(
            sdk["strategy"]["pending"], pine_strategy["pending"],
            "{label} waiting orders differ from Pine's"
        );
        assert_eq!(
            without_properties(&sdk["strategy"]["report"]),
            without_properties(&pine_strategy["report"]),
            "{label} Strategy Report differs from Pine's"
        );
        for field in [
            "fills",
            "trades",
            "orders",
            "position_size",
            "equity_curve",
            "metrics",
        ] {
            assert_eq!(
                sdk["summary"][field], pine[field],
                "{label} {field} differs from Pine's"
            );
        }
    }
    let fills = pine_strategy["fills"].as_array().expect("fills");
    let trades = pine_strategy["report"]["all"]["total_trades"]
        .as_u64()
        .expect("total trades");
    assert!(trades >= 4, "the strategy should trade; {trades} trades");
    let kinds: Vec<&str> = fills
        .iter()
        .filter_map(|fill| fill["kind"].as_str())
        .collect();
    assert!(
        kinds.contains(&"entry") && kinds.contains(&"exit"),
        "{kinds:?}"
    );
    let legs: Vec<&str> = fills
        .iter()
        .filter_map(|fill| fill["leg"].as_str())
        .collect();
    for leg in ["target", "stop", "trail"] {
        assert!(legs.contains(&leg), "a {leg} leg fills: {legs:?}");
    }
    assert!(
        fills.iter().any(|fill| fill["comment"] == "periodic"),
        "the periodic close fills"
    );
}

/// Checks that the higher-timeframe filter fills and reports alike on all
/// three languages, and that the strategy traded in both directions.
#[test]
fn htf_filter_strategies_agree_across_languages() {
    let (bars, htf, python) = htf_case();
    let python = htf_outcome(&bars, python);
    let rust = htf_outcome(&bars, htf_guest_record(&bars, &htf));
    let pine = pine_htf_result(&bars);
    let pine_strategy = &pine["strategy"];
    for (label, sdk) in [("python", &python), ("rust", &rust)] {
        assert_eq!(
            sdk["strategy"]["fills"], pine_strategy["fills"],
            "{label} fills differ from Pine's"
        );
        assert_eq!(
            sdk["strategy"]["pending"], pine_strategy["pending"],
            "{label} waiting orders differ from Pine's"
        );
        assert_eq!(
            without_properties(&sdk["strategy"]["report"]),
            without_properties(&pine_strategy["report"]),
            "{label} Strategy Report differs from Pine's"
        );
        for field in [
            "fills",
            "trades",
            "orders",
            "position_size",
            "equity_curve",
            "metrics",
        ] {
            assert_eq!(
                sdk["summary"][field], pine[field],
                "{label} {field} differs from Pine's"
            );
        }
    }
    let fills = pine_strategy["fills"].as_array().expect("fills");
    assert!(fills.len() >= 2, "the strategy should trade; {fills:?}");
    let comments: Vec<&str> = fills
        .iter()
        .filter_map(|fill| fill["comment"].as_str())
        .collect();
    assert!(
        comments.contains(&"htf up") && comments.contains(&"htf down"),
        "both directions fill: {comments:?}"
    );
}

/// Checks that every strategy aggregate reader agrees across the three
/// languages: the same plotted values on every bar, the same fills,
/// Strategy Reports and summaries, and close comments that prove the
/// string readers.
#[test]
fn strategy_reader_values_agree_across_languages() {
    let (bars, python_plots, python) = readers_case();
    let python = host_outcome(&bars, python);
    let guest = readers_guest(&bars);
    let rust = host_outcome(&bars, guest.backtest.expect("the guest reports its orders"));
    let pine = pine_readers_result(&bars);
    let pine_strategy = &pine["strategy"];
    let expected = reader_plot_values(&python_plots);
    assert_eq!(
        guest_plot_values(&guest.plots),
        expected,
        "rust reader plots differ from Python's"
    );
    assert_eq!(
        reader_plot_values(&pine["plots"]),
        expected,
        "pine reader plots differ from Python's"
    );
    for (label, sdk) in [("python", &python), ("rust", &rust)] {
        assert_eq!(
            sdk["strategy"]["fills"], pine_strategy["fills"],
            "{label} fills differ from Pine's"
        );
        assert_eq!(
            sdk["strategy"]["pending"], pine_strategy["pending"],
            "{label} waiting orders differ from Pine's"
        );
        assert_eq!(
            without_properties(&sdk["strategy"]["report"]),
            without_properties(&pine_strategy["report"]),
            "{label} Strategy Report differs from Pine's"
        );
        for field in [
            "fills",
            "trades",
            "orders",
            "position_size",
            "equity_curve",
            "metrics",
        ] {
            assert_eq!(
                sdk["summary"][field], pine[field],
                "{label} {field} differs from Pine's"
            );
        }
    }
    let fills = pine_strategy["fills"].as_array().expect("fills");
    let comments: Vec<&str> = fills
        .iter()
        .filter_map(|fill| fill["comment"].as_str())
        .collect();
    assert!(
        comments.contains(&"cross down"),
        "the strategy traded: {comments:?}"
    );
    assert!(
        comments.iter().any(|comment| comment.ends_with("|Short")),
        "a close proves the entry name and currency: {comments:?}"
    );
}

/// The case `strategy-order-alerts` of `expected.json`: its bars, the
/// Python twin's order record and the alerts the Python twin raised.
fn order_alerts_case() -> (Vec<Bar>, Backtest, Value) {
    let text =
        std::fs::read_to_string(parity_dir().join("expected.json")).expect("expected.json exists");
    let fixture: Value = serde_json::from_str(&text).expect("expected.json is JSON");
    let bars: Vec<Bar> =
        serde_json::from_value(fixture["series"]["main"].clone()).expect("main bars");
    let case = fixture["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .find(|case| case["name"] == "strategy-order-alerts")
        .expect("expected.json has the strategy-order-alerts case; run generate.py");
    let record = serde_json::from_value(case["expected"]["main"]["backtest"].clone())
        .expect("the Python twin reported its orders");
    let alerts = case["expected"]["main"]["alerts"].clone();
    (bars, record, alerts)
}

/// [`base_settings`] for the order-alerts case: the default initial
/// capital, as the case declares no simulation.
fn order_alerts_settings() -> RunSettings {
    RunSettings {
        initial_equity: Some(1_000_000.0),
        ..base_settings()
    }
}

/// [`host_outcome`] over an order-alerts record: no inputs and the
/// default initial capital.
fn order_alerts_outcome(bars: &[Bar], record: Backtest) -> Value {
    let run = HostRun {
        settings: order_alerts_settings(),
        bars: broker_bars(bars),
        timeframe: "1h".into(),
        record,
        context: ReportContext {
            symbol: Some("parity:perp:MAIN".into()),
            timeframe: Some("1h".into()),
            inputs: vec![],
            benchmark: None,
        },
        intrabars: vec![],
    };
    let verified = verify_run(&run).unwrap_or_else(|error| panic!("the record verifies: {error}"));
    json!({"strategy": verified.report, "summary": verified.summary})
}

/// Runs the `order-alerts` guest on `bars` and returns its result.
fn order_alerts_guest(bars: &[Bar]) -> RunResult {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-sdk/guests/Cargo.toml");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("strategy-parity-guests");
    let request = GuestBuild::new(manifest, target).toolchain(Toolchain::Current);
    let artifacts = build_guests(&request).unwrap_or_else(|error| panic!("building: {error}"));
    let wasm = artifacts
        .iter()
        .find(|artifact| artifact.name == "guest_order_alerts")
        .expect("the order-alerts guest is built");
    let bytes = std::fs::read(&wasm.path).expect("readable module");
    let runner = Runner::new(Limits::default()).expect("engine starts");
    let module = runner.load(&bytes).expect("module loads");
    let mut job =
        Job::new("order-alerts", 1, "sha256:parity", Role::Strategy).with_bars(bars.to_vec());
    job.instrument_id = "parity:spot:main".to_owned();
    job.timeframe = "1h".to_owned();
    runner.run(&module, &job).expect("the guest runs").result
}

/// Runs the `order-alerts` Pine twin on `bars` and returns its result.
fn pine_order_alerts_result(bars: &[Bar]) -> Value {
    let source = std::fs::read_to_string(parity_dir().join("strategy_order_alerts.pine"))
        .expect("the Pine order-alerts twin exists");
    let request = json!({
        "source": source,
        "script_id": "order-alerts",
        "kind": "strategy",
        "instrument": instrument(),
        "timeframe": "1h",
        "bars": bars,
    });
    let outcome: Value = serde_json::from_str(&joseph_pine_host::run_json(&request.to_string()))
        .expect("the Pine host answers JSON");
    assert!(
        outcome["error"].is_null(),
        "Pine failed: {}",
        outcome["error"]
    );
    outcome["result"].clone()
}

/// Returns the Pine result's alerts without the host-only `source`
/// field, so they compare with the SDK runs' events.
fn pine_alert_events(alerts: &Value) -> Vec<Value> {
    alerts
        .as_array()
        .expect("alerts")
        .iter()
        .map(|alert| {
            let mut alert = alert.clone();
            if let Some(object) = alert.as_object_mut() {
                object.remove("source");
            }
            alert
        })
        .collect()
}

/// Checks that the order-level alert arguments behave alike in all three
/// languages: the same fills and Strategy Report, and the same
/// order-fill alerts. A reversal raises one alert for both of its legs,
/// a disabled order raises none, a `when` of false places nothing, and
/// the declared template renders every placeholder alike.
#[test]
fn order_alerts_agree_across_languages() {
    let (bars, python, python_alerts) = order_alerts_case();
    let guest = order_alerts_guest(&bars);
    let pine = pine_order_alerts_result(&bars);
    let pine_strategy = &pine["strategy"];
    for (label, sdk) in [
        ("python", &order_alerts_outcome(&bars, python.clone())),
        (
            "rust",
            &order_alerts_outcome(&bars, guest.backtest.expect("the guest reports its orders")),
        ),
    ] {
        assert_eq!(
            sdk["strategy"]["fills"], pine_strategy["fills"],
            "{label} fills differ from Pine's"
        );
        assert_eq!(
            without_properties(&sdk["strategy"]["report"]),
            without_properties(&pine_strategy["report"]),
            "{label} Strategy Report differs from Pine's"
        );
    }
    let rust_alerts: Value = serde_json::to_value(&guest.alerts).expect("alerts");
    assert_eq!(
        python_alerts, rust_alerts,
        "the Python alerts differ from the guest's"
    );
    assert_eq!(
        python_alerts.as_array().expect("alerts"),
        &pine_alert_events(&pine["alerts"]),
        "the Python alerts differ from Pine's"
    );
    // The vector raises the alerts it should: the entry, the reversal
    // (one alert for both legs), the close and the exit leg; the
    // disabled order and the `when`-false entry raise none.
    let messages: Vec<&str> = python_alerts
        .as_array()
        .expect("alerts")
        .iter()
        .filter_map(|alert| alert["message"].as_str())
        .collect();
    assert!(
        messages.len() >= 5,
        "the vector should raise alerts: {messages:?}"
    );
    for fragment in [
        "msg=go long",
        "msg=go short",
        "msg=flat",
        "msg=in",
        "msg=lost",
    ] {
        assert!(
            messages.iter().any(|message| message.contains(fragment)),
            "no alert contains {fragment}: {messages:?}"
        );
    }
}

/// Checks that a magnifier run fills alike on both engines: the same
/// strategy with `use_bar_magnifier` and the same 10m intrabars, and that
/// walking the intrabar path changes the fills, so the feed is really
/// consumed.
#[test]
fn magnifier_runs_fill_alike_on_both_engines() {
    let (bars, _) = python_case();
    let intrabars = magnifier_intrabars(&bars);
    let sdk = host_outcome_with(
        &bars,
        &intrabars,
        rust_record_magnified(&bars, &intrabars),
        magnifier_settings(),
    );
    let pine = pine_magnifier_result(&bars, &intrabars);
    let pine_strategy = &pine["strategy"];
    assert_eq!(
        sdk["strategy"]["fills"], pine_strategy["fills"],
        "magnifier fills differ from Pine's"
    );
    assert_eq!(
        without_properties(&sdk["strategy"]["report"]),
        without_properties(&pine_strategy["report"]),
        "magnifier Strategy Report differs from Pine's"
    );
    for field in [
        "fills",
        "trades",
        "orders",
        "position_size",
        "equity_curve",
        "metrics",
    ] {
        assert_eq!(
            sdk["summary"][field], pine[field],
            "{field} differs from Pine's"
        );
    }
    let plain = host_outcome(&bars, rust_record(&bars));
    assert_ne!(
        sdk["summary"]["fills"], plain["summary"]["fills"],
        "the intrabar path should change the fills"
    );
}

/// The parity instrument with its quote currency, as a symbol quoted in
/// USD carries one: the Pine twin's `syminfo.currency` reads it.
fn quoted_instrument() -> Value {
    json!({
        "instrument_id": "parity:perp:MAIN",
        "tick_size": "0.01",
        "key": {
            "venue": "parity",
            "market_type": "perp",
            "venue_market_id": "MAIN",
            "quote": "USD",
        },
    })
}

/// The account currency's rate feed of `bars`: EUR over USD, 1.10 from
/// the first bar and 1.20 from the second day's first bar — the previous
/// daily closes TradingView converts at, and the one the Pine host's rate
/// feed and the SDK runs' `currency_rates` both take.
fn currency_rates(bars: &[Bar]) -> Vec<(i64, f64)> {
    let day = bars[1..]
        .iter()
        .find(|bar| bar.time_ms >= bars[0].time_ms + 86_400_000)
        .map_or(bars[0].time_ms, |bar| bar.time_ms);
    vec![(bars[0].time_ms, 1.10), (day, 1.20)]
}

/// The run settings of the currency parity run: the EUR account currency
/// the strategies declare over their own and the parity run's rate feed.
fn currency_settings(bars: &[Bar]) -> RunSettings {
    RunSettings::from_request(&RunRequest {
        instrument: quoted_instrument(),
        initial_equity: Some(10_000.0),
        commission_bps: Some(0.0),
        slippage_bps: Some(0.0),
        strategy_properties: Some(serde_json::Map::from_iter([(
            "currency".to_owned(),
            json!("EUR"),
        )])),
        currency_rates: Some(currency_rates(bars)),
    })
}

/// Runs the Pine twin in the EUR account currency on `bars` with the rate
/// feed, and returns its result.
fn pine_currency_result(bars: &[Bar]) -> Value {
    let source = std::fs::read_to_string(parity_dir().join("strategy_orders.pine"))
        .expect("the Pine twin exists");
    let request = json!({
        "source": source,
        "script_id": "strategy-orders",
        "kind": "strategy",
        "instrument": quoted_instrument(),
        "timeframe": "1h",
        "bars": bars,
        "strategy_properties": {"currency": "EUR"},
        "currency_rates": {
            "from": "USD",
            "to": "EUR",
            "closes": currency_rates(bars),
        },
    });
    let outcome: Value = serde_json::from_str(&joseph_pine_host::run_json(&request.to_string()))
        .expect("the Pine host answers JSON");
    assert!(
        outcome["error"].is_null(),
        "Pine failed: {}",
        outcome["error"]
    );
    outcome["result"].clone()
}

/// Checks that a run in a different account currency converts alike on
/// both engines: the same strategy declaring a EUR account currency and
/// the same rate feed, and that the conversion really happens, so the
/// feed is consumed.
#[test]
fn currency_runs_convert_alike_on_both_engines() {
    let (bars, _) = python_case();
    let settings = currency_settings(&bars);
    let sdk = host_outcome_with(
        &bars,
        &[],
        guest_record(&bars, &[], Some(settings.clone())),
        settings,
    );
    let pine = pine_currency_result(&bars);
    let pine_strategy = &pine["strategy"];
    assert_eq!(
        sdk["strategy"]["fills"], pine_strategy["fills"],
        "currency fills differ from Pine's"
    );
    assert_eq!(
        without_properties(&sdk["strategy"]["report"]),
        without_properties(&pine_strategy["report"]),
        "currency Strategy Report differs from Pine's"
    );
    for field in [
        "fills",
        "trades",
        "orders",
        "position_size",
        "equity_curve",
        "metrics",
    ] {
        assert_eq!(
            sdk["summary"][field], pine[field],
            "{field} differs from Pine's"
        );
    }
    let plain = host_outcome(&bars, rust_record(&bars));
    assert_ne!(
        sdk["summary"]["metrics"]["net_profit"], plain["summary"]["metrics"]["net_profit"],
        "the account currency should convert the net profit"
    );
}

/// The session-risk instrument: a perpetual on the New York Stock
/// Exchange calendar, so both SDK engines open intraday sessions on New
/// York's local day and Pine marks them the same way.
fn session_instrument() -> Value {
    json!({
        "instrument_id": "parity:perp:MAIN",
        "tick_size": "0.01",
        "calendar": "XNYS",
        "key": {"venue": "parity", "market_type": "perp", "venue_market_id": "MAIN"},
    })
}

/// Five hourly winter bars around New York's midnight: the first two
/// belong to the previous New York day and the last three to the next,
/// while UTC sees a single day. The prices never leave a tight range, so
/// only the session marks decide the fills.
fn session_bars() -> Vec<Bar> {
    let day = 20_454_i64 * 24 * 3_600_000;
    (3..8_i64)
        .map(|hour| {
            let open = 100.0 + hour as f64;
            Bar::new(
                day + hour * 3_600_000,
                open,
                open + 1.0,
                open - 1.0,
                open + 0.5,
                1.0,
            )
        })
        .collect()
}

/// [`base_settings`] over [`session_instrument`]: the run resolves the
/// exchange's time zone from the instrument's calendar.
fn session_settings() -> RunSettings {
    RunSettings::from_request(&RunRequest {
        instrument: session_instrument(),
        initial_equity: Some(10_000.0),
        commission_bps: Some(0.0),
        slippage_bps: Some(0.0),
        ..RunRequest::default()
    })
}

/// Runs the `strategy-session` guest on `bars` with `settings` and
/// returns its order record.
fn session_guest_record(bars: &[Bar], settings: Option<RunSettings>) -> Backtest {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-sdk/guests/Cargo.toml");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("strategy-parity-guests");
    let request = GuestBuild::new(manifest, target).toolchain(Toolchain::Current);
    let artifacts = build_guests(&request).unwrap_or_else(|error| panic!("building: {error}"));
    let wasm = artifacts
        .iter()
        .find(|artifact| artifact.name == "guest_strategy_session")
        .expect("the strategy-session guest is built");
    let bytes = std::fs::read(&wasm.path).expect("readable module");
    let runner = Runner::new(Limits::default()).expect("engine starts");
    let module = runner.load(&bytes).expect("module loads");
    let mut job =
        Job::new("strategy-session", 1, "sha256:parity", Role::Strategy).with_bars(bars.to_vec());
    job.instrument_id = "parity:perp:MAIN".to_owned();
    job.timeframe = "1h".to_owned();
    job.strategy_settings = settings;
    let output = runner.run(&module, &job).expect("the guest runs");
    output
        .result
        .backtest
        .expect("the guest reports its orders")
}

/// Runs the `strategy-session` Pine twin through the Pine host on the
/// exchange-calendar instrument and returns its result.
fn pine_session_result(bars: &[Bar]) -> Value {
    let source = std::fs::read_to_string(parity_dir().join("strategy_session.pine"))
        .expect("the Pine twin exists");
    let request = json!({
        "source": source,
        "script_id": "strategy-session",
        "kind": "strategy",
        "instrument": session_instrument(),
        "timeframe": "1h",
        "bars": bars,
    });
    let outcome: Value = serde_json::from_str(&joseph_pine_host::run_json(&request.to_string()))
        .expect("the Pine host answers JSON");
    assert!(
        outcome["error"].is_null(),
        "Pine failed: {}",
        outcome["error"]
    );
    outcome["result"].clone()
}

/// Checks the intraday fill-count risk rule halts alike on every engine:
/// all three mark sessions on the instrument exchange's local day, so
/// the cap resets at New York midnight while UTC still sees one day. The
/// SDK run under the exchange calendar fills more than the same run
/// under UTC, which is what makes the vector discriminating.
#[test]
fn intraday_risk_rule_resets_on_the_exchange_day_alike() {
    let bars = session_bars();
    let settings = session_settings();
    assert_eq!(
        settings.timezone.as_deref(),
        Some("America/New_York"),
        "the instrument's calendar resolves the exchange's zone"
    );
    let sdk = host_outcome_with(
        &bars,
        &[],
        session_guest_record(&bars, Some(settings.clone())),
        settings,
    );
    let pine = pine_session_result(&bars);
    assert_eq!(
        sdk["strategy"]["fills"], pine["strategy"]["fills"],
        "session fills differ from Pine's"
    );
    for field in [
        "fills",
        "trades",
        "orders",
        "position_size",
        "equity_curve",
        "metrics",
    ] {
        assert_eq!(
            sdk["summary"][field], pine[field],
            "{field} differs from Pine's"
        );
    }
    // The vector discriminates: under UTC the cap trips a bar earlier,
    // the second entry never fills and no risk-management close follows;
    // under the exchange's day the cap trips with a position open, which
    // the risk management closes at the same open.
    let utc = host_outcome_with(
        &bars,
        &[],
        session_guest_record(&bars, None),
        base_settings(),
    );
    let last_comment = |outcome: &Value| {
        outcome["strategy"]["fills"]
            .as_array()
            .and_then(|fills| fills.last().map(|fill| fill["comment"].clone()))
    };
    assert_eq!(utc["strategy"]["fills"].as_array().map_or(0, Vec::len), 2);
    assert_eq!(
        sdk["strategy"]["fills"].as_array().map_or(0, Vec::len),
        4,
        "the exchange's day turns before UTC does, so one more entry fits"
    );
    assert_eq!(last_comment(&utc), Some(json!("done")));
    assert_eq!(
        last_comment(&sdk),
        Some(json!("Risk management")),
        "the tripped rule closes the open position alike on both engines"
    );
}

/// The case `strategy-order-types` of `expected.json`: its bars and the
/// Python twin's order record.
fn order_types_case() -> (Vec<Bar>, Backtest) {
    let text =
        std::fs::read_to_string(parity_dir().join("expected.json")).expect("expected.json exists");
    let fixture: Value = serde_json::from_str(&text).expect("expected.json is JSON");
    let bars: Vec<Bar> =
        serde_json::from_value(fixture["series"]["main"].clone()).expect("main bars");
    let case = fixture["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .find(|case| case["name"] == "strategy-order-types")
        .expect("expected.json has the strategy-order-types case; run generate.py");
    let record = serde_json::from_value(case["expected"]["main"]["backtest"].clone())
        .expect("the Python twin reported its orders");
    (bars, record)
}

/// Runs the `strategy-order-types` guest on `bars` and returns its order
/// record.
fn order_types_guest_record(bars: &[Bar]) -> Backtest {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-sdk/guests/Cargo.toml");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("strategy-parity-guests");
    let request = GuestBuild::new(manifest, target).toolchain(Toolchain::Current);
    let artifacts = build_guests(&request).unwrap_or_else(|error| panic!("building: {error}"));
    let wasm = artifacts
        .iter()
        .find(|artifact| artifact.name == "guest_strategy_order_types")
        .expect("the strategy-order-types guest is built");
    let bytes = std::fs::read(&wasm.path).expect("readable module");
    let runner = Runner::new(Limits::default()).expect("engine starts");
    let module = runner.load(&bytes).expect("module loads");
    let mut job = Job::new("strategy-order-types", 1, "sha256:parity", Role::Strategy)
        .with_bars(bars.to_vec());
    job.instrument_id = "parity:spot:main".to_owned();
    job.timeframe = "1h".to_owned();
    let output = runner.run(&module, &job).expect("the guest runs");
    output
        .result
        .backtest
        .expect("the guest reports its orders")
}

/// Runs the `strategy-order-types` Pine twin on `bars` through the Pine
/// host and returns its result.
fn pine_order_types_result(bars: &[Bar]) -> Value {
    let source = std::fs::read_to_string(parity_dir().join("strategy_order_types.pine"))
        .expect("the Pine twin exists");
    let request = json!({
        "source": source,
        "script_id": "strategy-order-types",
        "kind": "strategy",
        "instrument": instrument(),
        "timeframe": "1h",
        "bars": bars,
    });
    let outcome: Value = serde_json::from_str(&joseph_pine_host::run_json(&request.to_string()))
        .expect("the Pine host answers JSON");
    assert!(
        outcome["error"].is_null(),
        "Pine failed: {}",
        outcome["error"]
    );
    outcome["result"].clone()
}

/// Returns the fills' ids of an outcome.
fn fill_ids(outcome: &Value) -> Vec<String> {
    outcome["strategy"]["fills"]
        .as_array()
        .map(|fills| {
            fills
                .iter()
                .filter_map(|fill| fill["id"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Returns the quantity of the fill with `id`, if it filled.
fn filled_qty(outcome: &Value, id: &str) -> Option<f64> {
    outcome["strategy"]["fills"]
        .as_array()
        .and_then(|fills| {
            fills.iter().find_map(|fill| {
                (fill["id"].as_str() == Some(id)).then(|| fill["qty"].as_f64().unwrap_or_default())
            })
        })
        .or(Some(0.0))
}

/// Checks that order-type behaviour agrees in all three languages: the
/// same fills, waiting orders and Strategy Reports, and that the vector
/// really exercised a stop-limit entry, a `qty_percent` partial exit, a
/// cancelled OCA pair and a reduced OCA pair.
#[test]
fn order_types_agree_across_languages() {
    let (bars, python) = order_types_case();
    let python = host_outcome(&bars, python);
    let rust = host_outcome(&bars, order_types_guest_record(&bars));
    let pine = pine_order_types_result(&bars);
    let pine_strategy = &pine["strategy"];
    for (label, sdk) in [("python", &python), ("rust", &rust)] {
        assert_eq!(
            sdk["strategy"]["fills"], pine_strategy["fills"],
            "{label} fills differ from Pine's"
        );
        assert_eq!(
            sdk["strategy"]["pending"], pine_strategy["pending"],
            "{label} waiting orders differ from Pine's"
        );
        assert_eq!(
            without_properties(&sdk["strategy"]["report"]),
            without_properties(&pine_strategy["report"]),
            "{label} Strategy Report differs from Pine's"
        );
        for field in [
            "fills",
            "trades",
            "orders",
            "position_size",
            "equity_curve",
            "metrics",
        ] {
            assert_eq!(
                sdk["summary"][field], pine[field],
                "{label} {field} differs from Pine's"
            );
        }
    }
    // The partial exit closed half of the market entry at its target.
    assert_eq!(
        filled_qty(&pine, "P"),
        Some(-0.5),
        "the qty_percent exit closes half: {pine:?}"
    );
    // The stop-limit entry armed at its stop and filled at its trigger.
    assert!(
        fill_ids(&pine).contains(&"SL".to_owned()),
        "the stop-limit entry fills: {:?}",
        fill_ids(&pine)
    );
    // The cancel group: the first limit fills, the second is cancelled
    // even though its limit sits inside the bar's range.
    let ids = fill_ids(&pine);
    assert!(ids.contains(&"OC1".to_owned()), "OC1 fills: {ids:?}");
    assert!(
        !ids.contains(&"OC2".to_owned()),
        "the OCA cancel removes OC2: {ids:?}"
    );
    // The reduce group: the first fills 0.3, shrinking the second from
    // 0.5 to 0.2, which then fills at its own limit.
    assert_eq!(filled_qty(&pine, "OR1"), Some(0.3), "OR1 fills 0.3");
    assert!(
        (filled_qty(&pine, "OR2").unwrap_or_default() - 0.2).abs() < 1e-9,
        "OR2 fills the reduced 0.2, not its ordered 0.5"
    );
}

/// The case `strategy-risk-direction` of `expected.json`: its bars and
/// the Python twin's order record.
fn risk_direction_case() -> (Vec<Bar>, Backtest) {
    let text =
        std::fs::read_to_string(parity_dir().join("expected.json")).expect("expected.json exists");
    let fixture: Value = serde_json::from_str(&text).expect("expected.json is JSON");
    let bars: Vec<Bar> =
        serde_json::from_value(fixture["series"]["main"].clone()).expect("main bars");
    let case = fixture["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .find(|case| case["name"] == "strategy-risk-direction")
        .expect("expected.json has the strategy-risk-direction case; run generate.py");
    let record = serde_json::from_value(case["expected"]["main"]["backtest"].clone())
        .expect("the Python twin reported its orders");
    (bars, record)
}

/// Runs the `strategy-risk-direction` guest on `bars` and returns its
/// order record.
fn risk_direction_guest_record(bars: &[Bar]) -> Backtest {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-sdk/guests/Cargo.toml");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("strategy-parity-guests");
    let request = GuestBuild::new(manifest, target).toolchain(Toolchain::Current);
    let artifacts = build_guests(&request).unwrap_or_else(|error| panic!("building: {error}"));
    let wasm = artifacts
        .iter()
        .find(|artifact| artifact.name == "guest_strategy_risk_direction")
        .expect("the strategy-risk-direction guest is built");
    let bytes = std::fs::read(&wasm.path).expect("readable module");
    let runner = Runner::new(Limits::default()).expect("engine starts");
    let module = runner.load(&bytes).expect("module loads");
    let mut job = Job::new(
        "strategy-risk-direction",
        1,
        "sha256:parity",
        Role::Strategy,
    )
    .with_bars(bars.to_vec());
    job.instrument_id = "parity:spot:main".to_owned();
    job.timeframe = "1h".to_owned();
    let output = runner.run(&module, &job).expect("the guest runs");
    output
        .result
        .backtest
        .expect("the guest reports its orders")
}

/// Runs the `strategy-risk-direction` Pine twin on `bars` through the
/// Pine host and returns its result.
fn pine_risk_direction_result(bars: &[Bar]) -> Value {
    let source = std::fs::read_to_string(parity_dir().join("strategy_risk_direction.pine"))
        .expect("the Pine twin exists");
    let request = json!({
        "source": source,
        "script_id": "strategy-risk-direction",
        "kind": "strategy",
        "instrument": instrument(),
        "timeframe": "1h",
        "bars": bars,
    });
    let outcome: Value = serde_json::from_str(&joseph_pine_host::run_json(&request.to_string()))
        .expect("the Pine host answers JSON");
    assert!(
        outcome["error"].is_null(),
        "Pine failed: {}",
        outcome["error"]
    );
    outcome["result"].clone()
}

/// Checks that the two soft risk rules behave alike in all three
/// languages: the same fills, waiting orders and Strategy Reports, and
/// that the vector really exercised them — an entry against the allowed
/// direction only closes (S1 closes L1, S2 closes L2) or is ignored while
/// flat (S3), and an entry past the position cap fills only up to it (L2
/// orders 5 and fills 2; L3 finds the position at the cap and fills
/// nothing).
#[test]
fn risk_direction_rules_agree_across_languages() {
    let (bars, python) = risk_direction_case();
    let python = host_outcome(&bars, python);
    let rust = host_outcome(&bars, risk_direction_guest_record(&bars));
    let pine = pine_risk_direction_result(&bars);
    let pine_strategy = &pine["strategy"];
    for (label, sdk) in [("python", &python), ("rust", &rust)] {
        assert_eq!(
            sdk["strategy"]["fills"], pine_strategy["fills"],
            "{label} fills differ from Pine's"
        );
        assert_eq!(
            sdk["strategy"]["pending"], pine_strategy["pending"],
            "{label} waiting orders differ from Pine's"
        );
        assert_eq!(
            without_properties(&sdk["strategy"]["report"]),
            without_properties(&pine_strategy["report"]),
            "{label} Strategy Report differs from Pine's"
        );
        for field in [
            "fills",
            "trades",
            "orders",
            "position_size",
            "equity_curve",
            "metrics",
        ] {
            assert_eq!(
                sdk["summary"][field], pine[field],
                "{label} {field} differs from Pine's"
            );
        }
    }
    let ids = fill_ids(&pine);
    assert_eq!(
        ids,
        vec![
            "L1".to_owned(),
            "S1".to_owned(),
            "L2".to_owned(),
            "S2".to_owned()
        ],
        "L3 (at the cap) and S3 (flat, blocked) fill nothing: {ids:?}"
    );
    // The entry against the allowed direction closed instead of entering.
    assert_eq!(filled_qty(&pine, "S1"), Some(-1.0), "S1 closes L1");
    assert_eq!(filled_qty(&pine, "S2"), Some(-2.0), "S2 closes L2");
    // The position cap shrank L2's order of 5 to the remaining 2.
    assert_eq!(filled_qty(&pine, "L2"), Some(2.0), "L2 fills up to the cap");
    assert_eq!(
        pine["position_size"].as_f64(),
        Some(0.0),
        "the strategy ends flat"
    );
}

/// The case `strategy-risk-halts` of `expected.json`: its daily bars and
/// the Python twin's order record.
fn risk_halts_case() -> (Vec<Bar>, Backtest) {
    let text =
        std::fs::read_to_string(parity_dir().join("expected.json")).expect("expected.json exists");
    let fixture: Value = serde_json::from_str(&text).expect("expected.json is JSON");
    let bars: Vec<Bar> =
        serde_json::from_value(fixture["series"]["daily"].clone()).expect("daily bars");
    let case = fixture["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .find(|case| case["name"] == "strategy-risk-halts")
        .expect("expected.json has the strategy-risk-halts case; run generate.py");
    let record = serde_json::from_value(case["expected"]["daily"]["backtest"].clone())
        .expect("the Python twin reported its orders");
    (bars, record)
}

/// [`host_outcome`] verifying a record over daily bars: on a daily
/// timeframe every bar is a session, which the halting rules count.
fn host_outcome_daily(bars: &[Bar], record: Backtest) -> Value {
    let run = HostRun {
        settings: base_settings(),
        bars: broker_bars(bars),
        timeframe: "1d".into(),
        record,
        context: ReportContext {
            symbol: Some("parity:perp:MAIN".into()),
            timeframe: Some("1d".into()),
            inputs: vec![],
            benchmark: None,
        },
        intrabars: vec![],
    };
    let verified = verify_run(&run).unwrap_or_else(|error| panic!("the record verifies: {error}"));
    json!({"strategy": verified.report, "summary": verified.summary})
}

/// Runs the `strategy-risk-halts` guest on `bars` (daily timeframe) and
/// returns its order record.
fn risk_halts_guest_record(bars: &[Bar]) -> Backtest {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-sdk/guests/Cargo.toml");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("strategy-parity-guests");
    let request = GuestBuild::new(manifest, target).toolchain(Toolchain::Current);
    let artifacts = build_guests(&request).unwrap_or_else(|error| panic!("building: {error}"));
    let wasm = artifacts
        .iter()
        .find(|artifact| artifact.name == "guest_strategy_risk_halts")
        .expect("the strategy-risk-halts guest is built");
    let bytes = std::fs::read(&wasm.path).expect("readable module");
    let runner = Runner::new(Limits::default()).expect("engine starts");
    let module = runner.load(&bytes).expect("module loads");
    let mut job = Job::new("strategy-risk-halts", 1, "sha256:parity", Role::Strategy)
        .with_bars(bars.to_vec());
    job.instrument_id = "parity:spot:main".to_owned();
    job.timeframe = "1d".to_owned();
    let output = runner.run(&module, &job).expect("the guest runs");
    output
        .result
        .backtest
        .expect("the guest reports its orders")
}

/// Runs the `strategy-risk-halts` Pine twin on `bars` (daily timeframe)
/// through the Pine host and returns its result.
fn pine_risk_halts_result(bars: &[Bar]) -> Value {
    let source = std::fs::read_to_string(parity_dir().join("strategy_risk_halts.pine"))
        .expect("the Pine twin exists");
    let request = json!({
        "source": source,
        "script_id": "strategy-risk-halts",
        "kind": "strategy",
        "instrument": instrument(),
        "timeframe": "1d",
        "bars": bars,
    });
    let outcome: Value = serde_json::from_str(&joseph_pine_host::run_json(&request.to_string()))
        .expect("the Pine host answers JSON");
    assert!(
        outcome["error"].is_null(),
        "Pine failed: {}",
        outcome["error"]
    );
    outcome["result"].clone()
}

/// Checks that the halting risk rules behave alike in all three
/// languages: the same fills, waiting orders and Strategy Reports, and
/// that the vector really exercised them — each losing session's
/// intraday loss closes the position with a "Risk management" fill, and
/// two losing sessions in a row stop trading for good, so the last
/// entry never fills.
#[test]
fn risk_halts_rules_agree_across_languages() {
    let (bars, python) = risk_halts_case();
    let python = host_outcome_daily(&bars, python);
    let rust = host_outcome_daily(&bars, risk_halts_guest_record(&bars));
    let pine = pine_risk_halts_result(&bars);
    let pine_strategy = &pine["strategy"];
    for (label, sdk) in [("python", &python), ("rust", &rust)] {
        assert_eq!(
            sdk["strategy"]["fills"], pine_strategy["fills"],
            "{label} fills differ from Pine's"
        );
        assert_eq!(
            sdk["strategy"]["pending"], pine_strategy["pending"],
            "{label} waiting orders differ from Pine's"
        );
        assert_eq!(
            without_properties(&sdk["strategy"]["report"]),
            without_properties(&pine_strategy["report"]),
            "{label} Strategy Report differs from Pine's"
        );
        for field in [
            "fills",
            "trades",
            "orders",
            "position_size",
            "equity_curve",
            "metrics",
        ] {
            assert_eq!(
                sdk["summary"][field], pine[field],
                "{label} {field} differs from Pine's"
            );
        }
    }
    // Two entries and the two intraday-loss closes, in bar order.
    let ids = fill_ids(&pine);
    assert_eq!(
        ids,
        vec![
            "L1".to_owned(),
            "Risk management".to_owned(),
            "L2".to_owned(),
            "Risk management".to_owned(),
        ],
        "the halts close each losing session's position: {ids:?}"
    );
    // The permanent halt stopped trading: the last entry never filled
    // and nothing waits any more.
    assert!(
        !ids.contains(&"L3".to_owned()),
        "the consecutive-loss-days halt stops L3: {ids:?}"
    );
    assert_eq!(
        pine_strategy["pending"],
        json!([]),
        "nothing waits after the permanent halt"
    );
    assert_eq!(pine["position_size"].as_f64(), Some(0.0), "ends flat");
}

/// The case `strategy-risk-drawdown` of `expected.json`: its daily bars
/// and the Python twin's order record.
fn risk_drawdown_case() -> (Vec<Bar>, Backtest) {
    let text =
        std::fs::read_to_string(parity_dir().join("expected.json")).expect("expected.json exists");
    let fixture: Value = serde_json::from_str(&text).expect("expected.json is JSON");
    let bars: Vec<Bar> =
        serde_json::from_value(fixture["series"]["drawdown"].clone()).expect("drawdown bars");
    let case = fixture["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .find(|case| case["name"] == "strategy-risk-drawdown")
        .expect("expected.json has the strategy-risk-drawdown case; run generate.py");
    let record = serde_json::from_value(case["expected"]["drawdown"]["backtest"].clone())
        .expect("the Python twin reported its orders");
    (bars, record)
}

/// Runs the `strategy-risk-drawdown` guest on `bars` (daily timeframe)
/// and returns its order record.
fn risk_drawdown_guest_record(bars: &[Bar]) -> Backtest {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-sdk/guests/Cargo.toml");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("strategy-parity-guests");
    let request = GuestBuild::new(manifest, target).toolchain(Toolchain::Current);
    let artifacts = build_guests(&request).unwrap_or_else(|error| panic!("building: {error}"));
    let wasm = artifacts
        .iter()
        .find(|artifact| artifact.name == "guest_strategy_risk_drawdown")
        .expect("the strategy-risk-drawdown guest is built");
    let bytes = std::fs::read(&wasm.path).expect("readable module");
    let runner = Runner::new(Limits::default()).expect("engine starts");
    let module = runner.load(&bytes).expect("module loads");
    let mut job = Job::new("strategy-risk-drawdown", 1, "sha256:parity", Role::Strategy)
        .with_bars(bars.to_vec());
    job.instrument_id = "parity:spot:main".to_owned();
    job.timeframe = "1d".to_owned();
    let output = runner.run(&module, &job).expect("the guest runs");
    output
        .result
        .backtest
        .expect("the guest reports its orders")
}

/// Runs the `strategy-risk-drawdown` Pine twin on `bars` (daily
/// timeframe) through the Pine host and returns its result.
fn pine_risk_drawdown_result(bars: &[Bar]) -> Value {
    let source = std::fs::read_to_string(parity_dir().join("strategy_risk_drawdown.pine"))
        .expect("the Pine twin exists");
    let request = json!({
        "source": source,
        "script_id": "strategy-risk-drawdown",
        "kind": "strategy",
        "instrument": instrument(),
        "timeframe": "1d",
        "bars": bars,
    });
    let outcome: Value = serde_json::from_str(&joseph_pine_host::run_json(&request.to_string()))
        .expect("the Pine host answers JSON");
    assert!(
        outcome["error"].is_null(),
        "Pine failed: {}",
        outcome["error"]
    );
    outcome["result"].clone()
}

/// Checks that `max_drawdown` behaves alike in all three languages: the
/// same fills, waiting orders and Strategy Reports, and that the vector
/// really exercised it — the crash bar's drawdown past the limit closes
/// the position with a "Risk management" fill and stops trading for
/// good, so the later entry never fills and nothing waits.
#[test]
fn risk_drawdown_rule_agrees_across_languages() {
    let (bars, python) = risk_drawdown_case();
    let python = host_outcome_daily(&bars, python);
    let rust = host_outcome_daily(&bars, risk_drawdown_guest_record(&bars));
    let pine = pine_risk_drawdown_result(&bars);
    let pine_strategy = &pine["strategy"];
    for (label, sdk) in [("python", &python), ("rust", &rust)] {
        assert_eq!(
            sdk["strategy"]["fills"], pine_strategy["fills"],
            "{label} fills differ from Pine's"
        );
        assert_eq!(
            sdk["strategy"]["pending"], pine_strategy["pending"],
            "{label} waiting orders differ from Pine's"
        );
        assert_eq!(
            without_properties(&sdk["strategy"]["report"]),
            without_properties(&pine_strategy["report"]),
            "{label} Strategy Report differs from Pine's"
        );
        for field in [
            "fills",
            "trades",
            "orders",
            "position_size",
            "equity_curve",
            "metrics",
        ] {
            assert_eq!(
                sdk["summary"][field], pine[field],
                "{label} {field} differs from Pine's"
            );
        }
    }
    let ids = fill_ids(&pine);
    assert_eq!(
        ids,
        vec!["L1".to_owned(), "Risk management".to_owned()],
        "the drawdown halt closes the position: {ids:?}"
    );
    assert_eq!(
        pine_strategy["pending"],
        json!([]),
        "the permanent halt drops the later entry"
    );
    assert_eq!(pine["position_size"].as_f64(), Some(0.0), "ends flat");
}

/// The case `strategy-netting` of `expected.json`: its bars and the
/// Python twin's order record.
fn netting_case() -> (Vec<Bar>, Backtest) {
    let text =
        std::fs::read_to_string(parity_dir().join("expected.json")).expect("expected.json exists");
    let fixture: Value = serde_json::from_str(&text).expect("expected.json is JSON");
    let bars: Vec<Bar> =
        serde_json::from_value(fixture["series"]["main"].clone()).expect("main bars");
    let case = fixture["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .find(|case| case["name"] == "strategy-netting")
        .expect("expected.json has the strategy-netting case; run generate.py");
    let record = serde_json::from_value(case["expected"]["main"]["backtest"].clone())
        .expect("the Python twin reported its orders");
    (bars, record)
}

/// Runs the `strategy-netting` guest on `bars` and returns its order
/// record.
fn netting_guest_record(bars: &[Bar]) -> Backtest {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-sdk/guests/Cargo.toml");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("strategy-parity-guests");
    let request = GuestBuild::new(manifest, target).toolchain(Toolchain::Current);
    let artifacts = build_guests(&request).unwrap_or_else(|error| panic!("building: {error}"));
    let wasm = artifacts
        .iter()
        .find(|artifact| artifact.name == "guest_strategy_netting")
        .expect("the strategy-netting guest is built");
    let bytes = std::fs::read(&wasm.path).expect("readable module");
    let runner = Runner::new(Limits::default()).expect("engine starts");
    let module = runner.load(&bytes).expect("module loads");
    let mut job =
        Job::new("strategy-netting", 1, "sha256:parity", Role::Strategy).with_bars(bars.to_vec());
    job.instrument_id = "parity:spot:main".to_owned();
    job.timeframe = "1h".to_owned();
    let output = runner.run(&module, &job).expect("the guest runs");
    output
        .result
        .backtest
        .expect("the guest reports its orders")
}

/// Runs the `strategy-netting` Pine twin on `bars` through the Pine host
/// and returns its result.
fn pine_netting_result(bars: &[Bar]) -> Value {
    let source = std::fs::read_to_string(parity_dir().join("strategy_netting.pine"))
        .expect("the Pine twin exists");
    let request = json!({
        "source": source,
        "script_id": "strategy-netting",
        "kind": "strategy",
        "instrument": instrument(),
        "timeframe": "1h",
        "bars": bars,
    });
    let outcome: Value = serde_json::from_str(&joseph_pine_host::run_json(&request.to_string()))
        .expect("the Pine host answers JSON");
    assert!(
        outcome["error"].is_null(),
        "Pine failed: {}",
        outcome["error"]
    );
    outcome["result"].clone()
}

/// Checks that `strategy.order`'s netting behaves alike in all three
/// languages: the same fills, waiting orders and Strategy Reports, and
/// that the vector really exercised it — an order against the position
/// reduces it instead of reversing it (N2 sells 0.4 against the long 1,
/// leaving 0.6; N3 sells 1, closing the 0.6 and opening 0.4 short),
/// before `close_all` ends the run flat.
#[test]
fn netting_agrees_across_languages() {
    let (bars, python) = netting_case();
    let python = host_outcome(&bars, python);
    let rust = host_outcome(&bars, netting_guest_record(&bars));
    let pine = pine_netting_result(&bars);
    let pine_strategy = &pine["strategy"];
    for (label, sdk) in [("python", &python), ("rust", &rust)] {
        assert_eq!(
            sdk["strategy"]["fills"], pine_strategy["fills"],
            "{label} fills differ from Pine's"
        );
        assert_eq!(
            sdk["strategy"]["pending"], pine_strategy["pending"],
            "{label} waiting orders differ from Pine's"
        );
        assert_eq!(
            without_properties(&sdk["strategy"]["report"]),
            without_properties(&pine_strategy["report"]),
            "{label} Strategy Report differs from Pine's"
        );
        for field in [
            "fills",
            "trades",
            "orders",
            "position_size",
            "equity_curve",
            "metrics",
        ] {
            assert_eq!(
                sdk["summary"][field], pine[field],
                "{label} {field} differs from Pine's"
            );
        }
    }
    // N1 buys 1; N2 reduces it to 0.6 instead of reversing; N3 closes
    // the 0.6 and opens 0.4 short; close_all buys the 0.4 back.
    assert_eq!(filled_qty(&pine, "N1"), Some(1.0), "N1 buys 1");
    assert_eq!(filled_qty(&pine, "N2"), Some(-0.4), "N2 reduces by 0.4");
    let n3: Vec<f64> = pine["strategy"]["fills"]
        .as_array()
        .expect("fills")
        .iter()
        .filter(|fill| fill["id"].as_str() == Some("N3"))
        .filter_map(|fill| fill["qty"].as_f64())
        .collect();
    assert_eq!(
        n3,
        vec![-0.6, -0.4],
        "N3 closes 0.6 and opens 0.4 short: {n3:?}"
    );
    assert_eq!(
        pine["position_size"].as_f64(),
        Some(0.0),
        "close_all ends flat"
    );
}

/// The case `strategy-reversal` of `expected.json`: its bars and the
/// Python twin's order record.
fn reversal_case() -> (Vec<Bar>, Backtest) {
    let text =
        std::fs::read_to_string(parity_dir().join("expected.json")).expect("expected.json exists");
    let fixture: Value = serde_json::from_str(&text).expect("expected.json is JSON");
    let bars: Vec<Bar> =
        serde_json::from_value(fixture["series"]["main"].clone()).expect("main bars");
    let case = fixture["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .find(|case| case["name"] == "strategy-reversal")
        .expect("expected.json has the strategy-reversal case; run generate.py");
    let record = serde_json::from_value(case["expected"]["main"]["backtest"].clone())
        .expect("the Python twin reported its orders");
    (bars, record)
}

/// Runs the `strategy-reversal` guest on `bars` and returns its order
/// record.
fn reversal_guest_record(bars: &[Bar]) -> Backtest {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-sdk/guests/Cargo.toml");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("strategy-parity-guests");
    let request = GuestBuild::new(manifest, target).toolchain(Toolchain::Current);
    let artifacts = build_guests(&request).unwrap_or_else(|error| panic!("building: {error}"));
    let wasm = artifacts
        .iter()
        .find(|artifact| artifact.name == "guest_strategy_reversal")
        .expect("the strategy-reversal guest is built");
    let bytes = std::fs::read(&wasm.path).expect("readable module");
    let runner = Runner::new(Limits::default()).expect("engine starts");
    let module = runner.load(&bytes).expect("module loads");
    let mut job =
        Job::new("strategy-reversal", 1, "sha256:parity", Role::Strategy).with_bars(bars.to_vec());
    job.instrument_id = "parity:spot:main".to_owned();
    job.timeframe = "1h".to_owned();
    let output = runner.run(&module, &job).expect("the guest runs");
    output
        .result
        .backtest
        .expect("the guest reports its orders")
}

/// Runs the `strategy-reversal` Pine twin on `bars` through the Pine
/// host and returns its result.
fn pine_reversal_result(bars: &[Bar]) -> Value {
    let source = std::fs::read_to_string(parity_dir().join("strategy_reversal.pine"))
        .expect("the Pine twin exists");
    let request = json!({
        "source": source,
        "script_id": "strategy-reversal",
        "kind": "strategy",
        "instrument": instrument(),
        "timeframe": "1h",
        "bars": bars,
    });
    let outcome: Value = serde_json::from_str(&joseph_pine_host::run_json(&request.to_string()))
        .expect("the Pine host answers JSON");
    assert!(
        outcome["error"].is_null(),
        "Pine failed: {}",
        outcome["error"]
    );
    outcome["result"].clone()
}

/// Checks that a reversal behaves alike in all three languages: the
/// same fills, waiting orders and Strategy Reports, and that the vector
/// really exercised it — the opposite `strategy.entry` closes the long
/// and opens the short in one order (R2 fills twice on the same bar),
/// before `close_all` ends the run flat.
#[test]
fn reversal_agrees_across_languages() {
    let (bars, python) = reversal_case();
    let python = host_outcome(&bars, python);
    let rust = host_outcome(&bars, reversal_guest_record(&bars));
    let pine = pine_reversal_result(&bars);
    let pine_strategy = &pine["strategy"];
    for (label, sdk) in [("python", &python), ("rust", &rust)] {
        assert_eq!(
            sdk["strategy"]["fills"], pine_strategy["fills"],
            "{label} fills differ from Pine's"
        );
        assert_eq!(
            sdk["strategy"]["pending"], pine_strategy["pending"],
            "{label} waiting orders differ from Pine's"
        );
        assert_eq!(
            without_properties(&sdk["strategy"]["report"]),
            without_properties(&pine_strategy["report"]),
            "{label} Strategy Report differs from Pine's"
        );
        for field in [
            "fills",
            "trades",
            "orders",
            "position_size",
            "equity_curve",
            "metrics",
        ] {
            assert_eq!(
                sdk["summary"][field], pine[field],
                "{label} {field} differs from Pine's"
            );
        }
    }
    // R1 buys 1; R2 closes it and opens the short 1 (two fills, one
    // order); close_all buys the short back.
    let ids = fill_ids(&pine);
    assert_eq!(
        ids,
        vec![
            "R1".to_owned(),
            "R2".to_owned(),
            "R2".to_owned(),
            "Close entry(s) order all".to_owned(),
        ],
        "the reversal closes and opens in one order: {ids:?}"
    );
    assert_eq!(pine["position_size"].as_f64(), Some(0.0), "ends flat");
}

/// The close-rule case (`strategy-close-fifo` or `strategy-close-any`)
/// of `expected.json`: its bars and the Python twin's order record.
fn close_rule_case(variant: &str) -> (Vec<Bar>, Backtest) {
    let text =
        std::fs::read_to_string(parity_dir().join("expected.json")).expect("expected.json exists");
    let fixture: Value = serde_json::from_str(&text).expect("expected.json is JSON");
    let bars: Vec<Bar> =
        serde_json::from_value(fixture["series"]["main"].clone()).expect("main bars");
    let name = format!("strategy-close-{variant}");
    let case = fixture["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .find(|case| case["name"] == name)
        .unwrap_or_else(|| panic!("expected.json has the {name} case; run generate.py"));
    let record = serde_json::from_value(case["expected"]["main"]["backtest"].clone())
        .expect("the Python twin reported its orders");
    (bars, record)
}

/// Runs the close-rule guest (`strategy-close-fifo` or
/// `strategy-close-any`) on `bars` and returns its order record.
fn close_rule_guest_record(variant: &str, bars: &[Bar]) -> Backtest {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-sdk/guests/Cargo.toml");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("strategy-parity-guests");
    let request = GuestBuild::new(manifest, target).toolchain(Toolchain::Current);
    let artifacts = build_guests(&request).unwrap_or_else(|error| panic!("building: {error}"));
    let guest = format!("guest_strategy_close_{variant}");
    let wasm = artifacts
        .iter()
        .find(|artifact| artifact.name == guest)
        .unwrap_or_else(|| panic!("the {guest} guest is built"));
    let bytes = std::fs::read(&wasm.path).expect("readable module");
    let runner = Runner::new(Limits::default()).expect("engine starts");
    let module = runner.load(&bytes).expect("module loads");
    let name = format!("strategy-close-{variant}");
    let mut job = Job::new(&name, 1, "sha256:parity", Role::Strategy).with_bars(bars.to_vec());
    job.instrument_id = "parity:spot:main".to_owned();
    job.timeframe = "1h".to_owned();
    let output = runner.run(&module, &job).expect("the guest runs");
    output
        .result
        .backtest
        .expect("the guest reports its orders")
}

/// Runs the close-rule Pine twin (`strategy-close-fifo` or
/// `strategy-close-any`) on `bars` through the Pine host and returns
/// its result.
fn pine_close_rule_result(variant: &str, bars: &[Bar]) -> Value {
    let source =
        std::fs::read_to_string(parity_dir().join(format!("strategy_close_{variant}.pine")))
            .expect("the Pine twin exists");
    let request = json!({
        "source": source,
        "script_id": format!("strategy-close-{variant}"),
        "kind": "strategy",
        "instrument": instrument(),
        "timeframe": "1h",
        "bars": bars,
    });
    let outcome: Value = serde_json::from_str(&joseph_pine_host::run_json(&request.to_string()))
        .expect("the Pine host answers JSON");
    assert!(
        outcome["error"].is_null(),
        "Pine failed: {}",
        outcome["error"]
    );
    outcome["result"].clone()
}

/// Checks that both close rules behave alike in all three languages and
/// differently from each other: the same fills, waiting orders and
/// Strategy Reports per variant, and — across the variants — the first
/// trade closes the oldest entry under FIFO but the entry the exit
/// names under ANY.
#[test]
fn close_rules_agree_and_differ() {
    let mut first_entries = Vec::new();
    for variant in ["fifo", "any"] {
        let (bars, python) = close_rule_case(variant);
        let python = host_outcome(&bars, python);
        let rust = host_outcome(&bars, close_rule_guest_record(variant, &bars));
        let pine = pine_close_rule_result(variant, &bars);
        let pine_strategy = &pine["strategy"];
        for (label, sdk) in [("python", &python), ("rust", &rust)] {
            assert_eq!(
                sdk["strategy"]["fills"], pine_strategy["fills"],
                "{variant}/{label} fills differ from Pine's"
            );
            assert_eq!(
                sdk["strategy"]["pending"], pine_strategy["pending"],
                "{variant}/{label} waiting orders differ from Pine's"
            );
            assert_eq!(
                without_properties(&sdk["strategy"]["report"]),
                without_properties(&pine_strategy["report"]),
                "{variant}/{label} Strategy Report differs from Pine's"
            );
            for field in [
                "fills",
                "trades",
                "orders",
                "position_size",
                "equity_curve",
                "metrics",
            ] {
                assert_eq!(
                    sdk["summary"][field], pine[field],
                    "{variant}/{label} {field} differs from Pine's"
                );
            }
        }
        let ids = fill_ids(&pine);
        assert_eq!(
            ids,
            vec![
                "A".to_owned(),
                "B".to_owned(),
                "Close entry(s) order B".to_owned(),
                "Close entry(s) order all".to_owned(),
            ],
            "{variant}: the itinerary's fills: {ids:?}"
        );
        // The first trade's entry: FIFO takes the oldest (A), ANY the
        // entry the close names (B).
        let trades = pine_strategy["report"]["trades"]
            .as_array()
            .unwrap_or_else(|| panic!("{variant}: the report lists its trades"));
        first_entries.push(
            trades
                .first()
                .and_then(|trade| trade["entry_id"].as_str())
                .map(str::to_owned)
                .unwrap_or_default(),
        );
    }
    assert_eq!(
        first_entries,
        vec!["A".to_owned(), "B".to_owned()],
        "FIFO closes the oldest entry, ANY the named one"
    );
}

/// The sizing case of `expected.json` ("fixed", "cash" or "percent"):
/// its bars and the Python twin's order record.
fn sizing_case(variant: &str) -> (Vec<Bar>, Backtest) {
    let text =
        std::fs::read_to_string(parity_dir().join("expected.json")).expect("expected.json exists");
    let fixture: Value = serde_json::from_str(&text).expect("expected.json is JSON");
    let bars: Vec<Bar> =
        serde_json::from_value(fixture["series"]["main"].clone()).expect("main bars");
    let name = format!("strategy-sizing-{variant}");
    let case = fixture["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .find(|case| case["name"] == name)
        .unwrap_or_else(|| panic!("expected.json has the {name} case; run generate.py"));
    let record = serde_json::from_value(case["expected"]["main"]["backtest"].clone())
        .expect("the Python twin reported its orders");
    (bars, record)
}

/// Runs the sizing guest (`guest-strategy-sizing-<variant>`) on `bars`
/// and returns its order record.
fn sizing_guest_record(variant: &str, bars: &[Bar]) -> Backtest {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-sdk/guests/Cargo.toml");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("strategy-parity-guests");
    let request = GuestBuild::new(manifest, target).toolchain(Toolchain::Current);
    let artifacts = build_guests(&request).unwrap_or_else(|error| panic!("building: {error}"));
    let guest = format!("guest_strategy_sizing_{variant}");
    let wasm = artifacts
        .iter()
        .find(|artifact| artifact.name == guest)
        .unwrap_or_else(|| panic!("the {guest} guest is built"));
    let bytes = std::fs::read(&wasm.path).expect("readable module");
    let runner = Runner::new(Limits::default()).expect("engine starts");
    let module = runner.load(&bytes).expect("module loads");
    let name = format!("strategy-sizing-{variant}");
    let mut job = Job::new(&name, 1, "sha256:parity", Role::Strategy).with_bars(bars.to_vec());
    job.instrument_id = "parity:spot:main".to_owned();
    job.timeframe = "1h".to_owned();
    let output = runner.run(&module, &job).expect("the guest runs");
    output
        .result
        .backtest
        .expect("the guest reports its orders")
}

/// Runs the sizing Pine twin (`strategy_sizing_<variant>.pine`) on
/// `bars` through the Pine host and returns its result.
fn pine_sizing_result(variant: &str, bars: &[Bar]) -> Value {
    let source =
        std::fs::read_to_string(parity_dir().join(format!("strategy_sizing_{variant}.pine")))
            .expect("the Pine twin exists");
    let request = json!({
        "source": source,
        "script_id": format!("strategy-sizing-{variant}"),
        "kind": "strategy",
        "instrument": instrument(),
        "timeframe": "1h",
        "bars": bars,
    });
    let outcome: Value = serde_json::from_str(&joseph_pine_host::run_json(&request.to_string()))
        .expect("the Pine host answers JSON");
    assert!(
        outcome["error"].is_null(),
        "Pine failed: {}",
        outcome["error"]
    );
    outcome["result"].clone()
}

/// Checks that each default sizing behaves alike in all three languages
/// and sizes the quantityless entry as declared: two contracts fixed,
/// five cash, ten percent of equity.
#[test]
fn sizings_agree_and_size_as_declared() {
    let expected = [("fixed", 2.0), ("cash", 5.0), ("percent", 10.0)];
    for (variant, qty) in expected {
        let (bars, python) = sizing_case(variant);
        let python = host_outcome(&bars, python);
        let rust = host_outcome(&bars, sizing_guest_record(variant, &bars));
        let pine = pine_sizing_result(variant, &bars);
        let pine_strategy = &pine["strategy"];
        for (label, sdk) in [("python", &python), ("rust", &rust)] {
            assert_eq!(
                sdk["strategy"]["fills"], pine_strategy["fills"],
                "{variant}/{label} fills differ from Pine's"
            );
            assert_eq!(
                sdk["strategy"]["pending"], pine_strategy["pending"],
                "{variant}/{label} waiting orders differ from Pine's"
            );
            assert_eq!(
                without_properties(&sdk["strategy"]["report"]),
                without_properties(&pine_strategy["report"]),
                "{variant}/{label} Strategy Report differs from Pine's"
            );
            for field in [
                "fills",
                "trades",
                "orders",
                "position_size",
                "equity_curve",
                "metrics",
            ] {
                assert_eq!(
                    sdk["summary"][field], pine[field],
                    "{variant}/{label} {field} differs from Pine's"
                );
            }
        }
        assert_eq!(
            filled_qty(&pine, "D"),
            Some(qty),
            "{variant}: the default sizing trades {qty} contracts"
        );
    }
}

/// The commission case of `expected.json` ("per_contract" or
/// "per_order"): its bars and the Python twin's order record.
fn commission_case(variant: &str) -> (Vec<Bar>, Backtest) {
    let text =
        std::fs::read_to_string(parity_dir().join("expected.json")).expect("expected.json exists");
    let fixture: Value = serde_json::from_str(&text).expect("expected.json is JSON");
    let bars: Vec<Bar> =
        serde_json::from_value(fixture["series"]["main"].clone()).expect("main bars");
    let name = format!("strategy-commission-{}", variant.replace('_', "-"));
    let case = fixture["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .find(|case| case["name"] == name)
        .unwrap_or_else(|| panic!("expected.json has the {name} case; run generate.py"));
    let record = serde_json::from_value(case["expected"]["main"]["backtest"].clone())
        .expect("the Python twin reported its orders");
    (bars, record)
}

/// Runs the commission guest (`guest-strategy-commission-<variant>`) on
/// `bars` and returns its order record.
fn commission_guest_record(variant: &str, bars: &[Bar]) -> Backtest {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-sdk/guests/Cargo.toml");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("strategy-parity-guests");
    let request = GuestBuild::new(manifest, target).toolchain(Toolchain::Current);
    let artifacts = build_guests(&request).unwrap_or_else(|error| panic!("building: {error}"));
    let guest = format!("guest_strategy_commission_{variant}");
    let wasm = artifacts
        .iter()
        .find(|artifact| artifact.name == guest)
        .unwrap_or_else(|| panic!("the {guest} guest is built"));
    let bytes = std::fs::read(&wasm.path).expect("readable module");
    let runner = Runner::new(Limits::default()).expect("engine starts");
    let module = runner.load(&bytes).expect("module loads");
    let name = format!("strategy-commission-{variant}");
    let mut job = Job::new(&name, 1, "sha256:parity", Role::Strategy).with_bars(bars.to_vec());
    job.instrument_id = "parity:spot:main".to_owned();
    job.timeframe = "1h".to_owned();
    let output = runner.run(&module, &job).expect("the guest runs");
    output
        .result
        .backtest
        .expect("the guest reports its orders")
}

/// Runs the commission Pine twin (`strategy_commission_<variant>.pine`)
/// on `bars` through the Pine host and returns its result.
fn pine_commission_result(variant: &str, bars: &[Bar]) -> Value {
    let source =
        std::fs::read_to_string(parity_dir().join(format!("strategy_commission_{variant}.pine")))
            .expect("the Pine twin exists");
    let request = json!({
        "source": source,
        "script_id": format!("strategy-commission-{variant}"),
        "kind": "strategy",
        "instrument": instrument(),
        "timeframe": "1h",
        "bars": bars,
    });
    let outcome: Value = serde_json::from_str(&joseph_pine_host::run_json(&request.to_string()))
        .expect("the Pine host answers JSON");
    assert!(
        outcome["error"].is_null(),
        "Pine failed: {}",
        outcome["error"]
    );
    outcome["result"].clone()
}

/// Checks that each commission form behaves alike in all three
/// languages and charges as declared: the per-contract fee leaves the
/// small round trip profitable (1.0 fee under its 1.354 gross) while
/// the per-order fee turns it negative (2.0 fee), the 2-contract
/// round trip paying the same 2.0 either way.
#[test]
fn commission_forms_agree_and_charge_as_declared() {
    let mut large_profit: Option<f64> = None;
    for (variant, small_positive) in [("per_contract", true), ("per_order", false)] {
        let (bars, python) = commission_case(variant);
        let python = host_outcome(&bars, python);
        let rust = host_outcome(&bars, commission_guest_record(variant, &bars));
        let pine = pine_commission_result(variant, &bars);
        let pine_strategy = &pine["strategy"];
        for (label, sdk) in [("python", &python), ("rust", &rust)] {
            assert_eq!(
                sdk["strategy"]["fills"], pine_strategy["fills"],
                "{variant}/{label} fills differ from Pine's"
            );
            assert_eq!(
                sdk["strategy"]["pending"], pine_strategy["pending"],
                "{variant}/{label} waiting orders differ from Pine's"
            );
            assert_eq!(
                without_properties(&sdk["strategy"]["report"]),
                without_properties(&pine_strategy["report"]),
                "{variant}/{label} Strategy Report differs from Pine's"
            );
            for field in [
                "fills",
                "trades",
                "orders",
                "position_size",
                "equity_curve",
                "metrics",
            ] {
                assert_eq!(
                    sdk["summary"][field], pine[field],
                    "{variant}/{label} {field} differs from Pine's"
                );
            }
        }
        let trades = pine_strategy["report"]["trades"]
            .as_array()
            .unwrap_or_else(|| panic!("{variant}: the report lists its trades"));
        assert_eq!(trades.len(), 2, "{variant}: two round trips");
        // The small C2 round trip: gross 1.354 against a 1.0 per-
        // contract fee (profitable) or a 2.0 per-order fee (negative).
        let small = trades[1]["profit"].as_f64().unwrap_or(f64::NAN);
        assert_eq!(
            small > 0.0,
            small_positive,
            "{variant}: the small trade's profit is {small}"
        );
        // Both forms charge the 2-contract round trip 2.0, so its
        // profit matches.
        let large = trades[0]["profit"].as_f64().unwrap_or(f64::NAN);
        if let Some(first) = large_profit {
            assert_eq!(
                large, first,
                "{variant}: the large trade matches the other form"
            );
        } else {
            large_profit = Some(large);
        }
    }
}

/// The case `strategy-calc-on-fills` of `expected.json`: its bars and
/// the Python twin's order record.
fn calc_on_fills_case() -> (Vec<Bar>, Backtest) {
    let text =
        std::fs::read_to_string(parity_dir().join("expected.json")).expect("expected.json exists");
    let fixture: Value = serde_json::from_str(&text).expect("expected.json is JSON");
    let bars: Vec<Bar> =
        serde_json::from_value(fixture["series"]["main"].clone()).expect("main bars");
    let case = fixture["cases"]
        .as_array()
        .expect("cases")
        .iter()
        .find(|case| case["name"] == "strategy-calc-on-fills")
        .expect("expected.json has the strategy-calc-on-fills case; run generate.py");
    let record = serde_json::from_value(case["expected"]["main"]["backtest"].clone())
        .expect("the Python twin reported its orders");
    (bars, record)
}

/// Runs the `strategy-calc-on-fills` guest on `bars` and returns its
/// order record.
fn calc_on_fills_guest_record(bars: &[Bar]) -> Backtest {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-sdk/guests/Cargo.toml");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("strategy-parity-guests");
    let request = GuestBuild::new(manifest, target).toolchain(Toolchain::Current);
    let artifacts = build_guests(&request).unwrap_or_else(|error| panic!("building: {error}"));
    let wasm = artifacts
        .iter()
        .find(|artifact| artifact.name == "guest_strategy_calc_on_fills")
        .expect("the strategy-calc-on-fills guest is built");
    let bytes = std::fs::read(&wasm.path).expect("readable module");
    let runner = Runner::new(Limits::default()).expect("engine starts");
    let module = runner.load(&bytes).expect("module loads");
    let mut job = Job::new("strategy-calc-on-fills", 1, "sha256:parity", Role::Strategy)
        .with_bars(bars.to_vec());
    job.instrument_id = "parity:spot:main".to_owned();
    job.timeframe = "1h".to_owned();
    let output = runner.run(&module, &job).expect("the guest runs");
    output
        .result
        .backtest
        .expect("the guest reports its orders")
}

/// Runs the `strategy-calc-on-fills` Pine twin on `bars` through the
/// Pine host and returns its result.
fn pine_calc_on_fills_result(bars: &[Bar]) -> Value {
    let source = std::fs::read_to_string(parity_dir().join("strategy_calc_on_fills.pine"))
        .expect("the Pine twin exists");
    let request = json!({
        "source": source,
        "script_id": "strategy-calc-on-fills",
        "kind": "strategy",
        "instrument": instrument(),
        "timeframe": "1h",
        "bars": bars,
    });
    let outcome: Value = serde_json::from_str(&joseph_pine_host::run_json(&request.to_string()))
        .expect("the Pine host answers JSON");
    assert!(
        outcome["error"].is_null(),
        "Pine failed: {}",
        outcome["error"]
    );
    outcome["result"].clone()
}

/// Checks that `calc_on_order_fills` behaves alike in all three
/// languages and works as declared: the follow-up entry places and
/// fills on the same bar as the first fill (the script recalculates
/// after the fill), before `close_all` ends the run flat.
#[test]
fn calc_on_fills_agrees_across_languages() {
    let (bars, python) = calc_on_fills_case();
    let python = host_outcome(&bars, python);
    let rust = host_outcome(&bars, calc_on_fills_guest_record(&bars));
    let pine = pine_calc_on_fills_result(&bars);
    let pine_strategy = &pine["strategy"];
    for (label, sdk) in [("python", &python), ("rust", &rust)] {
        assert_eq!(
            sdk["strategy"]["fills"], pine_strategy["fills"],
            "{label} fills differ from Pine's"
        );
        assert_eq!(
            sdk["strategy"]["pending"], pine_strategy["pending"],
            "{label} waiting orders differ from Pine's"
        );
        assert_eq!(
            without_properties(&sdk["strategy"]["report"]),
            without_properties(&pine_strategy["report"]),
            "{label} Strategy Report differs from Pine's"
        );
        for field in [
            "fills",
            "trades",
            "orders",
            "position_size",
            "equity_curve",
            "metrics",
        ] {
            assert_eq!(
                sdk["summary"][field], pine[field],
                "{label} {field} differs from Pine's"
            );
        }
    }
    // F1 fills on bar 1's open; the recalc places F2, which fills on
    // the same bar; close_all then closes both.
    let ids = fill_ids(&pine);
    assert_eq!(
        ids,
        vec![
            "F1".to_owned(),
            "F2".to_owned(),
            "Close entry(s) order all".to_owned(),
        ],
        "the follow-up fills on the same bar: {ids:?}"
    );
    let bars_of: Vec<usize> = pine_strategy["fills"]
        .as_array()
        .expect("fills")
        .iter()
        .map(|fill| fill["bar"].as_u64().expect("bar") as usize)
        .collect();
    assert_eq!(
        bars_of,
        vec![1, 1, 4],
        "F1 and F2 fill on bar 1, close_all on bar 4"
    );
    assert_eq!(pine["position_size"].as_f64(), Some(0.0), "ends flat");
}

/// Returns the compiled validator of the Terminal's Strategy Report
/// contract, `StrategyReportOutput` in
/// `joseph-terminal/packages/contracts/schemas/strategy-report.schema.json`.
fn report_validator() -> jsonschema::Validator {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../joseph-terminal/packages/contracts/schemas/strategy-report.schema.json"
    );
    let text = std::fs::read_to_string(path).expect("the contract schema is readable");
    let mut schema: Value = serde_json::from_str(&text).expect("the schema is JSON");
    schema["$ref"] = json!("#/$defs/StrategyReportOutput");
    jsonschema::draft202012::options()
        .should_validate_formats(false)
        .build(&schema)
        .expect("the contract schema compiles")
}

/// Checks that a Python and a Rust SDK strategy's Strategy Report (the
/// result's `strategy`, as both Market services return it) matches the
/// contract the Terminal's Strategy Report panel reads, as Pine's does.
#[test]
fn sdk_strategy_reports_match_the_terminal_contract() {
    let (bars, python) = python_case();
    let validator = report_validator();
    let pine = pine_result(&bars);
    for (label, output) in [
        ("python", host_outcome(&bars, python)["strategy"].clone()),
        (
            "rust",
            host_outcome(&bars, rust_record(&bars))["strategy"].clone(),
        ),
        ("pine", pine["strategy"].clone()),
    ] {
        let errors: Vec<String> = validator
            .iter_errors(&output)
            .map(|error| format!("{error} at {}", error.instance_path()))
            .collect();
        assert!(errors.is_empty(), "{label}: {errors:#?}");
        assert!(
            output["report"]["all"]["total_trades"].as_u64() > Some(0),
            "{label}"
        );
        assert_eq!(
            output["report"]["properties"]["props"]["qty_type"], "percent_of_equity",
            "{label}"
        );
    }
    assert_eq!(
        pine["strategy"], pine["pine"]["strategy"],
        "Pine keeps both"
    );
}
