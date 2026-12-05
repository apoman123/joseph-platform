// SPDX-License-Identifier: AGPL-3.0-only
//! Local agent bridge tests with fake `claude` and `codex` binaries.
#![cfg(unix)]

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use joseph_terminal_desktop::agent::{AgentBridge, AgentError, AgentKind, AgentSettings};

/// A fake agent that echoes its arguments, its stdin and its environment.
const FAKE_AGENT: &str = "#!/bin/sh\necho \"args:$*\"\nprintf 'prompt:'\ncat\necho\necho \"cwd:$(pwd)\"\nenv | sort | sed 's/^/env:/'\n";

/// A fake agent that never finishes.
const SLOW_AGENT: &str = "#!/bin/sh\nexec sleep 30\n";

/// Serializes the tests in this file.
///
/// Each test writes a script and then runs it. A process forked by a
/// parallel test while a script is still open for writing keeps that
/// descriptor until it calls `exec`, and running the script then fails with
/// `ETXTBSY`.
static SCRIPTS: Mutex<()> = Mutex::new(());

/// Takes the [`SCRIPTS`] lock, ignoring a panic in another test.
fn serial() -> MutexGuard<'static, ()> {
    SCRIPTS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Writes an executable script named `name` with `body` into `dir`.
fn install(dir: &Path, name: &str, body: &str) {
    let path = dir.join(name);
    fs::write(&path, body).expect("writes");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
}

/// Returns a parent environment holding `bin` on `PATH` and secrets that
/// must not reach the agent.
fn parent_env(bin: &Path) -> Vec<(OsString, OsString)> {
    let path = format!("{}:/usr/bin:/bin", bin.display());
    [
        ("PATH", path.as_str()),
        ("HOME", "/home/trader"),
        ("LANG", "en_US.UTF-8"),
        ("JOSEPH_MARKET_TOKEN", "market-secret"),
        ("JOSEPH_EXECUTION_TOKEN", "execution-secret"),
        ("ANTHROPIC_API_KEY", "provider-secret"),
        ("OPENAI_API_KEY", "provider-secret-2"),
        ("AWS_SECRET_ACCESS_KEY", "cloud-secret"),
    ]
    .into_iter()
    .map(|(k, v)| (OsString::from(k), OsString::from(v)))
    .collect()
}

/// Checks that Claude Code gets `-p`, the prompt on stdin, the chosen
/// folder and no credentials.
#[test]
fn claude_code_runs_with_a_clean_environment() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "claude", FAKE_AGENT);
    let work = tempfile::tempdir().expect("temp dir");
    let bridge = AgentBridge::new(AgentSettings {
        enabled: true,
        kind: AgentKind::ClaudeCode,
        ..AgentSettings::default()
    });
    let output = bridge
        .run("Summarize BTC 1h", work.path(), &parent_env(bin.path()))
        .expect("runs");
    assert_eq!(output.exit_code, Some(0));
    assert!(output.stdout.contains("args:-p --output-format text"));
    assert!(output.stdout.contains("prompt:Summarize BTC 1h"));
    let cwd = work.path().canonicalize().expect("canonical");
    assert!(output.stdout.contains(&format!("cwd:{}", cwd.display())));
    assert!(output.stdout.contains("env:HOME=/home/trader"));
    for secret in ["secret", "TOKEN", "API_KEY", "AWS_"] {
        assert!(
            !output.stdout.contains(secret),
            "leaked {secret}: {}",
            output.stdout
        );
    }
    assert!(
        !output.stdout.contains("Summarize BTC 1h\nargs"),
        "prompt not in argv"
    );
}

/// Checks that Codex runs as `codex exec -`, from an explicit path.
#[test]
fn codex_runs_from_an_explicit_path() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "my-codex", FAKE_AGENT);
    let work = tempfile::tempdir().expect("temp dir");
    let bridge = AgentBridge::new(AgentSettings {
        enabled: true,
        kind: AgentKind::Codex,
        binary: Some(bin.path().join("my-codex")),
        ..AgentSettings::default()
    });
    let output = bridge
        .run("hi", work.path(), &parent_env(Path::new("/nonexistent")))
        .expect("runs");
    assert!(output.stdout.contains("args:exec -"));
    assert!(output.stdout.contains("prompt:hi"));
}

/// Checks that the bridge stays off until enabled, even with the CLI
/// installed.
#[test]
fn installed_cli_is_not_run_while_disabled() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "claude", FAKE_AGENT);
    let bridge = AgentBridge::new(AgentSettings::default());
    let result = bridge.run("hi", bin.path(), &parent_env(bin.path()));
    assert!(matches!(result, Err(AgentError::Disabled)));
}

/// Checks that a run past its deadline is stopped.
#[test]
fn slow_agent_times_out() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "claude", SLOW_AGENT);
    let bridge = AgentBridge::new(AgentSettings {
        enabled: true,
        timeout_secs: 1,
        ..AgentSettings::default()
    });
    let result = bridge.run("hi", bin.path(), &parent_env(bin.path()));
    assert!(matches!(result, Err(AgentError::TimedOut(_))), "{result:?}");
}
