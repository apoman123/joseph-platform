// SPDX-License-Identifier: MIT
//! Local agent bridge tests with fake `claude` and `codex` binaries: shell
//! scripts on Unix, batch files on Windows.

use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use joseph_terminal_desktop::agent::{AgentBridge, AgentError, AgentKind, AgentSettings};

/// A fake agent that echoes its arguments, its stdin and its environment.
#[cfg(unix)]
const FAKE_AGENT: &str = "#!/bin/sh\necho \"args:$*\"\nprintf 'prompt:'\ncat\necho\necho \"cwd:$(pwd)\"\nenv | sort | sed 's/^/env:/'\n";

/// A fake agent that echoes its arguments, its stdin and its environment.
#[cfg(windows)]
const FAKE_AGENT: &str = "@echo off\r\necho args:%*\r\n<nul set /p \"=prompt:\"\r\nfindstr \"^\"\r\necho.\r\necho cwd:%CD%\r\nfor /f \"delims=\" %%v in ('set') do echo env:%%v\r\n";

/// A fake agent that never finishes.
#[cfg(unix)]
const SLOW_AGENT: &str = "#!/bin/sh\nexec sleep 30\n";

/// A fake agent that never finishes.
#[cfg(windows)]
const SLOW_AGENT: &str = "@echo off\r\nping -n 30 127.0.0.1 >nul\r\n";

/// The file name extension a script needs to run: none on Unix, `.cmd` on
/// Windows.
const SCRIPT_EXTENSION: &str = if cfg!(windows) { ".cmd" } else { "" };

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

/// Writes an executable script named `name` (plus [`SCRIPT_EXTENSION`])
/// with `body` into `dir` and returns its path.
fn install(dir: &Path, name: &str, body: &str) -> std::path::PathBuf {
    let path = dir.join(format!("{name}{SCRIPT_EXTENSION}"));
    fs::write(&path, body).expect("writes");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    path
}

/// Returns a parent environment holding `bin` on `PATH`, Joseph's own
/// secrets (which must never reach an agent), each CLI's sign-in and
/// account folder, and proxy settings.
fn parent_env(bin: &Path) -> Vec<(OsString, OsString)> {
    let mut dirs = vec![bin.to_path_buf()];
    let mut platform = Vec::new();
    if cfg!(windows) {
        // The batch files need cmd.exe's tools; Windows spells it `Path`.
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        dirs.push(Path::new(&root).join("System32"));
        platform.push((OsString::from("SystemRoot"), root));
    } else {
        dirs.extend(["/usr/bin".into(), "/bin".into()]);
    }
    let path = std::env::join_paths(dirs).expect("joins PATH");
    let path_name = if cfg!(windows) { "Path" } else { "PATH" };
    platform.push((OsString::from(path_name), path));
    [
        ("HOME", "/home/trader"),
        ("LANG", "en_US.UTF-8"),
        ("JOSEPH_MARKET_TOKEN", "market-secret"),
        ("JOSEPH_EXECUTION_TOKEN", "execution-secret"),
        ("GITHUB_TOKEN", "unrelated-secret"),
        ("ANTHROPIC_API_KEY", "anthropic-sign-in"),
        ("CLAUDE_CODE_USE_BEDROCK", "1"),
        ("AWS_SECRET_ACCESS_KEY", "bedrock-sign-in"),
        ("CLAUDE_CONFIG_DIR", "/home/trader/.claude-work"),
        ("OPENAI_API_KEY", "openai-sign-in"),
        ("CODEX_HOME", "/home/trader/.codex-work"),
        ("HTTPS_PROXY", "http://proxy.internal:3128"),
    ]
    .into_iter()
    .map(|(k, v)| (OsString::from(k), OsString::from(v)))
    .chain(platform)
    .collect()
}

/// Checks that Claude Code gets `-p`, the prompt on stdin, the chosen
/// folder, its own sign-in, account folder and proxy, and no Joseph or
/// Codex credentials.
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
    // The folder's own name, as Windows may report the temp folder by its
    // short (8.3) path and macOS through the `/private` link.
    let folder = work.path().file_name().expect("name").to_string_lossy();
    let cwd_line = output
        .stdout
        .lines()
        .find(|line| line.starts_with("cwd:"))
        .expect("cwd line");
    assert!(cwd_line.trim_end().ends_with(&*folder), "{cwd_line}");
    assert!(output.stdout.contains("env:HOME=/home/trader"));
    for passed in [
        "env:ANTHROPIC_API_KEY=anthropic-sign-in",
        "env:CLAUDE_CODE_USE_BEDROCK=1",
        "env:AWS_SECRET_ACCESS_KEY=bedrock-sign-in",
        "env:CLAUDE_CONFIG_DIR=/home/trader/.claude-work",
        "env:HTTPS_PROXY=http://proxy.internal:3128",
    ] {
        assert!(output.stdout.contains(passed), "missing {passed}");
    }
    for secret in ["secret", "JOSEPH_", "openai-sign-in", "CODEX_HOME"] {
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
    let codex = install(bin.path(), "my-codex", FAKE_AGENT);
    let work = tempfile::tempdir().expect("temp dir");
    let bridge = AgentBridge::new(AgentSettings {
        enabled: true,
        kind: AgentKind::Codex,
        binary: Some(codex),
        ..AgentSettings::default()
    });
    let output = bridge
        .run("hi", work.path(), &parent_env(&work.path().join("missing")))
        .expect("runs");
    assert!(output.stdout.contains("args:exec -"));
    assert!(output.stdout.contains("prompt:hi"));
    assert!(output.stdout.contains("env:OPENAI_API_KEY=openai-sign-in"));
    assert!(
        output
            .stdout
            .contains("env:CODEX_HOME=/home/trader/.codex-work")
    );
    assert!(
        output
            .stdout
            .contains("env:HTTPS_PROXY=http://proxy.internal:3128")
    );
    for secret in ["secret", "JOSEPH_", "anthropic-sign-in", "bedrock-sign-in"] {
        assert!(
            !output.stdout.contains(secret),
            "leaked {secret}: {}",
            output.stdout
        );
    }
}

/// Checks that Hermes runs with the global `-p NAME` profile flag before
/// the subcommand, the prompt on stdin, the chosen folder, its platform
/// environment and proxy, and no Joseph secret, no other CLI's sign-in
/// and no `HERMES_*` variable (which could switch its approval
/// guardrails off).
#[test]
fn hermes_runs_with_a_profile_and_a_clean_environment() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", FAKE_AGENT);
    let work = tempfile::tempdir().expect("temp dir");
    let bridge = AgentBridge::new(AgentSettings {
        enabled: true,
        kind: AgentKind::Hermes,
        hermes_profile: Some("night-desk".into()),
        ..AgentSettings::default()
    });
    let mut parent = parent_env(bin.path());
    parent.push((OsString::from("HERMES_YOLO_MODE"), OsString::from("1")));
    parent.push((OsString::from("HERMES_INTERACTIVE"), OsString::from("1")));
    parent.push((
        OsString::from("HERMES_GATEWAY_SESSION"),
        OsString::from("sess"),
    ));
    let output = bridge
        .run("Summarize BTC 1h", work.path(), &parent)
        .expect("runs");
    assert_eq!(output.exit_code, Some(0));
    assert!(
        output
            .stdout
            .contains("args:-p night-desk chat --query-file - --format stream-json --source tool")
    );
    assert!(output.stdout.contains("prompt:Summarize BTC 1h"));
    // The folder's own name, as Windows may report the temp folder by its
    // short (8.3) path and macOS through the `/private` link.
    let folder = work.path().file_name().expect("name").to_string_lossy();
    let cwd_line = output
        .stdout
        .lines()
        .find(|line| line.starts_with("cwd:"))
        .expect("cwd line");
    assert!(cwd_line.trim_end().ends_with(&*folder), "{cwd_line}");
    assert!(output.stdout.contains("env:HOME=/home/trader"));
    assert!(
        output
            .stdout
            .contains("env:HTTPS_PROXY=http://proxy.internal:3128")
    );
    for leaked in [
        "secret",
        "JOSEPH_",
        "HERMES_",
        "anthropic-sign-in",
        "openai-sign-in",
        "bedrock-sign-in",
        "CLAUDE_CONFIG_DIR",
        "CODEX_HOME",
    ] {
        assert!(
            !output.stdout.contains(leaked),
            "leaked {leaked}: {}",
            output.stdout
        );
    }
    assert!(
        !output.stdout.contains("Summarize BTC 1h\nargs"),
        "prompt not in argv"
    );
}

/// Checks that Hermes without a profile runs with no `-p` flag at all,
/// so its own sticky default profile applies.
#[test]
fn hermes_runs_without_a_profile_flag() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", FAKE_AGENT);
    let work = tempfile::tempdir().expect("temp dir");
    let bridge = AgentBridge::new(AgentSettings {
        enabled: true,
        kind: AgentKind::Hermes,
        ..AgentSettings::default()
    });
    let output = bridge
        .run("hi", work.path(), &parent_env(bin.path()))
        .expect("runs");
    assert!(
        output
            .stdout
            .contains("args:chat --query-file - --format stream-json --source tool")
    );
    assert!(!output.stdout.contains("args:-p"));
}

/// Checks that a traversal profile name is rejected before the CLI is
/// started, even with the binary installed and the bridge enabled.
#[test]
fn hermes_rejects_a_traversal_profile_name() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", FAKE_AGENT);
    let work = tempfile::tempdir().expect("temp dir");
    let bridge = AgentBridge::new(AgentSettings {
        enabled: true,
        kind: AgentKind::Hermes,
        hermes_profile: Some("../night-desk".into()),
        ..AgentSettings::default()
    });
    let result = bridge.run("hi", work.path(), &parent_env(bin.path()));
    assert!(
        matches!(result, Err(AgentError::BadProfile(_))),
        "{result:?}"
    );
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
