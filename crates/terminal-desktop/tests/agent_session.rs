// SPDX-License-Identifier: MIT
//! Session runtime tests with fake `hermes` and `claude` binaries that
//! speak the stream-json protocol on stdout and write their diagnostics
//! (arguments, environment) to stderr, where the runtime captures them.
//! The process-level tests need POSIX shells; the naming, argument and
//! continuity logic is unit-tested inside the module itself.

#![cfg(unix)]

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use joseph_terminal_desktop::agent::{
    AgentError, AgentEvent, AgentKind, AgentSettings, ChatPhase, MAX_PROMPT_BYTES, SendReceipt,
    SessionRuntime,
};

/// A fake `hermes` that answers with the documented stream-json sequence
/// and echoes its arguments and environment to stderr.
const HERMES_FAKE: &str = r#"#!/bin/sh
echo "args:$*" >&2
env | sort | sed 's/^/env:/' >&2
cat > /dev/null
printf '%s\n' \
  '{"type":"system","subtype":"init","model":"test-model","session_id":"ses-1","timestamp":1}' \
  '{"type":"text","text":"Hello","timestamp":2}' \
  '{"type":"text","text":" world","timestamp":3}' \
  '{"type":"result","session_id":"ses-1","exit_code":0,"text":"Hello world","tokens":{"input":10,"output":5,"total":15,"cache_read":2,"cache_write":1},"duration_ms":120,"timestamp":4}'
"#;

/// A fake `claude` that answers with the headless stream-json shapes and
/// echoes its arguments to stderr.
const CLAUDE_FAKE: &str = r#"#!/bin/sh
echo "args:$*" >&2
cat > /dev/null
printf '%s\n' \
  '{"type":"system","subtype":"init","session_id":"cl-ses-9","model":"claude-test","cwd":"/repo"}' \
  '{"type":"assistant","session_id":"cl-ses-9","message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"Hi"},{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"ls"}}]}}' \
  '{"type":"user","session_id":"cl-ses-9","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"file1"}]}}' \
  '{"type":"result","subtype":"success","session_id":"cl-ses-9","is_error":false,"result":"Hi","duration_ms":50,"num_turns":1,"usage":{"input_tokens":7,"output_tokens":3}}'
"#;

/// A fake `hermes` that fails before any event, the way the CLI does for
/// a nonexistent profile.
const FAILING_FAKE: &str = r#"#!/bin/sh
echo "Error: Profile 'night-desk' does not exist. Create it with: hermes profile create night-desk" >&2
exit 1
"#;

/// A fake `hermes` whose first turn is slow and whose later turns are
/// fast, counted in a file in the chat's folder.
const SLOW_FAKE: &str = r#"#!/bin/sh
n=0
if [ -f turn-count ]; then n=$(cat turn-count); fi
n=$((n+1))
echo "$n" > turn-count
echo "args:$*" >&2
cat > /dev/null
if [ "$n" -le 1 ]; then sleep 5; fi
printf '%s\n' '{"type":"result","session_id":"ses-slow","exit_code":0,"text":"late answer","tokens":{"input":0,"output":0,"total":0,"cache_read":0,"cache_write":0},"duration_ms":1,"timestamp":1}'
"#;

/// A fake `hermes` whose first turn is slow and whose later turns emit
/// a delta and then wait on a `gate` file in the chat's folder: the
/// test watches the stream arrive while the process is still alive,
/// then lets the turn finish (or kills it, mid-drain).
const GATED_STREAM_FAKE: &str = r#"#!/bin/sh
n=0
if [ -f turn-count ]; then n=$(cat turn-count); fi
n=$((n+1))
echo "$n" > turn-count
echo "args:$*" >&2
cat > /dev/null
if [ "$n" -le 1 ]; then sleep 5; fi
printf '%s\n' '{"type":"system","subtype":"init","model":"test-model","session_id":"ses-1","timestamp":1}'
printf '%s\n' '{"type":"text","text":"streamed","timestamp":2}'
if [ "$n" -gt 1 ]; then
  while [ ! -f gate ]; do sleep 1; done
fi
printf '%s\n' '{"type":"result","session_id":"ses-1","exit_code":0,"text":"streamed answer","tokens":{"input":0,"output":0,"total":0,"cache_read":0,"cache_write":0},"duration_ms":1,"timestamp":3}'
"#;

/// A fake `hermes` whose stream carries lines the adapter does not know.
const NOISY_FAKE: &str = r#"#!/bin/sh
echo "args:$*" >&2
cat > /dev/null
printf '%s\n' \
  '{"type":"system","subtype":"init","model":"test-model","session_id":"ses-1","timestamp":1}' \
  '{"type":"carrier_pigeon","coo":true,"timestamp":2}' \
  'not json at all' \
  '{"type":"result","session_id":"ses-1","exit_code":0,"text":"ok","tokens":{},"duration_ms":3,"timestamp":4}'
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

/// Returns a runtime over the fake `hermes` in `bin`.
fn hermes_runtime() -> SessionRuntime {
    SessionRuntime::new(AgentSettings {
        enabled: true,
        kind: AgentKind::Hermes,
        hermes_profile: Some("night-desk".into()),
        ..AgentSettings::default()
    })
}

/// Checks one Hermes turn end to end: the session argv, the documented
/// event sequence, the reconstructed answer, the continuity id and the
/// chat state after it.
#[test]
fn hermes_turn_runs_the_documented_sequence() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", HERMES_FAKE);
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = hermes_runtime();
    let state = runtime
        .start("thread-1", work.path(), &parent_env(bin.path()))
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
    assert_eq!(outcome.ignored_events, 0);
    assert!(outcome.pre_session_failure.is_none());
    assert!(
        outcome.stderr.contains(&format!(
            "args:-p night-desk chat -c joseph-thread-1 --create-if-missing --in {} --query-file - --format stream-json --source tool",
            work.path().display()
        )),
        "{}",
        outcome.stderr
    );
    assert!(
        !outcome.stderr.contains("Summarize BTC 1h"),
        "the prompt travels on stdin, not in argv: {}",
        outcome.stderr
    );
    let answer: String = outcome
        .events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::TextDelta(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(answer, "Hello world");
    assert!(matches!(
        outcome
            .result
            .as_ref()
            .map(|result| result.session_id.as_deref()),
        Some(Some("ses-1"))
    ));
    let state = runtime.state("thread-1").expect("state");
    assert_eq!(state.phase, ChatPhase::Idle);
    assert_eq!(state.turns, 1);
    assert_eq!(state.cli_session_id.as_deref(), Some("ses-1"));
}

/// Checks the environment contract through the runtime: the same
/// allowlist and deny rules as the one-shot bridge, on every turn.
#[test]
fn hermes_env_contract_holds_through_the_runtime() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", HERMES_FAKE);
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = hermes_runtime();
    let mut parent = parent_env(bin.path());
    parent.push((OsString::from("HERMES_YOLO_MODE"), OsString::from("1")));
    parent.push((OsString::from("HERMES_INTERACTIVE"), OsString::from("1")));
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
            !outcome.stderr.contains(leaked),
            "leaked {leaked}: {}",
            outcome.stderr
        );
    }
}

/// Checks Hermes continuity: every turn continues (or creates) the same
/// named thread, and the turn count grows.
#[test]
fn hermes_continuity_names_the_same_thread_every_turn() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", HERMES_FAKE);
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = hermes_runtime();
    runtime
        .start("thread-9", work.path(), &parent_env(bin.path()))
        .expect("starts");
    for turn in 1..=2 {
        let outcome = match runtime.send("thread-9", "hi").expect("runs") {
            SendReceipt::Ran(outcome) => outcome,
            other => panic!("{other:?}"),
        };
        assert!(
            outcome.stderr.contains(&format!(
                "chat -c joseph-thread-9 --create-if-missing --in {}",
                work.path().display()
            )),
            "turn {turn}: {}",
            outcome.stderr
        );
    }
    let state = runtime.state("thread-9").expect("state");
    assert_eq!(state.turns, 2);
    assert_eq!(state.cli_session_id.as_deref(), Some("ses-1"));
}

/// Checks Claude Code continuity: the first turn carries no resume flag,
/// later turns resume the session id the first turn reported, and the
/// documented message shapes parse.
#[test]
fn claude_continuity_resumes_its_session_id() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "claude", CLAUDE_FAKE);
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = SessionRuntime::new(AgentSettings {
        enabled: true,
        ..AgentSettings::default()
    });
    runtime
        .start("thread-1", work.path(), &parent_env(bin.path()))
        .expect("starts");
    let first = match runtime.send("thread-1", "hi").expect("runs") {
        SendReceipt::Ran(outcome) => outcome,
        other => panic!("{other:?}"),
    };
    assert!(
        first
            .stderr
            .contains("args:-p --output-format stream-json --verbose"),
        "{}",
        first.stderr
    );
    assert!(
        !first.stderr.contains("--resume"),
        "the first turn has no session to resume: {}",
        first.stderr
    );
    assert_eq!(
        &first.events[..4],
        [
            AgentEvent::Init {
                model: Some("claude-test".to_string()),
                session_id: Some("cl-ses-9".to_string()),
            },
            AgentEvent::TextDelta("Hi".to_string()),
            AgentEvent::ToolUse {
                name: "Bash".to_string(),
                call_id: Some("toolu_1".to_string()),
                input: Some(serde_json::json!({"command": "ls"})),
            },
            AgentEvent::ToolResult {
                name: None,
                call_id: Some("toolu_1".to_string()),
                output: Some("file1".to_string()),
                duration_ms: None,
                is_error: false,
            },
        ]
    );
    assert!(matches!(first.events[4], AgentEvent::Result(_)));
    assert_eq!(
        runtime
            .state("thread-1")
            .expect("state")
            .cli_session_id
            .as_deref(),
        Some("cl-ses-9")
    );
    let second = match runtime.send("thread-1", "again").expect("runs") {
        SendReceipt::Ran(outcome) => outcome,
        other => panic!("{other:?}"),
    };
    assert!(
        second.stderr.contains("--resume cl-ses-9"),
        "{}",
        second.stderr
    );
}

/// Checks the pre-session failure: the CLI errors before any event (the
/// nonexistent-profile case), and the outcome surfaces the stderr text
/// instead of an empty answer.
#[test]
fn a_pre_session_failure_surfaces_the_cli_error() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", FAILING_FAKE);
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = hermes_runtime();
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
            .is_some_and(|text| text.contains("does not exist")),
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
fn unknown_events_are_counted_not_fatal() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", NOISY_FAKE);
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = hermes_runtime();
    runtime
        .start("thread-1", work.path(), &parent_env(bin.path()))
        .expect("starts");
    let outcome = match runtime.send("thread-1", "hi").expect("runs") {
        SendReceipt::Ran(outcome) => outcome,
        other => panic!("{other:?}"),
    };
    assert_eq!(outcome.ignored_events, 2);
    assert!(outcome.result.is_some());
    assert!(outcome.pre_session_failure.is_none());
}

/// Checks the gates at `start`: the bridge switch, the hosted Codex
/// backend, unsafe chat ids, relative folders, and sends to chats that
/// were never started.
#[test]
fn start_gates_the_runtime() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", HERMES_FAKE);
    let work = tempfile::tempdir().expect("temp dir");
    let env = parent_env(bin.path());
    let disabled = SessionRuntime::new(AgentSettings::default());
    assert!(matches!(
        disabled.start("thread-1", work.path(), &env),
        Err(AgentError::Disabled)
    ));
    // Codex is hosted: with its binary on PATH, `start` accepts it
    // (its turns are exercised in `agent_codex.rs`); without one it
    // fails the binary lookup like every backend.
    let codex = SessionRuntime::new(AgentSettings {
        enabled: true,
        kind: AgentKind::Codex,
        ..AgentSettings::default()
    });
    assert!(matches!(
        codex.start("thread-1", work.path(), &env),
        Err(AgentError::NotFound(_))
    ));
    install(bin.path(), "codex", "#!/bin/sh\ncat > /dev/null\n");
    assert!(
        codex
            .start("thread-1", work.path(), &env)
            .expect("codex starts once its binary is on PATH")
            .name
            == "joseph-thread-1"
    );
    let runtime = hermes_runtime();
    assert!(matches!(
        runtime.start("../escape", work.path(), &env),
        Err(AgentError::BadChatId(_))
    ));
    assert!(matches!(
        runtime.start("thread-1", Path::new("relative"), &env),
        Err(AgentError::RelativeWorkdir(_))
    ));
    assert!(matches!(
        runtime.send("thread-1", "hi"),
        Err(AgentError::NotStarted(_))
    ));
    assert!(matches!(
        runtime.run_queued("thread-1"),
        Err(AgentError::NotStarted(_))
    ));
    assert!(matches!(
        runtime.run_queued_streaming("thread-1", &|_| {}),
        Err(AgentError::NotStarted(_))
    ));
    assert!(runtime.state("thread-1").is_none());
    assert!(!runtime.stop("thread-1"));
    assert!(!runtime.forget("thread-1"));
}

/// Checks the prompt bounds through the runtime.
#[test]
fn prompts_are_bounded_through_the_runtime() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", HERMES_FAKE);
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = hermes_runtime();
    runtime
        .start("thread-1", work.path(), &parent_env(bin.path()))
        .expect("starts");
    assert!(matches!(
        runtime.send("thread-1", ""),
        Err(AgentError::BadPrompt)
    ));
    let huge = "x".repeat(MAX_PROMPT_BYTES + 1);
    assert!(matches!(
        runtime.send("thread-1", &huge),
        Err(AgentError::BadPrompt)
    ));
}

/// Checks the queue and the stop: a prompt sent while a turn runs joins
/// the queue, stop ends the running turn with its flag set, and
/// `run_queued` drains the queue afterwards.
#[test]
fn stop_kills_the_turn_and_run_queued_drains() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", SLOW_FAKE);
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = SessionRuntime::new(AgentSettings {
        enabled: true,
        kind: AgentKind::Hermes,
        timeout_secs: 60,
        ..AgentSettings::default()
    });
    runtime
        .start("thread-1", work.path(), &parent_env(bin.path()))
        .expect("starts");
    std::thread::scope(|scope| {
        // The sender borrows the runtime: a scoped thread may hold the
        // borrow, which is what makes the stop-and-drain dance below safe.
        let sender = scope.spawn(|| runtime.send("thread-1", "first").expect("sends"));
        let started = Instant::now();
        loop {
            if runtime
                .state("thread-1")
                .is_some_and(|state| state.phase == ChatPhase::Running)
            {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "the turn should be running"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        match runtime.send("thread-1", "second").expect("queues") {
            SendReceipt::Queued { position } => assert_eq!(position, 1),
            other => panic!("expected queued, got {other:?}"),
        }
        assert_eq!(runtime.state("thread-1").expect("state").queued, 1);
        assert!(runtime.stop("thread-1"));
        let receipt = sender.join().expect("the sender thread");
        match receipt {
            SendReceipt::Ran(outcome) => {
                assert!(outcome.stopped);
                assert!(outcome.result.is_none());
            }
            other => panic!("expected a ran turn, got {other:?}"),
        }
    });
    let state = runtime.state("thread-1").expect("state");
    assert_eq!(state.phase, ChatPhase::Idle);
    assert_eq!(state.queued, 1);
    let second = runtime
        .run_queued("thread-1")
        .expect("drains")
        .expect("the queued turn");
    assert_eq!(
        second.result.as_ref().map(|result| result.text.as_deref()),
        Some(Some("late answer"))
    );
    assert_eq!(runtime.state("thread-1").expect("state").queued, 0);
    assert!(runtime.run_queued("thread-1").expect("drains").is_none());
}

/// Checks the per-turn deadline: a turn past it is killed, reported as
/// [`AgentError::TimedOut`], and the chat is left idle and unrecorded;
/// the next turn runs.
#[test]
fn a_timed_out_turn_resets_the_chat() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", SLOW_FAKE);
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = SessionRuntime::new(AgentSettings {
        enabled: true,
        kind: AgentKind::Hermes,
        timeout_secs: 1,
        ..AgentSettings::default()
    });
    runtime
        .start("thread-1", work.path(), &parent_env(bin.path()))
        .expect("starts");
    assert!(matches!(
        runtime.send("thread-1", "first"),
        Err(AgentError::TimedOut(_))
    ));
    let state = runtime.state("thread-1").expect("state");
    assert_eq!(state.phase, ChatPhase::Idle);
    assert_eq!(state.turns, 0);
    assert_eq!(state.cli_session_id, None);
    // The counter file survived the kill, so the next turn is fast.
    assert!(matches!(
        runtime.send("thread-1", "second"),
        Ok(SendReceipt::Ran(_))
    ));
}

/// Checks forget: the chat's state goes away and its id is free again.
#[test]
fn forget_drops_the_chat() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", HERMES_FAKE);
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = hermes_runtime();
    runtime
        .start("thread-1", work.path(), &parent_env(bin.path()))
        .expect("starts");
    assert!(runtime.forget("thread-1"));
    assert!(runtime.state("thread-1").is_none());
    assert!(matches!(
        runtime.send("thread-1", "hi"),
        Err(AgentError::NotStarted(_))
    ));
    assert!(!runtime.forget("thread-1"));
    runtime
        .start("thread-1", work.path(), &parent_env(bin.path()))
        .expect("starts again");
    assert!(runtime.state("thread-1").is_some());
}

/// Checks that restarting a chat refreshes its folder and keeps its
/// name.
#[test]
fn restart_refreshes_the_workdir() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", HERMES_FAKE);
    let first = tempfile::tempdir().expect("temp dir");
    let second = tempfile::tempdir().expect("temp dir");
    let runtime = hermes_runtime();
    let env = parent_env(bin.path());
    let state = runtime
        .start("thread-1", first.path(), &env)
        .expect("starts");
    assert_eq!(state.workdir, first.path());
    let state = runtime
        .start("thread-1", second.path(), &env)
        .expect("restarts");
    assert_eq!(state.workdir, second.path());
    assert_eq!(state.name, "joseph-thread-1");
}

/// Checks the streaming sink: every event reaches the callback in stream
/// order, matching the turn's collected events.
#[test]
fn streaming_sink_sees_every_event() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", HERMES_FAKE);
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = hermes_runtime();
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

/// Returns a runtime over the gated-stream fake with a roomy deadline.
fn gated_stream_runtime() -> SessionRuntime {
    SessionRuntime::new(AgentSettings {
        enabled: true,
        kind: AgentKind::Hermes,
        timeout_secs: 60,
        ..AgentSettings::default()
    })
}

/// Sends a first prompt to `thread-1`, waits until its turn runs, queues
/// a second prompt behind it and stops the first turn: the chat is left
/// idle with exactly one prompt queued (the stop's contract: queued
/// prompts stay queued).
fn queue_one_behind_a_stopped_first_turn(runtime: &SessionRuntime) {
    std::thread::scope(|scope| {
        let sender = scope.spawn(|| runtime.send("thread-1", "first").expect("sends"));
        let started = Instant::now();
        loop {
            if runtime
                .state("thread-1")
                .is_some_and(|state| state.phase == ChatPhase::Running)
            {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "the turn should be running"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(matches!(
            runtime.send("thread-1", "second"),
            Ok(SendReceipt::Queued { position: 1 })
        ));
        assert!(runtime.stop("thread-1"));
        match sender.join().expect("the sender thread") {
            SendReceipt::Ran(outcome) => assert!(outcome.stopped),
            other => panic!("expected a ran turn, got {other:?}"),
        }
    });
}

/// Checks the drained-turn deltas seam: a turn the drain runs streams
/// its events to the sink while its process is still alive — the fake
/// holds the queued turn at its gate right after the delta, so the test
/// sees the stream mid-turn, not batched at the end — and the streamed
/// events match the outcome's exactly, in stream order, like the direct
/// send of [`streaming_sink_sees_every_event`].
#[test]
fn a_drained_turn_streams_deltas_like_a_direct_send() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", GATED_STREAM_FAKE);
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = gated_stream_runtime();
    runtime
        .start("thread-1", work.path(), &parent_env(bin.path()))
        .expect("starts");
    queue_one_behind_a_stopped_first_turn(&runtime);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let collector = {
        let seen = Arc::clone(&seen);
        move |event: &AgentEvent| seen.lock().expect("sink").push(event.clone())
    };
    std::thread::scope(|scope| {
        let drain = scope.spawn(|| {
            runtime
                .run_queued_streaming("thread-1", &collector)
                .expect("drains")
                .expect("the queued turn")
        });
        // Wait for the delta while the turn still runs.
        let started = Instant::now();
        loop {
            let streamed = seen
                .lock()
                .expect("events")
                .iter()
                .any(|event| matches!(event, AgentEvent::TextDelta(_)));
            if streamed {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "the delta should stream while the turn runs"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(
            runtime.state("thread-1").expect("state").phase,
            ChatPhase::Running,
            "the delta arrived mid-turn: the process waits at its gate"
        );
        // Let the turn finish and the drain land.
        fs::write(work.path().join("gate"), "").expect("the gate");
        let outcome = drain.join().expect("the drain thread");
        let seen = seen.lock().expect("events");
        assert_eq!(*seen, outcome.events, "the stream matches the outcome");
        let answer: String = seen
            .iter()
            .filter_map(|event| match event {
                AgentEvent::TextDelta(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(answer, "streamed");
        assert!(
            outcome
                .result
                .as_ref()
                .is_some_and(|result| result.text.as_deref() == Some("streamed answer")),
            "{:?}",
            outcome.result
        );
    });
    let state = runtime.state("thread-1").expect("state");
    assert_eq!(state.phase, ChatPhase::Idle);
    assert_eq!(state.queued, 0);
    assert_eq!(state.turns, 2);
}

/// Checks the stop during a drained turn: killing the draining turn
/// ends it with the stopped flag and no result, the sink delivered
/// exactly what the process wrote before the kill (the fake's init and
/// delta), and the chat state lands as the stop's contract prescribes.
#[test]
fn a_stop_during_the_drain_streams_what_arrived() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", GATED_STREAM_FAKE);
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = gated_stream_runtime();
    runtime
        .start("thread-1", work.path(), &parent_env(bin.path()))
        .expect("starts");
    queue_one_behind_a_stopped_first_turn(&runtime);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let collector = {
        let seen = Arc::clone(&seen);
        move |event: &AgentEvent| seen.lock().expect("sink").push(event.clone())
    };
    std::thread::scope(|scope| {
        let drain = scope.spawn(|| {
            runtime
                .run_queued_streaming("thread-1", &collector)
                .expect("drains")
                .expect("the queued turn")
        });
        // Wait for the stream to arrive, then kill the turn mid-drain.
        let started = Instant::now();
        loop {
            let streamed = seen
                .lock()
                .expect("events")
                .iter()
                .any(|event| matches!(event, AgentEvent::TextDelta(_)));
            if streamed {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "the delta should stream while the turn runs"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(runtime.stop("thread-1"));
        let outcome = drain.join().expect("the drain thread");
        assert!(outcome.stopped);
        assert!(outcome.result.is_none(), "the kill ends the turn");
        let seen = seen.lock().expect("events");
        assert_eq!(*seen, outcome.events, "the stream matches the outcome");
        assert_eq!(
            seen.len(),
            2,
            "the init and the delta are what arrived: {seen:?}"
        );
    });
    let state = runtime.state("thread-1").expect("state");
    assert_eq!(state.phase, ChatPhase::Idle);
    assert_eq!(state.queued, 0);
    assert_eq!(state.turns, 2);
}
