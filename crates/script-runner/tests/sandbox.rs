// SPDX-License-Identifier: MIT
//! The tenant Rust build sandbox: a tenant source becomes a Wasm module
//! the runner loads and runs, under the sandbox's bounds. The builds use
//! the workspace toolchain and the Cargo cache, like the guests tests.

use joseph_script_runner::{
    Limits, Runner,
    guest_build::Toolchain,
    sandbox::{SandboxError, SandboxSettings, build_tenant_guest},
};
use joseph_script_sdk::Role;
use joseph_script_sdk::wire::Bar;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

/// A minimal tenant indicator, as the docs' minimal example: it plots the
/// close minus the close `length` bars ago.
const SOURCE: &str = r#"use joseph_script_sdk::{Context, Declaration, Indicator, Input, Script, ScriptError, export_script};

/// Plots the close minus the close `length` bars ago.
#[derive(Default)]
pub struct Momentum;

impl Script for Momentum {
    fn declaration() -> Declaration {
        Declaration::new("")
            .title("Momentum")
            .input("length", Input::new(2).title("Length").minimum(1.0).maximum(500.0))
    }
}

impl Indicator for Momentum {
    fn on_bar(&mut self, ctx: &mut Context) -> Result<(), ScriptError> {
        let length = ctx.inputs().length("length")?;
        let history = ctx.history();
        let value = (history.len() > length)
            .then(|| history[history.len() - 1].close - history[history.len() - 1 - length].close);
        ctx.plot("Momentum", value)
    }
}

export_script!(indicator: Momentum);
"#;

/// Returns the settings of a test sandbox whose work and target directories
/// live under `root`; the toolchain is the one running the tests.
fn settings(root: &Path) -> SandboxSettings {
    SandboxSettings {
        sdk_dir: Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-sdk"),
        build_dir: root.join("build"),
        target_dir: root.join("target"),
        toolchain: Toolchain::Current,
        timeout: Duration::from_secs(300),
        ..SandboxSettings::default()
    }
}

/// Returns a fresh sandbox root under the system temp directory.
fn root(label: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!(
        "joseph-sandbox-{label}-{}-{:?}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos())
    ));
    std::fs::create_dir_all(&directory).unwrap();
    directory
}

/// Builds the tenant source into a module the runner loads, declares and
/// runs: the manifest carries the declaration, and the run plots a point
/// per bar with the warm-up gaps.
#[test]
fn tenant_source_builds_loads_and_runs() {
    let root = root("run");
    let settings = settings(&root);
    let wasm = build_tenant_guest(&settings, "momentum", SOURCE).expect("the build succeeds");
    // The work directory is single use: gone after the build.
    let left = std::fs::read_dir(root.join("build"))
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(left, 0, "the work directory outlived the build");
    let runner = Runner::new(Limits::default()).expect("the runner starts");
    let module = runner.load(&wasm).expect("the module loads");
    assert_eq!(module.manifest().role, Role::Indicator);
    assert_eq!(module.manifest().declaration.title, "Momentum");
    assert_eq!(module.manifest().declaration.inputs.len(), 1);
    let mut job = joseph_script_runner::Job::new("momentum", 1, "hash", Role::Indicator);
    job.params.insert("length".into(), serde_json::json!(2));
    job.bars = (0..3i64)
        .map(|index| Bar::new(index, 1.0, 2.0, 0.5, 1.5 + index as f64, 10.0))
        .collect();
    let output = runner.run(&module, &job).expect("the job runs");
    let points = &output.result.plots[0].points;
    assert_eq!(points.len(), 3, "one point per bar");
    assert!(points[0].value.is_none() && points[1].value.is_none());
    assert_eq!(
        points[2].value,
        Some(2.0),
        "the window fills at the last bar"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Refuses an oversized source before cargo starts.
#[test]
fn oversized_sources_are_refused() {
    let root = root("size");
    let settings = settings(&root);
    let source = format!("{SOURCE}\n{}", "// padding ".repeat(20_000));
    let error = build_tenant_guest(&settings, "momentum", &source).unwrap_err();
    assert!(
        matches!(error, SandboxError::SourceTooLarge { .. }),
        "{error}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Kills a build that runs past its wall-clock limit.
#[test]
fn slow_builds_are_killed() {
    let root = root("timeout");
    let mut settings = settings(&root);
    settings.timeout = Duration::from_millis(1);
    let error = build_tenant_guest(&settings, "momentum", SOURCE).unwrap_err();
    assert!(matches!(error, SandboxError::Timeout { .. }), "{error}");
    let _ = std::fs::remove_dir_all(&root);
}

/// Reports a tenant source that does not compile with the compiler log.
#[test]
fn broken_sources_report_the_compiler() {
    let root = root("broken");
    let settings = settings(&root);
    let error = build_tenant_guest(&settings, "broken", "fn main() { syntax error")
        .expect_err("the build fails");
    let SandboxError::Build(joseph_script_runner::guest_build::BuildError::Failed { log, .. }) =
        error
    else {
        panic!("a compile failure, got {error:?}");
    };
    assert!(log.contains("error"), "the compiler log: {log}");
    let _ = std::fs::remove_dir_all(&root);
}

/// Refuses a sandbox whose SDK directory does not exist.
#[test]
fn missing_sdks_are_refused() {
    let root = root("sdk");
    let mut settings = settings(&root);
    settings.sdk_dir = root.join("no-such-sdk");
    let error = build_tenant_guest(&settings, "momentum", SOURCE).unwrap_err();
    assert!(matches!(error, SandboxError::Build(_)), "{error}");
    let _ = std::fs::remove_dir_all(&root);
}

/// Builds the same source twice into identical modules: the pinned release
/// profile and the offline build are deterministic on one machine.
#[test]
fn builds_are_deterministic() {
    let root = root("determinism");
    let settings = settings(&root);
    let wasm = build_tenant_guest(&settings, "momentum", SOURCE).expect("the build succeeds");
    let again = build_tenant_guest(&settings, "momentum", SOURCE).expect("the rebuild succeeds");
    assert_eq!(
        &wasm, &again,
        "the same source builds the same module on one machine"
    );
    let _ = std::fs::remove_dir_all(&root);
}
