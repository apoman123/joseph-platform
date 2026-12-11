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
use joseph_script_sdk::wire::Bar;
use serde_json::{Value, json};
use std::path::Path;

/// Directory of the parity fixtures.
fn parity_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/parity")
}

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
    let run = HostRun {
        settings: RunSettings::from_request(&RunRequest {
            instrument: instrument(),
            initial_equity: Some(10_000.0),
            commission_bps: Some(0.0),
            slippage_bps: Some(0.0),
            ..RunRequest::default()
        }),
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
    };
    let verified = verify_run(&run).unwrap_or_else(|error| panic!("the record verifies: {error}"));
    json!({"strategy": verified.report, "summary": verified.summary})
}

/// Runs the Rust guest on `bars` and returns its order record.
fn rust_record(bars: &[Bar]) -> Backtest {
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

/// Returns `report` without its Properties tab, which names the language's
/// own symbol, timeframe and inputs.
fn without_properties(report: &Value) -> Value {
    let mut report = report.clone();
    if let Some(object) = report.as_object_mut() {
        object.remove("properties");
    }
    report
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
