// SPDX-License-Identifier: MIT
//! Builds the example guests and runs them in the Wasm runner.
//!
//! The guests in `crates/script-sdk/guests` are compiled once per test binary
//! with the build helper (offline, locked, for `wasm32-unknown-unknown`).
//! The tests check the built-in EMA against `joseph_indicators::run_batch`,
//! every resource limit, the job and module checks, and the language
//! matrix: each Rust guest against its Python twin, whose outputs
//! `tests/parity/generate.py` recorded from the Python runner's worker.

use joseph_indicators::{Context as StudyContext, Value as StudyValue, by_id, run_batch};
use joseph_script_runner::guest_build::{GuestBuild, Toolchain, build_guests};
use joseph_script_runner::{GuestModule, Job, JobOutput, Language, Limits, RunError, Runner};
use joseph_script_sdk::backtest::RunSettings;
use joseph_script_sdk::wire::{Bar, RunResult, Simulation};
use joseph_script_sdk::{ABI_VERSION, Decision, ErrorKind, Role, SDK_VERSION};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// The Python side of the language matrix, written by `generate.py`.
#[derive(Deserialize)]
struct Fixture {
    /// Bar series by name.
    series: BTreeMap<String, Vec<Bar>>,
    /// One case per script configuration.
    cases: Vec<Case>,
}

/// One language-matrix case.
#[derive(Deserialize)]
struct Case {
    /// Case name.
    name: String,
    /// Role of both scripts.
    role: Role,
    /// File name of the Python twin.
    script: String,
    /// Library name of the Rust guest.
    guest: String,
    /// Inputs given to both scripts.
    params: Map<String, Value>,
    /// Additional series by request alias: which named series the case
    /// feeds to the scripts' `ctx.request` reads.
    #[serde(default)]
    extra: BTreeMap<String, String>,
    /// Simulated account settings.
    #[serde(default)]
    simulation: Simulation,
    /// Strategies: broker settings of the run, when the case gives them.
    #[serde(default)]
    strategy_settings: Option<RunSettings>,
    /// SHA-256 of the Python twin the outputs came from.
    script_sha256: String,
    /// The Python twin's class declaration, as JSON.
    declaration: Value,
    /// Python outputs by series name.
    expected: BTreeMap<String, RunResult>,
}

/// Returns the built guest modules by library name, building them once.
fn guests() -> &'static BTreeMap<String, Vec<u8>> {
    static GUESTS: OnceLock<BTreeMap<String, Vec<u8>>> = OnceLock::new();
    GUESTS.get_or_init(|| {
        let manifest =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-sdk/guests/Cargo.toml");
        let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("script-guests");
        let request = GuestBuild::new(manifest, target).toolchain(Toolchain::Current);
        let artifacts = build_guests(&request)
            .unwrap_or_else(|error| panic!("building the guests failed: {error}"));
        artifacts
            .into_iter()
            .map(|artifact| {
                let bytes = std::fs::read(&artifact.path).expect("a built module is readable");
                (artifact.name, bytes)
            })
            .collect()
    })
}

/// Returns the Python-side fixture.
fn fixture() -> &'static Fixture {
    static FIXTURE: OnceLock<Fixture> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let text = include_str!("parity/expected.json");
        serde_json::from_str(text).expect("expected.json matches the fixture shape")
    })
}

/// Returns the runner shared by the tests, with default limits.
fn runner() -> &'static Runner {
    static RUNNER: OnceLock<Runner> = OnceLock::new();
    RUNNER.get_or_init(|| Runner::new(Limits::default()).expect("engine starts"))
}

/// Returns guest `name` compiled by the shared runner; each guest is
/// compiled once per test binary.
fn load(name: &str) -> GuestModule {
    static MODULES: OnceLock<BTreeMap<String, GuestModule>> = OnceLock::new();
    let modules = MODULES.get_or_init(|| {
        guests()
            .iter()
            .map(|(name, bytes)| {
                let module = runner()
                    .load(bytes)
                    .unwrap_or_else(|error| panic!("guest `{name}` does not load: {error}"));
                (name.clone(), module)
            })
            .collect()
    });
    modules
        .get(name)
        .unwrap_or_else(|| panic!("guest `{name}` was not built"))
        .clone()
}

/// Returns a job for `role` over `bars` with `params`.
fn job(role: Role, bars: &[Bar], params: &[(&str, Value)]) -> Job {
    let mut job = Job::new("test-script", 1, "sha256:test", role).with_bars(bars.to_vec());
    job.instrument_id = "parity:spot:main".to_owned();
    job.timeframe = "1h".to_owned();
    for (name, value) in params {
        job = job.with_param(*name, value.clone());
    }
    job
}

/// Returns the fixture's main bar series.
fn main_bars() -> &'static [Bar] {
    &fixture().series["main"]
}

/// Runs the limits probe in `mode` over `bars` under `limits`.
fn probe(limits: Limits, mode: &str, bars: &[Bar]) -> Result<JobOutput, RunError> {
    let module = load("guest_limits_probe");
    runner().run_with_limits(
        &module,
        &job(Role::Indicator, bars, &[("mode", mode.into())]),
        limits,
    )
}

/// Returns whether `left` and `right` agree to a relative 1e-9.
fn close_to(left: f64, right: f64) -> bool {
    left == right || (left - right).abs() <= 1e-9 * left.abs().max(right.abs()).max(1.0)
}

/// Returns the visual objects of `result` as comparable records.
fn visual_records(result: &RunResult) -> Vec<(&str, &str, &Value)> {
    result
        .visuals
        .iter()
        .map(|visual| (visual.id.as_str(), visual.kind.as_str(), &visual.data))
        .collect()
}

/// Returns the per-bar visual objects of `result` as comparable records.
fn bar_visual_records(result: &RunResult) -> Vec<(&str, &str, &Value)> {
    result
        .bar_visuals
        .iter()
        .map(|visual| (visual.id.as_str(), visual.kind.as_str(), &visual.data))
        .collect()
}

/// Asserts that optional numbers `left` and `right` agree, naming `what`.
fn assert_option_close(left: Option<f64>, right: Option<f64>, what: &str) {
    match (left, right) {
        (Some(left), Some(right)) => assert!(close_to(left, right), "{what}: {left} != {right}"),
        (left, right) => assert_eq!(left, right, "{what}"),
    }
}

/// Asserts that the Rust `actual` equals the Python `expected` of `label`.
fn assert_same_outputs(label: &str, actual: &RunResult, expected: &RunResult) {
    let names = |result: &RunResult| {
        result
            .plots
            .iter()
            .map(|plot| plot.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(actual), names(expected), "{label}: plot names");
    for (rust, python) in actual.plots.iter().zip(&expected.plots) {
        assert_eq!(
            rust.points.len(),
            python.points.len(),
            "{label}: {} points",
            rust.name
        );
        for (left, right) in rust.points.iter().zip(&python.points) {
            let what = format!("{label}: {} at {}", rust.name, left.time_ms);
            assert_eq!(
                (left.time_ms, &left.color),
                (right.time_ms, &right.color),
                "{what}"
            );
            assert_option_close(left.value, right.value, &what);
        }
    }
    assert_eq!(
        actual.plot_styles, expected.plot_styles,
        "{label}: plot styles"
    );
    assert_eq!(actual.alerts, expected.alerts, "{label}: alerts");
    assert_eq!(
        visual_records(actual),
        visual_records(expected),
        "{label}: visual objects"
    );
    assert_eq!(
        bar_visual_records(actual),
        bar_visual_records(expected),
        "{label}: per-bar visuals"
    );
    assert_eq!(
        actual.orders.len(),
        expected.orders.len(),
        "{label}: order count"
    );
    for (left, right) in actual.orders.iter().zip(&expected.orders) {
        let what = format!("{label}: order at {}", left.time_ms);
        assert_eq!(
            (
                left.time_ms,
                left.action,
                &left.comment,
                left.status,
                left.fill_time_ms
            ),
            (
                right.time_ms,
                right.action,
                &right.comment,
                right.status,
                right.fill_time_ms
            ),
            "{what}"
        );
        assert!(
            close_to(left.reference, right.reference),
            "{what}: reference"
        );
        assert!(close_to(left.quantity, right.quantity), "{what}: quantity");
        assert_option_close(left.stop, right.stop, &format!("{what}: stop"));
        assert_option_close(left.target, right.target, &format!("{what}: target"));
    }
    assert_eq!(
        actual.fills.len(),
        expected.fills.len(),
        "{label}: fill count"
    );
    for (left, right) in actual.fills.iter().zip(&expected.fills) {
        let what = format!("{label}: fill at {}", left.time_ms);
        assert_eq!(
            (left.time_ms, left.side, left.effect),
            (right.time_ms, right.side, right.effect),
            "{what}"
        );
        for (rust, python) in [
            (left.quantity, right.quantity),
            (left.price, right.price),
            (left.fee, right.fee),
        ] {
            assert!(close_to(rust, python), "{what}: {rust} != {python}");
        }
    }
    assert!(
        close_to(actual.position_size, expected.position_size),
        "{label}: position"
    );
    assert_eq!(
        actual.equity_curve.len(),
        expected.equity_curve.len(),
        "{label}: equity curve"
    );
    for (left, right) in actual.equity_curve.iter().zip(&expected.equity_curve) {
        assert_eq!(left.time_ms, right.time_ms, "{label}: equity time");
        assert!(
            close_to(left.value, right.value),
            "{label}: equity at {}",
            left.time_ms
        );
    }
    assert_eq!(actual.matched, expected.matched, "{label}: matched");
    assert_same_backtests(label, actual, expected);
}

/// Asserts that a strategy's broker records agree: the same declared
/// properties and orders on every bar, the same fills and the same
/// protective levels.
fn assert_same_backtests(label: &str, actual: &RunResult, expected: &RunResult) {
    let (rust, python) = match (&actual.backtest, &expected.backtest) {
        (Some(rust), Some(python)) => (rust, python),
        (rust, python) => {
            assert_eq!(rust.is_some(), python.is_some(), "{label}: broker record");
            return;
        }
    };
    assert_eq!(
        rust.declared, python.declared,
        "{label}: declared properties"
    );
    assert_eq!(rust.tape, python.tape, "{label}: orders");
    assert_eq!(rust.fills.len(), python.fills.len(), "{label}: fill count");
    for (left, right) in rust.fills.iter().zip(&python.fills) {
        let what = format!("{label}: fill on bar {}", left.bar);
        assert_eq!(
            (
                left.bar,
                left.time_ms,
                &left.id,
                left.exit,
                left.kind,
                left.leg
            ),
            (
                right.bar,
                right.time_ms,
                &right.id,
                right.exit,
                right.kind,
                right.leg
            ),
            "{what}"
        );
        for (rust, python) in [
            (left.price, right.price),
            (left.qty, right.qty),
            (left.commission, right.commission),
        ] {
            assert!(close_to(rust, python), "{what}: {rust} != {python}");
        }
    }
    assert_eq!(
        rust.protections.len(),
        python.protections.len(),
        "{label}: protective levels"
    );
    for (left, right) in rust.protections.iter().zip(&python.protections) {
        let what = format!("{label}: levels on bar {}", left.bar);
        assert_eq!((left.bar, &left.id), (right.bar, &right.id), "{what}");
        assert_option_close(left.stop, right.stop, &what);
        assert_option_close(left.target, right.target, &what);
    }
}

/// Checks that the Rust EMA guest equals `joseph_indicators::run_batch`
/// bit for bit, for two lengths and sources.
#[test]
fn ema_guest_matches_the_builtin_batch() {
    let runner = runner();
    let module = load("guest_indicator_ema");
    let bars = main_bars();
    let study_bars: Vec<_> = bars.iter().map(Bar::to_indicator_bar).collect();
    let builtin = by_id("ema").expect("ema is registered");
    for (length, source) in [(9_i64, "close"), (21, "hl2"), (1, "ohlc4")] {
        let output = runner
            .run(
                &module,
                &job(
                    Role::Indicator,
                    bars,
                    &[("length", length.into()), ("source", source.into())],
                ),
            )
            .expect("the EMA guest runs");
        let batch = run_batch(
            builtin,
            &[
                ("length", StudyValue::Int(length)),
                ("source", StudyValue::Text(source.into())),
            ],
            &StudyContext::default(),
            &study_bars,
        )
        .expect("the batch runs");
        let plot = output.result.plot("EMA").expect("the guest plots EMA");
        assert_eq!(plot.points.len(), batch.plots[0].len());
        for (point, expected) in plot.points.iter().zip(&batch.plots[0]) {
            match point.value {
                Some(value) => assert_eq!(
                    value.to_bits(),
                    expected.to_bits(),
                    "length {length} {source}"
                ),
                None => assert!(
                    expected.is_nan(),
                    "length {length} {source}: gap where batch has {expected}"
                ),
            }
        }
        assert_eq!(output.result.plot_styles["EMA"].color, "#2962ff");
        assert!(output.provenance.fuel_used > 0);
    }
}

/// Checks the manifests of the four role guests.
#[test]
fn guests_describe_their_role_and_inputs() {
    for (guest, role, id, inputs) in [
        (
            "guest_indicator_ema",
            Role::Indicator,
            "rust_ema",
            vec!["length", "source", "color"],
        ),
        (
            "guest_indicator_visuals",
            Role::Indicator,
            "rust_visuals",
            vec![],
        ),
        (
            "guest_alert_cross",
            Role::Alert,
            "rust_sma_cross_alert",
            vec!["length"],
        ),
        (
            "guest_strategy_cross",
            Role::Strategy,
            "rust_sma_cross_strategy",
            vec!["fast", "slow", "quantity", "stop_pct"],
        ),
        (
            "guest_strategy_orders",
            Role::Strategy,
            "rust_orders_strategy",
            vec!["fast", "slow"],
        ),
        (
            "guest_strategy_htf",
            Role::Strategy,
            "rust_htf_filter_strategy",
            vec![],
        ),
        (
            "guest_strategy_readers",
            Role::Strategy,
            "rust_readers_strategy",
            vec![],
        ),
        (
            "guest_filter_trend",
            Role::Filter,
            "rust_above_average",
            vec!["length", "min_gap_pct"],
        ),
    ] {
        let module = load(guest);
        let manifest = module.manifest();
        assert_eq!(
            (manifest.role, manifest.abi),
            (role, ABI_VERSION),
            "{guest}"
        );
        assert_eq!(manifest.sdk_version, SDK_VERSION);
        assert_eq!(manifest.declaration.id, id);
        let names: Vec<_> = manifest
            .declaration
            .inputs
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(names, inputs, "{guest}");
        let declared = &manifest.declaration.properties;
        assert_eq!(
            declared.is_empty(),
            guest != "guest_strategy_orders",
            "{guest}: strategy properties"
        );
        assert!(module.digest().starts_with("sha256:") && module.digest().len() == 71);
    }
}

/// Checks every role's Rust guest against its Python twin on the same bars.
#[test]
fn rust_and_python_scripts_agree_for_every_role() {
    let runner = runner();
    let fixture = fixture();
    let mut roles = Vec::new();
    for case in &fixture.cases {
        let source = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/parity")
                .join(&case.script),
        )
        .expect("the Python twin exists");
        let digest: String = Sha256::digest(&source)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(
            digest, case.script_sha256,
            "{} changed; regenerate expected.json with tests/parity/generate.py",
            case.script
        );
        let module = load(&case.guest);
        for (series, expected) in &case.expected {
            let label = format!("{}/{series}", case.name);
            let mut job = Job::new(&case.name, 1, "sha256:parity", case.role)
                .with_bars(fixture.series[series].clone());
            job.params = case.params.clone();
            job.simulation = case.simulation;
            job.strategy_settings.clone_from(&case.strategy_settings);
            job.instrument_id = format!("parity:spot:{series}");
            job.timeframe = "1h".to_owned();
            for (alias, extra) in &case.extra {
                job.extra_series
                    .insert(alias.clone(), fixture.series[extra].clone());
            }
            let output = runner
                .run(&module, &job)
                .unwrap_or_else(|error| panic!("{label}: {error}"));
            if case.role == Role::Filter {
                assert_eq!(output.result.decision(), expected.decision(), "{label}");
            } else {
                assert_same_outputs(&label, &output.result, expected);
            }
        }
        roles.push(case.role);
    }
    for role in Role::ALL {
        assert!(roles.contains(&role), "the matrix covers {role}");
    }
    let filter = &fixture
        .cases
        .iter()
        .find(|case| case.role == Role::Filter)
        .expect("a filter case")
        .expected;
    let decisions: Vec<_> = filter.values().filter_map(RunResult::decision).collect();
    assert!(decisions.contains(&Decision::Match) && decisions.contains(&Decision::NoMatch));
    assert!(
        decisions
            .iter()
            .any(|decision| matches!(decision, Decision::Unavailable(_)))
    );
}

/// Checks that an infinite loop stops on its fuel budget.
#[test]
fn infinite_loops_exhaust_their_fuel() {
    let limits = Limits {
        fuel: 50_000_000,
        timeout: Duration::from_secs(60),
        ..Limits::default()
    };
    let error = probe(limits, "spin", &main_bars()[..3]).expect_err("the loop never ends");
    assert!(
        matches!(error, RunError::FuelExhausted { fuel: 50_000_000 }),
        "{error}"
    );
    assert!(error.is_limit());
}

/// Checks that an infinite loop with unlimited fuel stops at the
/// wall-clock limit.
#[test]
fn infinite_loops_time_out() {
    let limits = Limits {
        fuel: u64::MAX,
        timeout: Duration::from_millis(300),
        ..Limits::default()
    };
    load("guest_limits_probe");
    let started = Instant::now();
    let error = probe(limits, "spin", &main_bars()[..3]).expect_err("the loop never ends");
    assert!(matches!(error, RunError::Timeout { .. }), "{error}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the timeout fired late: {:?}",
        started.elapsed()
    );
}

/// Checks that unbounded allocation stops at the memory limit.
#[test]
fn memory_blow_ups_hit_the_memory_limit() {
    let limits = Limits {
        memory_bytes: 32 << 20,
        ..Limits::default()
    };
    let error = probe(limits, "hog", &main_bars()[..3]).expect_err("allocation never ends");
    assert!(
        matches!(error, RunError::MemoryLimit { limit } if limit == 32 << 20),
        "{error}"
    );
}

/// Checks that a reply above the output limit is refused.
#[test]
fn huge_outputs_hit_the_output_limit() {
    let limits = Limits {
        output_bytes: 256 << 10,
        ..Limits::default()
    };
    let error = probe(limits, "flood", main_bars()).expect_err("the reply is too large");
    assert!(
        matches!(error, RunError::OutputLimit { limit, size } if limit == 256 << 10 && size > limit),
        "{error}"
    );
    let fits = probe(Limits::default(), "flood", &main_bars()[..2]).expect("a small flood fits");
    assert_eq!(fits.result.plots.len(), joseph_script_sdk::MAX_PLOTS);
}

/// Checks that a guest panic comes back with its message.
#[test]
fn panics_come_back_with_their_message() {
    let error = probe(Limits::default(), "panic", &main_bars()[..2]).expect_err("the guest panics");
    match error {
        RunError::GuestPanic(message) => assert!(
            message.contains("probe panic requested on bar"),
            "{message}"
        ),
        other => panic!("expected a panic, got {other}"),
    }
}

/// Checks that jobs not matching the module, and invalid inputs, are
/// refused with typed errors.
#[test]
fn mismatched_jobs_and_bad_inputs_are_refused() {
    let runner = runner();
    let module = load("guest_filter_trend");
    let bars = &main_bars()[..30];
    let base = job(Role::Filter, bars, &[]);
    let mut wrong_role = base.clone();
    wrong_role.role = Role::Indicator;
    assert!(matches!(
        runner.run(&module, &wrong_role),
        Err(RunError::RoleMismatch {
            job: Role::Indicator,
            module: Role::Filter
        })
    ));
    let mut python = base.clone();
    python.language = Language::Python;
    assert!(matches!(
        runner.run(&module, &python),
        Err(RunError::UnsupportedLanguage { language: "python" })
    ));
    let mut old_sdk = base.clone();
    old_sdk.sdk_version = "0.0.0".to_owned();
    assert!(matches!(
        runner.run(&module, &old_sdk),
        Err(RunError::SdkMismatch { .. })
    ));
    let mut new_abi = base.clone();
    new_abi.abi_version = ABI_VERSION + 1;
    assert!(matches!(
        runner.run(&module, &new_abi),
        Err(RunError::AbiMismatch {
            subject: "the job",
            ..
        })
    ));
    let bad_input = base.clone().with_param("length", 0);
    match runner.run(&module, &bad_input) {
        Err(RunError::Script { kind, message }) => {
            assert_eq!(kind, ErrorKind::InvalidInput);
            assert!(message.contains("length"), "{message}");
        }
        other => panic!("expected an input error, got {other:?}"),
    }
    let small = Limits {
        input_bytes: 1_000,
        ..Limits::default()
    };
    assert!(matches!(
        runner.run_with_limits(&module, &base, small),
        Err(RunError::InputTooLarge { limit: 1_000, .. })
    ));
}

/// Checks that the same job gives the same output and fuel twice, and that
/// the provenance echoes the job identity.
#[test]
fn runs_are_deterministic_and_carry_provenance() {
    let runner = runner();
    let module = load("guest_strategy_cross");
    let job = job(Role::Strategy, main_bars(), &[]);
    let first = runner.run(&module, &job).expect("runs");
    let second = runner.run(&module, &job).expect("runs again");
    assert_eq!(first, second);
    let provenance = &first.provenance;
    assert_eq!(
        (
            provenance.script_id.as_str(),
            provenance.version,
            provenance.source_hash.as_str()
        ),
        ("test-script", 1, "sha256:test")
    );
    assert_eq!(
        (provenance.role, provenance.language),
        (Role::Strategy, Language::Rust)
    );
    assert_eq!(provenance.module_digest, module.digest());
}

/// Returns a module that imports WASI's `fd_write` and exports nothing.
fn module_with_wasi_import() -> Vec<u8> {
    let mut bytes = b"\0asm\x01\0\0\0".to_vec();
    bytes.extend([0x01, 0x04, 0x01, 0x60, 0x00, 0x00]);
    let mut import = vec![0x01];
    for name in ["wasi_snapshot_preview1", "fd_write"] {
        import.push(name.len() as u8);
        import.extend(name.as_bytes());
    }
    import.extend([0x00, 0x00]);
    bytes.push(0x02);
    bytes.push(import.len() as u8);
    bytes.extend(import);
    bytes
}

/// Checks that modules with imports or without the ABI exports are refused.
#[test]
fn modules_with_imports_or_without_exports_are_refused() {
    let runner = runner();
    match runner.load(&module_with_wasi_import()) {
        Err(RunError::ForbiddenImport { module, name }) => {
            assert_eq!(
                (module.as_str(), name.as_str()),
                ("wasi_snapshot_preview1", "fd_write")
            );
        }
        other => panic!("expected a forbidden import, got {:?}", other.err()),
    }
    assert!(matches!(
        runner.load(b"\0asm\x01\x00\x00\x00"),
        Err(RunError::MissingExport("memory"))
    ));
}

/// Normalizes one declared input spec for comparison: the three languages
/// report unset fields differently (Python `null`, Pine's key absent), so
/// keys carrying no information are dropped, `default` kept even when
/// empty.
fn canonical_spec(spec: &Value) -> BTreeMap<String, Value> {
    let object = spec.as_object().expect("an input spec is an object");
    let mut out = BTreeMap::new();
    for (key, value) in object {
        let informative = match value {
            Value::Null => false,
            Value::String(text) => !text.is_empty(),
            Value::Bool(flag) => *flag,
            Value::Array(items) => !items.is_empty(),
            _ => true,
        };
        if key == "default" || informative {
            out.insert(key.clone(), value.clone());
        }
    }
    out
}

/// Returns the Pine twin's declared input specs, keyed by input id.
fn pine_input_specs(source: &str) -> BTreeMap<String, Value> {
    let request = serde_json::to_string(&json!({
        "source": source,
        "script_id": "indicator-inputs",
        "kind": "indicator",
    }))
    .expect("the compile request is JSON");
    let report: Value = serde_json::from_str(&joseph_pine_host::compile_json(&request))
        .expect("the Pine report is JSON");
    assert!(
        report["valid"].as_bool().unwrap_or(false),
        "the Pine twin compiles: {}",
        report["message"]
    );
    let mut specs = BTreeMap::new();
    for pair in report["declaration"]["inputs"]
        .as_array()
        .expect("the Pine declaration lists its inputs")
    {
        let id = pair[0].as_str().expect("an input id").to_owned();
        specs.insert(id, pair[1].clone());
    }
    specs
}

/// Checks the `indicator-inputs` case declares the same input surface in
/// all three languages: the Python twin in `expected.json`, the Rust
/// guest's manifest, and the Pine twin compiled by `joseph-pine-host`.
#[test]
fn declared_inputs_agree_across_languages() {
    let case = fixture()
        .cases
        .iter()
        .find(|case| case.name == "indicator-inputs")
        .expect("expected.json has the indicator-inputs case; run generate.py");
    let python: BTreeMap<String, Value> = case
        .declaration
        .get("inputs")
        .and_then(Value::as_object)
        .expect("the Python twin declared inputs")
        .iter()
        .map(|(name, spec)| (name.clone(), spec.clone()))
        .collect();
    assert!(!python.is_empty(), "the case declares inputs");
    let module = load(&case.guest);
    let manifest = module.manifest();
    let rust: BTreeMap<String, Value> = manifest
        .declaration
        .inputs
        .iter()
        .map(|(name, input)| {
            (
                name.clone(),
                serde_json::to_value(input).expect("an input serializes"),
            )
        })
        .collect();
    let source = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/parity/indicator_inputs.pine"),
    )
    .expect("the Pine twin exists");
    let pine = pine_input_specs(&source);
    for (name, spec) in &python {
        let canonical = canonical_spec(spec);
        assert_eq!(
            &canonical,
            &canonical_spec(
                rust.get(name)
                    .unwrap_or_else(|| panic!("the Rust guest lacks `{name}`"))
            ),
            "the Rust twin disagrees on `{name}`"
        );
        assert_eq!(
            &canonical,
            &canonical_spec(
                pine.get(name)
                    .unwrap_or_else(|| panic!("the Pine twin lacks `{name}`"))
            ),
            "the Pine twin disagrees on `{name}`"
        );
    }
    assert_eq!(python.len(), rust.len(), "the same number of inputs");
    assert_eq!(python.len(), pine.len(), "the same number of inputs");
}
