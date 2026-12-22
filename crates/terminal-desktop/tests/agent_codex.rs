// SPDX-License-Identifier: MIT
//! Session runtime tests for the Codex backend with a fake `codex`
//! binary that speaks the `codex exec --json` protocol on stdout (the
//! shapes of the CLI v0.149.0 emitter `codex-rs/exec/src/exec_events.rs`,
//! verified against a live run) and writes its diagnostics (arguments,
//! environment) to stderr, where the runtime captures them. The
//! process-level tests need POSIX shells; the argument and continuity
//! logic is unit-tested inside the module itself.

#![cfg(unix)]

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use joseph_terminal_desktop::agent::{
    AgentEvent, AgentKind, AgentSettings, ChatPhase, SendReceipt, SessionRuntime, TokenUsage,
    TurnResult,
};

/// The thread id the fake codex announces in `thread.started`.
const THREAD_ID: &str = "01a29c17-0783-7cb3-b4d2-dd64dc975f15";

/// A fake `codex` that answers with the documented `exec --json`
/// sequence and echoes its arguments and environment to stderr.
const CODEX_FAKE: &str = r#"#!/bin/sh
echo "args:$*" >&2
env | sort | sed 's/^/env:/' >&2
cat > /dev/null
printf '%s\n' \
  '{"type":"thread.started","thread_id":"01a29c17-0783-7cb3-b4d2-dd64dc975f15"}' \
  '{"type":"turn.started"}' \
  '{"type":"item.started","item":{"id":"item_0","type":"command_execution","command":"ls","aggregated_output":"","exit_code":null,"status":"in_progress"}}' \
  '{"type":"item.completed","item":{"id":"item_0","type":"command_execution","command":"ls","aggregated_output":"file1 file2","exit_code":0,"status":"completed"}}' \
  '{"type":"item.completed","item":{"id":"item_1","type":"agent_message","text":"Hi"}}' \
  '{"type":"turn.completed","usage":{"input_tokens":10,"cached_input_tokens":2,"cache_write_input_tokens":1,"output_tokens":5,"reasoning_output_tokens":1}}'
"#;

/// A fake `codex` whose turn fails mid-stream, the way the CLI does for
/// an unreachable backend: a stream-level `error` line, then the
/// terminal `turn.failed`, then a nonzero exit.
const FAILING_TURN_FAKE: &str = r#"#!/bin/sh
echo "args:$*" >&2
cat > /dev/null
printf '%s\n' \
  '{"type":"thread.started","thread_id":"01a29c17-0783-7cb3-b4d2-dd64dc975f15"}' \
  '{"type":"turn.started"}' \
  '{"type":"error","message":"stream disconnected"}' \
  '{"type":"turn.failed","error":{"message":"stream disconnected"}}'
exit 1
"#;

/// A fake `codex` that fails before any event, the way the CLI does for
/// a resume of a thread it cannot find.
const RESUME_FAILURE_FAKE: &str = r#"#!/bin/sh
echo "args:$*" >&2
cat > /dev/null
echo "Error: thread/resume: thread/resume failed: no rollout found for thread id 01a29c17 (code -32600)" >&2
exit 1
"#;

/// A fake `codex` whose stream carries lines the adapter does not know.
const NOISY_FAKE: &str = r#"#!/bin/sh
echo "args:$*" >&2
cat > /dev/null
printf '%s\n' \
  '{"type":"thread.started","thread_id":"01a29c17-0783-7cb3-b4d2-dd64dc975f15"}' \
  '{"type":"turn.started"}' \
  '{"type":"carrier_pigeon","coo":true}' \
  'not json at all' \
  '{"type":"item.completed","item":{"id":"item_1","type":"agent_message","text":"ok"}}' \
  '{"type":"turn.completed","usage":{"input_tokens":1,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":1,"reasoning_output_tokens":0}}'
"#;

/// Serializes the tests in this file (the same `ETXTBSY` reasoning as
/// `agent_bridge.rs`: a script open for writing while another test
/// forks it).
static SCRIPTS: Mutex<()> = Mutex::new(());

/// Takes the [`SCRIPTS`] lock, ignoring a panic in another test.
fn serial() -> MutexGuard<'static, ()> {
    SCRIPTS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Writes an executable shell script named `name` into `dir` and returns
/// its path.
fn install(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).expect("writes");
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
    path
}

/// Returns a parent environment holding `bin` on `PATH`, the platform
/// basics, Joseph's own secrets (which must never reach an agent) and
/// every CLI's sign-in.
fn parent_env(bin: &Path) -> Vec<(OsString, OsString)> {
    let dirs = [bin.to_path_buf(), "/usr/bin".into(), "/bin".into()];
    let path = std::env::join_paths(dirs).expect("joins PATH");
    [
        ("PATH", path.to_str().expect("PATH is UTF-8")),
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
    .collect()
}

/// Returns a runtime hosting Codex chats with the fake `codex` in
/// `body`.
fn codex_runtime(bin: &Path, body: &str) -> SessionRuntime {
    install(bin, "codex", body);
    SessionRuntime::new(AgentSettings {
        enabled: true,
        kind: AgentKind::Codex,
        ..AgentSettings::default()
    })
}

/// Checks one Codex turn end to end: the session argv, the documented
/// event sequence, the reconstructed answer, the token usage, the
/// continuity id and the chat state after it.
#[test]
fn codex_turn_runs_the_documented_sequence() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = codex_runtime(bin.path(), CODEX_FAKE);
    let env = parent_env(bin.path());
    let state = runtime
        .start("thread-1", work.path(), &env)
        .expect("starts");
    assert_eq!(state.name, "joseph-thread-1");
    assert_eq!(state.phase, ChatPhase::Idle);
    assert_eq!(state.turns, 0);
    let receipt = runtime.send("thread-1", "Summarize BTC 1h").expect("runs");
    let outcome = match receipt {
        SendReceipt::Ran(outcome) => outcome,
        other => panic!("expected a ran turn, got {other:?}"),
    };
    assert_eq!(outcome.exit_code, Some(0));
    // `turn.started` is the only line the adapter does not normalize.
    assert_eq!(outcome.ignored_events, 1);
    assert!(outcome.pre_session_failure.is_none());
    assert!(
        outcome
            .stderr
            .contains("args:exec --json --skip-git-repo-check -"),
        "{}",
        outcome.stderr
    );
    assert!(
        !outcome.stderr.contains("Summarize BTC 1h"),
        "the prompt travels on stdin, not in argv: {}",
        outcome.stderr
    );
    assert_eq!(
        &outcome.events[..4],
        [
            AgentEvent::Init {
                model: None,
                session_id: Some(THREAD_ID.to_string()),
            },
            AgentEvent::ToolUse {
                name: "shell".to_string(),
                call_id: Some("item_0".to_string()),
                input: Some(serde_json::json!({"command": "ls"})),
            },
            AgentEvent::ToolResult {
                name: Some("shell".to_string()),
                call_id: Some("item_0".to_string()),
                output: Some("file1 file2".to_string()),
                duration_ms: None,
                is_error: false,
            },
            AgentEvent::TextDelta("Hi".to_string()),
        ]
    );
    assert!(matches!(outcome.events[4], AgentEvent::Result(_)));
    assert_eq!(
        outcome.result,
        Some(TurnResult {
            session_id: None,
            exit_code: None,
            text: None,
            tokens: Some(TokenUsage {
                input: Some(10),
                output: Some(5),
                total: Some(15),
                cache_read: Some(2),
                cache_write: Some(1),
            }),
            duration_ms: None,
            error: None,
            num_turns: None,
            replay_gap: false,
        })
    );
    let answer: String = outcome
        .events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::TextDelta(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(answer, "Hi");
    let state = runtime.state("thread-1").expect("state");
    assert_eq!(state.phase, ChatPhase::Idle);
    assert_eq!(state.turns, 1);
    assert_eq!(state.cli_session_id.as_deref(), Some(THREAD_ID));
}

/// Checks the Codex environment contract through the runtime: Codex's
/// own account folder and API sign-in pass, every other CLI's sign-in
/// and Joseph's own secrets never do.
#[test]
fn codex_env_contract_holds_through_the_runtime() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = codex_runtime(bin.path(), CODEX_FAKE);
    let mut parent = parent_env(bin.path());
    parent.push((OsString::from("HERMES_YOLO_MODE"), OsString::from("1")));
    parent.push((
        OsString::from("HERMES_GATEWAY_SESSION"),
        OsString::from("sess"),
    ));
    runtime
        .start("thread-1", work.path(), &parent)
        .expect("starts");
    let outcome = match runtime.send("thread-1", "hi").expect("runs") {
        SendReceipt::Ran(outcome) => outcome,
        other => panic!("{other:?}"),
    };
    assert!(outcome.stderr.contains("env:HOME=/home/trader"));
    assert!(
        outcome
            .stderr
            .contains("env:CODEX_HOME=/home/trader/.codex-work")
    );
    assert!(
        outcome
            .stderr
            .contains("env:HTTPS_PROXY=http://proxy.internal:3128"),
        "{}",
        outcome.stderr
    );
    for leaked in [
        "market-secret",
        "execution-secret",
        "JOSEPH_",
        "HERMES_",
        "anthropic-sign-in",
        "bedrock-sign-in",
        "CLAUDE_CONFIG_DIR",
        "GITHUB_TOKEN",
    ] {
        assert!(
            !outcome.stderr.contains(leaked),
            "leaked {leaked}: {}",
            outcome.stderr
        );
    }
}

/// Checks Codex continuity: the first turn starts a thread, later turns
/// resume the thread id the first turn announced, and the turn count
/// grows.
#[test]
fn codex_continuity_resumes_its_thread_id() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = codex_runtime(bin.path(), CODEX_FAKE);
    runtime
        .start("thread-9", work.path(), &parent_env(bin.path()))
        .expect("starts");
    for turn in 1..=2 {
        let outcome = match runtime.send("thread-9", "hi").expect("runs") {
            SendReceipt::Ran(outcome) => outcome,
            other => panic!("{other:?}"),
        };
        if turn == 1 {
            assert!(
                outcome
                    .stderr
                    .contains("args:exec --json --skip-git-repo-check -"),
                "turn 1: {}",
                outcome.stderr
            );
        } else {
            assert!(
                outcome.stderr.contains(&format!(
                    "args:exec resume --json --skip-git-repo-check --all {THREAD_ID} -"
                )),
                "turn 2: {}",
                outcome.stderr
            );
        }
    }
    let state = runtime.state("thread-9").expect("state");
    assert_eq!(state.turns, 2);
    assert_eq!(state.cli_session_id.as_deref(), Some(THREAD_ID));
}

/// Checks the Codex failure shape: the stream-level `error` line
/// surfaces as a failed tool result without ending the turn, the
/// terminal `turn.failed` carries the error, and the nonzero exit code
/// lands in the outcome.
#[test]
fn codex_failed_turn_reports_the_error() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = codex_runtime(bin.path(), FAILING_TURN_FAKE);
    runtime
        .start("thread-1", work.path(), &parent_env(bin.path()))
        .expect("starts");
    let outcome = match runtime.send("thread-1", "hi").expect("runs") {
        SendReceipt::Ran(outcome) => outcome,
        other => panic!("{other:?}"),
    };
    assert_eq!(outcome.exit_code, Some(1));
    let stream_error = outcome.events.iter().find(|event| {
        matches!(
            event,
            AgentEvent::ToolResult {
                is_error: true,
                call_id: None,
                ..
            }
        )
    });
    assert!(
        stream_error.is_some(),
        "the stream-level error should surface: {:?}",
        outcome.events
    );
    assert_eq!(
        outcome
            .result
            .as_ref()
            .and_then(|result| result.error.as_deref()),
        Some("stream disconnected")
    );
    // The thread exists (the CLI announced it), so continuity survives
    // the failed turn.
    let state = runtime.state("thread-1").expect("state");
    assert_eq!(state.cli_session_id.as_deref(), Some(THREAD_ID));
    assert_eq!(state.phase, ChatPhase::Idle);
}

/// Checks the pre-session failure: the CLI errors before any event (the
/// resume of a thread it cannot find, for example), and the outcome
/// surfaces the stderr text instead of an empty answer.
#[test]
fn codex_resume_failure_surfaces_the_cli_error() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = codex_runtime(bin.path(), RESUME_FAILURE_FAKE);
    runtime
        .start("thread-1", work.path(), &parent_env(bin.path()))
        .expect("starts");
    let outcome = match runtime.send("thread-1", "hi").expect("runs") {
        SendReceipt::Ran(outcome) => outcome,
        other => panic!("{other:?}"),
    };
    assert!(outcome.events.is_empty());
    assert!(outcome.result.is_none());
    assert_eq!(outcome.exit_code, Some(1));
    assert!(
        outcome
            .pre_session_failure
            .as_deref()
            .is_some_and(|text| text.contains("no rollout found")),
        "{:?}",
        outcome.pre_session_failure
    );
    let state = runtime.state("thread-1").expect("state");
    assert_eq!(state.cli_session_id, None);
    assert_eq!(state.phase, ChatPhase::Idle);
}

/// Checks that unknown protocol lines are counted, not fatal: the turn
/// still completes with its result.
#[test]
fn codex_unknown_lines_are_counted_not_fatal() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = codex_runtime(bin.path(), NOISY_FAKE);
    runtime
        .start("thread-1", work.path(), &parent_env(bin.path()))
        .expect("starts");
    let outcome = match runtime.send("thread-1", "hi").expect("runs") {
        SendReceipt::Ran(outcome) => outcome,
        other => panic!("{other:?}"),
    };
    // `turn.started` plus the carrier pigeon and the non-JSON line.
    assert_eq!(outcome.ignored_events, 3);
    assert!(outcome.result.is_some());
    assert!(outcome.pre_session_failure.is_none());
}

/// Checks the streaming sink on the Codex backend: every event reaches
/// the callback in stream order, matching the turn's collected events.
#[test]
fn codex_streaming_sink_sees_every_event() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = codex_runtime(bin.path(), CODEX_FAKE);
    runtime
        .start("thread-1", work.path(), &parent_env(bin.path()))
        .expect("starts");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let collector = {
        let seen = Arc::clone(&seen);
        move |event: &AgentEvent| seen.lock().expect("sink").push(event.clone())
    };
    let outcome = match runtime
        .send_streaming("thread-1", "hi", &collector)
        .expect("streams")
    {
        SendReceipt::Ran(outcome) => outcome,
        other => panic!("{other:?}"),
    };
    let seen = seen.lock().expect("collector");
    assert_eq!(*seen, outcome.events);
    assert!(!seen.is_empty());
}

/// A live smoke test against the real `codex` CLI on `PATH` (run it
/// explicitly: `cargo test -p joseph-terminal-desktop --test agent_codex
/// -- --ignored`). It drives the runtime's exact argv through the real
/// binary and asserts only the structural facts that hold whatever the
/// account's sign-in state is: the CLI starts (its stream announces the
/// thread), the runtime parses the stream into events, and the turn
/// ends with a terminal record or a nonzero exit. A healthy sign-in
/// makes it a full round trip; an expired one exercises the failure
/// shape (`error` + `turn.failed`) the same way.
#[test]
#[ignore = "needs the real codex CLI and a signed-in account; run explicitly"]
fn codex_live_round_trip() {
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = SessionRuntime::new(AgentSettings {
        enabled: true,
        kind: AgentKind::Codex,
        timeout_secs: 120,
        ..AgentSettings::default()
    });
    let parent: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    runtime
        .start("live-1", work.path(), &parent)
        .expect("the real codex starts");
    let outcome = match runtime
        .send("live-1", "Reply with exactly the word: ok")
        .expect("the turn runs")
    {
        SendReceipt::Ran(outcome) => outcome,
        other => panic!("expected a ran turn, got {other:?}"),
    };
    // The CLI announced its thread: the stream parsed, not dropped.
    assert!(
        outcome.events.iter().any(|event| matches!(
            event,
            AgentEvent::Init {
                session_id: Some(_),
                ..
            }
        )),
        "no thread announcement in {:?}",
        outcome.events
    );
    // A terminal record or a nonzero exit: the turn ended in a way the
    // outcome can report.
    assert!(
        outcome.result.is_some() || outcome.exit_code != Some(0),
        "exit {:?} with no result",
        outcome.exit_code
    );
}
