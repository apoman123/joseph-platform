// SPDX-License-Identifier: MIT
//! Chat-session command-surface tests (B2): the registry, the per-chat
//! folder boundary, the turn driver and the queue drain, against fake
//! `hermes` binaries that speak the stream-json protocol on stdout and
//! write their diagnostics (arguments, environment) to stderr, where
//! the runtime captures them. The fakes and the script serialisation
//! are the `agent_session.rs` ones, copied because the fixtures live
//! in that file; the process-level tests need POSIX shells.

#![cfg(unix)]

use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use joseph_terminal_desktop::agent::{
    AgentError, AgentEvent, AgentKind, AgentSettings, ChatPhase, MAX_PROMPT_BYTES,
};
use joseph_terminal_desktop::chat_session::{
    ChatSendReceipt, SessionRegistry, chat_workdir, drain_turns, drive_send,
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

/// Serializes the tests in this file (the same `ETXTBSY` reasoning as
/// `agent_session.rs`: a script open for writing while another test
/// forks it).
static SCRIPTS: Mutex<()> = Mutex::new(());

/// Takes the [`SCRIPTS`] lock, ignoring a panic in another test.
fn serial() -> MutexGuard<'static, ()> {
    SCRIPTS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Writes an executable shell script named `name` into `dir` and returns
/// its path.
fn install(dir: &std::path::Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).expect("writes");
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
    path
}

/// Returns a parent environment holding `bin` on `PATH`, the platform
/// basics, Joseph's own secrets (which must never reach an agent) and
/// the CLI's sign-ins.
fn parent_env(bin: &std::path::Path) -> Vec<(OsString, OsString)> {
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
        ("OPENAI_API_KEY", "openai-sign-in"),
        ("HTTPS_PROXY", "http://proxy.internal:3128"),
    ]
    .into_iter()
    .map(|(k, v)| (OsString::from(k), OsString::from(v)))
    .collect()
}

/// Returns the agent settings of the fake `hermes` chats.
fn hermes_settings() -> AgentSettings {
    AgentSettings {
        enabled: true,
        kind: AgentKind::Hermes,
        hermes_profile: Some("night-desk".into()),
        ..AgentSettings::default()
    }
}

/// Collects what the driver's callbacks see, for assertions.
#[derive(Clone, Default)]
struct Seen {
    /// Holds the events the turn streamed.
    events: Arc<Mutex<Vec<AgentEvent>>>,
    /// Holds the outcomes of the drained turns.
    drained: Arc<Mutex<Vec<joseph_terminal_desktop::agent::TurnOutcome>>>,
    /// Holds the errors of the turns that could not run.
    failed: Arc<Mutex<Vec<String>>>,
}

impl Seen {
    /// Returns an empty collector.
    fn new() -> Seen {
        Seen::default()
    }

    /// Returns the event-collection closure.
    fn on_event(&self) -> impl Fn(&AgentEvent) + Send + Sync + Clone + '_ {
        let events = Arc::clone(&self.events);
        move |event: &AgentEvent| events.lock().expect("events").push(event.clone())
    }

    /// Returns the drained-turn collection closure.
    fn on_drained(&self) -> impl Fn(&joseph_terminal_desktop::agent::TurnOutcome) + '_ {
        let drained = Arc::clone(&self.drained);
        move |outcome| drained.lock().expect("drained").push(outcome.clone())
    }

    /// Returns the failure collection closure.
    fn on_failed(&self) -> impl Fn(&str) + '_ {
        let failed = Arc::clone(&self.failed);
        move |error| failed.lock().expect("failed").push(error.to_string())
    }
}

/// Checks the turn driver end to end: the streamed events match the
/// outcome's, the answer reconstructs from the deltas, and the chat
/// state lands after the turn.
#[test]
fn drive_send_streams_the_turn_and_returns_its_outcome() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", HERMES_FAKE);
    let work = tempfile::tempdir().expect("temp dir");
    let registry = SessionRegistry::new(hermes_settings());
    let runtime = registry.runtime(&hermes_settings());
    runtime
        .start("thread-1", work.path(), &parent_env(bin.path()))
        .expect("starts");
    let seen = Seen::new();
    let receipt =
        drive_send(&runtime, "thread-1", "Summarize BTC 1h", &seen.on_event()).expect("runs");
    match receipt {
        ChatSendReceipt::Ran { outcome } => {
            assert_eq!(outcome.exit_code, Some(0));
            assert_eq!(outcome.ignored_events, 0);
            let events = seen.events.lock().expect("events");
            assert_eq!(*events, outcome.events, "the stream matches the outcome");
            assert!(!events.is_empty());
            let answer: String = events
                .iter()
                .filter_map(|event| match event {
                    AgentEvent::TextDelta(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(answer, "Hello world");
        }
        other => panic!("expected a ran turn, got {other:?}"),
    }
    let state = runtime.state("thread-1").expect("state");
    assert_eq!(state.phase, ChatPhase::Idle);
    assert_eq!(state.turns, 1);
    assert!(seen.drained.lock().expect("drained").is_empty());
    assert!(seen.failed.lock().expect("failed").is_empty());
}

/// Checks the queue lifecycle through the surface: a prompt sent while
/// a turn runs joins the queue, stop ends the running turn with its
/// flag set, and the drain that follows the ran turn runs the queued
/// prompt and reports it through the turn-finished callback.
#[test]
fn the_queue_drains_after_the_turn() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", SLOW_FAKE);
    let work = tempfile::tempdir().expect("temp dir");
    let registry = SessionRegistry::new(AgentSettings {
        timeout_secs: 60,
        ..hermes_settings()
    });
    let runtime = registry.runtime(&AgentSettings {
        timeout_secs: 60,
        ..hermes_settings()
    });
    runtime
        .start("thread-1", work.path(), &parent_env(bin.path()))
        .expect("starts");
    let seen = Seen::new();
    std::thread::scope(|scope| {
        let sender = scope.spawn(|| drive_send(&runtime, "thread-1", "first", &seen.on_event()));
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
        match drive_send(&runtime, "thread-1", "second", &seen.on_event()).expect("queues") {
            ChatSendReceipt::Queued { position } => assert_eq!(position, 1),
            other => panic!("expected queued, got {other:?}"),
        }
        assert_eq!(runtime.state("thread-1").expect("state").queued, 1);
        assert!(runtime.stop("thread-1"));
        let receipt = sender
            .join()
            .expect("the sender thread")
            .expect("the first send");
        match receipt {
            ChatSendReceipt::Ran { outcome } => assert!(outcome.stopped),
            other => panic!("expected a ran turn, got {other:?}"),
        }
    });
    // The command layer drives the drain after the ran turn (on its own
    // thread); the test calls it directly for determinism.
    drain_turns(
        &runtime,
        "thread-1",
        &seen.on_event(),
        &seen.on_drained(),
        &seen.on_failed(),
    );
    let drained = seen.drained.lock().expect("drained");
    assert_eq!(drained.len(), 1, "the queued turn ran");
    assert_eq!(
        drained[0].result.as_ref().and_then(|r| r.text.as_deref()),
        Some("late answer")
    );
    // The drained turn streamed like a direct send: the sink saw
    // exactly the outcome's events (the stopped first turn streamed
    // none — the fake writes only after its sleep).
    let events = seen.events.lock().expect("events");
    assert_eq!(*events, drained[0].events, "the drain streamed the turn");
    assert!(!events.is_empty());
    drop(drained);
    assert!(seen.failed.lock().expect("failed").is_empty());
    let state = runtime.state("thread-1").expect("state");
    assert_eq!(state.phase, ChatPhase::Idle);
    assert_eq!(state.queued, 0);
    assert_eq!(state.turns, 2);
}

/// Checks a drain failure is reported, not swallowed: a queued turn
/// whose chat was forgotten surfaces through the failure callback and
/// the drain stops instead of spinning.
#[test]
fn a_drain_failure_is_reported_not_swallowed() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", SLOW_FAKE);
    let work = tempfile::tempdir().expect("temp dir");
    let registry = SessionRegistry::new(AgentSettings {
        timeout_secs: 60,
        ..hermes_settings()
    });
    let runtime = registry.runtime(&AgentSettings {
        timeout_secs: 60,
        ..hermes_settings()
    });
    runtime
        .start("thread-1", work.path(), &parent_env(bin.path()))
        .expect("starts");
    let seen = Seen::new();
    std::thread::scope(|scope| {
        let sender = scope.spawn(|| drive_send(&runtime, "thread-1", "first", &seen.on_event()));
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
            drive_send(&runtime, "thread-1", "second", &seen.on_event()).expect("queues"),
            ChatSendReceipt::Queued { position: 1 }
        ));
        assert!(runtime.stop("thread-1"));
        match sender
            .join()
            .expect("the sender thread")
            .expect("the first send")
        {
            ChatSendReceipt::Ran { outcome } => assert!(outcome.stopped),
            other => panic!("expected a ran turn, got {other:?}"),
        }
    });
    assert!(runtime.forget("thread-1"));
    drain_turns(
        &runtime,
        "thread-1",
        &seen.on_event(),
        &seen.on_drained(),
        &seen.on_failed(),
    );
    assert!(seen.drained.lock().expect("drained").is_empty());
    // No turn ran, so nothing streamed: the failure lands before a
    // process exists.
    assert!(seen.events.lock().expect("events").is_empty());
    let failed = seen.failed.lock().expect("failed");
    assert_eq!(failed.len(), 1);
    assert!(failed[0].contains("has not been started"), "{}", failed[0]);
}

/// Checks the runtime's gates surface through the driver: a chat that
/// was not started, an empty prompt and an oversized one.
#[test]
fn drive_send_surfaces_the_runtime_gates() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", HERMES_FAKE);
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = SessionRegistry::new(hermes_settings()).runtime(&hermes_settings());
    let seen = Seen::new();
    assert!(matches!(
        drive_send(&runtime, "thread-1", "hi", &seen.on_event()),
        Err(AgentError::NotStarted(_))
    ));
    runtime
        .start("thread-1", work.path(), &parent_env(bin.path()))
        .expect("starts");
    assert!(matches!(
        drive_send(&runtime, "thread-1", "", &seen.on_event()),
        Err(AgentError::BadPrompt)
    ));
    let huge = "x".repeat(MAX_PROMPT_BYTES + 1);
    assert!(matches!(
        drive_send(&runtime, "thread-1", &huge, &seen.on_event()),
        Err(AgentError::BadPrompt)
    ));
    // The chat id boundary is the folder's, before the runtime sees it.
    assert!(matches!(
        chat_workdir(work.path(), "../escape"),
        Err(AgentError::BadChatId(_))
    ));
}

/// Checks the registry's rebuild semantics with a hosted chat: the
/// settings change swaps in a runtime with no chats, while the runtime
/// in flight keeps the chat it was hosting (a running turn lands there).
#[test]
fn the_registry_rebuild_drops_the_chat_maps() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", HERMES_FAKE);
    let work = tempfile::tempdir().expect("temp dir");
    let env = parent_env(bin.path());
    let registry = SessionRegistry::new(hermes_settings());
    let hosted = registry.runtime(&hermes_settings());
    hosted.start("thread-1", work.path(), &env).expect("starts");
    assert!(hosted.state("thread-1").is_some());
    let changed = AgentSettings {
        timeout_secs: 301,
        ..hermes_settings()
    };
    let fresh = registry.runtime(&changed);
    assert!(!Arc::ptr_eq(&hosted, &fresh));
    assert!(
        fresh.state("thread-1").is_none(),
        "the rebuilt runtime hosts no chats"
    );
    assert!(
        hosted.state("thread-1").is_some(),
        "the runtime in flight keeps its chats"
    );
}

/// Checks the environment policy holds through the surface: the turn
/// re-filters the parent snapshot, so Joseph's and Hermes's own
/// variables never reach the CLI while the allowlist does.
#[test]
fn the_environment_policy_holds_through_the_surface() {
    let _serial = serial();
    let bin = tempfile::tempdir().expect("temp dir");
    install(bin.path(), "hermes", HERMES_FAKE);
    let work = tempfile::tempdir().expect("temp dir");
    let runtime = SessionRegistry::new(hermes_settings()).runtime(&hermes_settings());
    let mut parent = parent_env(bin.path());
    parent.push((OsString::from("HERMES_YOLO_MODE"), OsString::from("1")));
    parent.push((OsString::from("HERMES_INTERACTIVE"), OsString::from("1")));
    runtime
        .start("thread-1", work.path(), &parent)
        .expect("starts");
    let seen = Seen::new();
    let outcome = match drive_send(&runtime, "thread-1", "hi", &seen.on_event()).expect("runs") {
        ChatSendReceipt::Ran { outcome } => outcome,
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
    ] {
        assert!(
            !outcome.stderr.contains(leaked),
            "leaked {leaked}: {}",
            outcome.stderr
        );
    }
}
