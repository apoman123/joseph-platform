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
