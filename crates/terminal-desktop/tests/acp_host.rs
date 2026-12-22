// SPDX-License-Identifier: MIT
//! ACP hosting tests with a fake `hermes acp` binary that speaks the
//! protocol on stdio: newline-delimited JSON-RPC, the documented
//! handshake, sessions, the turn stream and the approval ask. The
//! process-level tests need POSIX shells; the policy, parsing and
//! fail-closed logic is unit-tested inside the module itself.

#![cfg(unix)]

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use joseph_terminal_desktop::agent::{
    AcpChatPhase, AcpError, AcpEvent, AcpHost, AcpInfoUpdate, AcpResolution, AcpServerLifecycle,
    AcpSink, AgentEvent, AgentKind, AgentSettings,
};

/// The fake `hermes acp`: logs its argv and environment to stderr (the
/// host captures them), every frame it receives to `acp-log.txt` in its
/// working folder (the host's server folder), answers the handshake,
/// sessions and management RPCs, and runs one scripted turn per prompt:
/// a text chunk, a tool call, a usage update, then the approval ask
/// (id 7) — the turn finishes with the host's answer. A prompt whose
/// text is `die` exits the process (the server-death tests), as does a
/// `session/cancel` while the ask waits.
const FAKE_HERMES: &str = r#"#!/bin/sh
echo "args:$*" >&2
env | sort | sed 's/^/env:/' >&2
LOG=acp-log.txt
# A fresh session id per `session/new`, like the real agent's: the
# count lives in the working folder, and the turn addresses the newest.
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$LOG"
  case "$line" in
    *'"text":"die"'*) exit 0 ;;
  esac
  method=$(printf '%s' "$line" | sed -n 's/.*"method":"\([^"]*\)".*/\1/p')
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$method" in
    initialize)
      printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{"protocolVersion":1,"agentInfo":{"name":"hermes-agent","version":"1.0.8-fake"},"agentCapabilities":{}}}'
      ;;
    session/new)
      n=$(cat ses-count 2>/dev/null || echo 0)
      n=$((n+1))
      echo "$n" > ses-count
      printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{"sessionId":"ses-'"$n"'"}}'
      ;;
    session/load)
      if [ -f know-session ]; then
        printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{"sessionId":"ses-1"}}'
      else
        printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":null}'
      fi
      ;;
    session/close)
      printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{}}'
      ;;
    session/set_mode)
      printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{}}'
      ;;
    session/cancel)
      exit 0
      ;;
    session/prompt)
      # Address the session the prompt names when there is one newest;
      # the count lives in the working folder (no quote literals here:
      # the fake carries none).
      ses=$(cat ses-count 2>/dev/null || echo 1)
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'"$ses"'","update":{"sessionUpdate":"agent_message_chunk","content":[{"type":"text","text":"On it. "}]}}}'
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'"$ses"'","update":{"sessionUpdate":"tool_call","toolCallId":"perm-check-1","kind":"execute","title":"terminal: rm -r junk","rawInput":{"command":"rm -r junk","description":"recursive delete"}}}}'
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'"$ses"'","update":{"sessionUpdate":"usage_update","used":100,"size":8000}}}'
      printf '%s\n' '{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"sessionId":"ses-'"$ses"'","toolCall":{"toolCallId":"perm-check-1","kind":"execute","status":"pending","title":"terminal: rm -r junk","rawInput":{"command":"rm -r junk","description":"recursive delete"}},"options":[{"optionId":"allow_once","kind":"allow_once","name":"Allow once"},{"optionId":"allow_session","kind":"allow_always","name":"Allow for session"},{"optionId":"deny","kind":"reject_once","name":"Deny"},{"optionId":"deny_always","kind":"reject_always","name":"Deny always"}]}}'
      while IFS= read -r answer; do
        printf '%s\n' "$answer" >> "$LOG"
        case "$answer" in
          *'"id":7'*) break ;;
          *'"method":"session/cancel"'*) exit 0 ;;
        esac
      done
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'"$ses"'","update":{"sessionUpdate":"tool_call_update","toolCallId":"perm-check-1","status":"completed","content":[{"type":"content","text":"done"}]}}}'
      printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{"stopReason":"end_turn","usage":{"inputTokens":10,"outputTokens":5,"totalTokens":15}}}'
      ;;
    *)
      printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"error":{"code":-32601,"message":"the client does not support it"}}'
      ;;
  esac
done
"#;

/// The wait budget of one test step (the fake answers instantly; the
/// budgets only catch a deadlock).
const WAIT: Duration = Duration::from_secs(10);

/// Writes the executable fake `hermes` into `dir` and returns its path.
fn install_fake(dir: &Path) -> PathBuf {
    let path = dir.join("hermes");
    fs::write(&path, FAKE_HERMES).expect("writes the fake");
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
    path
}

/// Returns a parent environment with the platform basics and the
/// variables that must never reach the server (Joseph's own and
/// Hermes's guardrail switches).
fn parent_env() -> Vec<(OsString, OsString)> {
    [
        ("PATH", "/usr/bin:/bin"),
        ("HOME", "/home/trader"),
        ("LANG", "en_US.UTF-8"),
        ("JOSEPH_MARKET_TOKEN", "market-secret"),
        ("JOSEPH_EXECUTION_TOKEN", "execution-secret"),
        ("HERMES_YOLO_MODE", "1"),
        ("HERMES_INTERACTIVE", "1"),
        ("HERMES_GATEWAY_SESSION", "1"),
    ]
    .into_iter()
    .map(|(k, v)| (OsString::from(k), OsString::from(v)))
    .collect()
}

/// Returns a host over the fake `hermes`: the bridge on, the hermes
/// backend, a validated profile, the server folder `server_dir` and a
/// sink collecting every event.
fn host_over(fake: &Path, server_dir: &Path, events: Arc<Mutex<Vec<AcpEvent>>>) -> Arc<AcpHost> {
    let sink: AcpSink = Arc::new(move |event| {
        events.lock().expect("events").push(event.clone());
    });
    Arc::new(AcpHost::new(
        AgentSettings {
            enabled: true,
            kind: AgentKind::Hermes,
            hermes_profile: Some("test-prof".into()),
            binary: Some(fake.to_path_buf()),
            timeout_secs: 30,
        },
        server_dir.to_path_buf(),
        parent_env(),
        sink,
    ))
}

/// Waits until `events` carries an event `predicate` matches, or the
/// budget runs out.
fn wait_for(
    events: &Mutex<Vec<AcpEvent>>,
    predicate: impl Fn(&AcpEvent) -> bool,
) -> Option<AcpEvent> {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        if let Some(found) = events.lock().expect("events").iter().find(|e| predicate(e)) {
            return Some(found.clone());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

/// Returns the frames the fake logged, one per line.
fn logged_frames(server_dir: &Path) -> Vec<String> {
    let path = server_dir.join("acp-log.txt");
    fs::read_to_string(&path)
        .expect("the fake logged its frames")
        .lines()
        .map(str::to_string)
        .collect()
}

/// Runs one full turn end to end: the handshake, the session, the turn
/// stream, the approval ask, the panel's decision on the wire and the
/// receipt — for both the allow and the deny path.
fn turn_with_decision(option_id: &str) {
    let bin = tempfile::tempdir().expect("temp dir");
    let fake = install_fake(bin.path());
    let server_dir = tempfile::tempdir().expect("temp dir");
    let chats = tempfile::tempdir().expect("temp dir");
    let events: Arc<Mutex<Vec<AcpEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let host = host_over(&fake, server_dir.path(), Arc::clone(&events));

    // The start: the server spawns, the handshake completes, the
    // session is created in the chat's folder.
    let workdir = chats.path().join("t-1");
    let state = host.start("t-1", &workdir).expect("the chat starts");
    assert_eq!(state.session_id, "ses-1");
    assert_eq!(state.phase, AcpChatPhase::Idle);
    assert_eq!(state.workdir, workdir);
    let status = host.status();
    assert!(status.server_running);
    assert_eq!(status.server_generation, 1);
    assert_eq!(
        status
            .agent
            .as_ref()
            .and_then(|agent| agent.version.as_deref()),
        Some("1.0.8-fake")
    );

    // The turn: `send` blocks on the agent while the reader thread
    // streams; the approval ask pauses the deadline and waits on the
    // "user".
    let (tx, rx) = mpsc::channel();
    let turn_host = Arc::clone(&host);
    std::thread::spawn(move || {
        tx.send(turn_host.send("t-1", "run rm -r junk"))
            .expect("sends");
    });
    let ask = wait_for(&events, |event| {
        matches!(event, AcpEvent::PermissionRequest { .. })
    })
    .expect("the approval ask arrives");
    let AcpEvent::PermissionRequest { chat_id, request } = ask else {
        unreachable!("just matched")
    };
    assert_eq!(chat_id, "t-1");
    assert_eq!(request.command.as_deref(), Some("rm -r junk"));
    assert_eq!(request.description.as_deref(), Some("recursive delete"));
    assert_eq!(request.tool_call_id, "perm-check-1");
    let offered: Vec<&str> = request
        .options
        .iter()
        .map(|option| option.option_id.as_str())
        .collect();
    assert_eq!(
        offered,
        ["allow_once", "allow_session", "deny", "deny_always"]
    );
    // The phase shows the card waiting on the user.
    assert_eq!(
        host.state("t-1").expect("state").phase,
        AcpChatPhase::AwaitingApproval
    );

    // The panel's decision goes back on the wire.
    host.respond("t-1", request.request_id, option_id)
        .expect("the decision is accepted");
    assert!(
        wait_for(&events, |event| matches!(
            event,
            AcpEvent::PermissionResolved {
                resolution: AcpResolution::User { .. },
                ..
            }
        ))
        .is_some()
    );

    // The turn finishes: the receipt, the synthesized result event.
    let receipt = rx
        .recv_timeout(WAIT)
        .expect("the turn finishes")
        .expect("runs");
    assert_eq!(receipt.stop_reason, "end_turn");
    let usage = receipt.usage.expect("usage");
    assert_eq!(usage.input, Some(10));
    assert_eq!(usage.output, Some(5));
    assert_eq!(usage.total, Some(15));

    // The stream: the text chunk, the tool call and its result, the
    // usage update and the result event.
    assert!(
        wait_for(&events, |event| matches!(
            event,
            AcpEvent::TurnEvent {
                event: AgentEvent::TextDelta(text),
                ..
            } if text == "On it. "
        ))
        .is_some()
    );
    assert!(
        wait_for(&events, |event| matches!(
            event,
            AcpEvent::TurnEvent {
                event: AgentEvent::ToolUse { name, .. },
                ..
            } if name == "terminal: rm -r junk"
        ))
        .is_some()
    );
    assert!(
        wait_for(&events, |event| matches!(
            event,
            AcpEvent::TurnEvent {
                event: AgentEvent::ToolResult { output, is_error, .. },
                ..
            } if output.as_deref() == Some("done") && !is_error
        ))
        .is_some()
    );
    assert!(
        wait_for(&events, |event| matches!(
            event,
            AcpEvent::TurnEvent {
                event: AgentEvent::Result(_),
                ..
            }
        ))
        .is_some()
    );
    assert!(
        wait_for(&events, |event| matches!(
            event,
            AcpEvent::Info {
                update: AcpInfoUpdate::Usage(usage),
                ..
            } if usage.used == 100 && usage.size == 8000
        ))
        .is_some()
    );

    // The chat state after the turn.
    let state = host.state("t-1").expect("state");
    assert_eq!(state.phase, AcpChatPhase::Idle);
    assert_eq!(state.turns, 1);
    assert_eq!(state.pending_permissions, 0);

    // The decision on the wire: a selection with the chosen id.
    let frames = logged_frames(server_dir.path());
    let decision = frames
        .iter()
        .find(|frame| frame.contains("\"id\":7") && frame.contains("\"result\""))
        .expect("the decision frame was logged");
    assert!(
        decision.contains(&format!("\"optionId\":\"{option_id}\"")),
        "{decision}"
    );
    assert!(decision.contains("\"outcome\":\"selected\""), "{decision}");

    // The spawn policy: the profile flag before the subcommand, never
    // a guardrail switch, and neither Joseph's nor Hermes's variables.
    let stderr = host.status().stderr_tail;
    assert!(stderr.contains("args:-p test-prof acp"), "{stderr}");
    assert!(!stderr.contains("yolo"), "{stderr}");
    assert!(!stderr.contains("env:HERMES_"), "{stderr}");
    assert!(!stderr.contains("env:JOSEPH_"), "{stderr}");
    assert!(stderr.contains("env:PATH="), "{stderr}");
}

/// Checks the allow path end to end (see [`turn_with_decision`]).
#[test]
fn an_allowed_turn_runs_end_to_end() {
    turn_with_decision("allow_once");
}

/// Checks the deny path end to end: the decision is a selection with
/// the deny id, exactly as Hermes maps it.
#[test]
fn a_denied_turn_ends_the_turn_end_to_end() {
    turn_with_decision("deny");
}

/// Checks the approval surface is chat-scoped and fail-closed against
/// the panel itself: a wrong chat's answer and an unoffered option are
/// rejected leaving the card open; the right answer closes it, and a
/// second answer is not pending.
#[test]
fn decisions_are_chat_scoped_and_validated() {
    let bin = tempfile::tempdir().expect("temp dir");
    let fake = install_fake(bin.path());
    let server_dir = tempfile::tempdir().expect("temp dir");
    let chats = tempfile::tempdir().expect("temp dir");
    let events: Arc<Mutex<Vec<AcpEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let host = host_over(&fake, server_dir.path(), Arc::clone(&events));
    host.start("t-1", &chats.path().join("t-1"))
        .expect("starts");

    let (tx, rx) = mpsc::channel();
    let turn_host = Arc::clone(&host);
    std::thread::spawn(move || {
        tx.send(turn_host.send("t-1", "run rm -r junk"))
            .expect("sends");
    });
    let ask = wait_for(
        &events,
        |event| matches!(event, AcpEvent::PermissionRequest { chat_id, .. } if chat_id == "t-1"),
    )
    .expect("the ask arrives for t-1");
    let AcpEvent::PermissionRequest { request, .. } = ask else {
        unreachable!("just matched")
    };
    // Another chat's answer: rejected, the card stays open. (The chat
    // need not exist: the check is the request's chat against the
    // answer's, fail-closed.)
    assert!(host.respond("t-2", request.request_id, "deny").is_err());
    // An unoffered option: rejected, the card stays open.
    assert!(
        host.respond("t-1", request.request_id, "allow_forever")
            .is_err()
    );
    // The right answer: accepted.
    host.respond("t-1", request.request_id, "deny_always")
        .expect("accepted");
    // A second answer to the same request: not pending.
    assert!(host.respond("t-1", request.request_id, "deny").is_err());
    let _ = rx.recv_timeout(WAIT);
}

/// Checks the server-death paths: a turn in flight reports the server
/// gone, and the next start re-attaches — `session/load` when the
/// agent still knows the session, a fresh `session/new` when it does
/// not.
#[test]
fn server_death_resolves_and_reattaches() {
    let bin = tempfile::tempdir().expect("temp dir");
    let fake = install_fake(bin.path());
    let server_dir = tempfile::tempdir().expect("temp dir");
    let chats = tempfile::tempdir().expect("temp dir");
    let events: Arc<Mutex<Vec<AcpEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let host = host_over(&fake, server_dir.path(), Arc::clone(&events));
    host.start("t-1", &chats.path().join("t-1"))
        .expect("starts");
    let generation = host.status().server_generation;

    // The turn in flight when the server dies: the receipt is the
    // server-gone error.
    let died = host.send("t-1", "die").expect_err("the server dies");
    assert!(matches!(died, AcpError::ServerGone), "{died:?}");
    assert!(
        wait_for(&events, |event| matches!(
            event,
            AcpEvent::Server(AcpServerLifecycle::Gone { .. })
        ))
        .is_some()
    );

    // Re-attach when the agent still knows the session.
    fs::write(server_dir.path().join("know-session"), "").expect("marks the session known");
    let state = host
        .start("t-1", &chats.path().join("t-1"))
        .expect("re-attaches");
    assert!(state.reattached);
    assert_eq!(state.session_id, "ses-1");
    assert_eq!(state.server_generation, generation + 1);

    // A fresh session when the agent no longer knows it.
    fs::remove_file(server_dir.path().join("know-session")).expect("forgets");
    let died = host.send("t-1", "die").expect_err("the server dies again");
    assert!(matches!(died, AcpError::ServerGone), "{died:?}");
    let state = host
        .start("t-1", &chats.path().join("t-1"))
        .expect("starts fresh");
    assert!(state.reattached);
    // The fake counts its sessions in the server folder, which outlives
    // the respawn: the fresh one is the second session.
    assert_eq!(state.session_id, "ses-2");
}

/// Checks the cancel path: stopping a chat whose card waits sends the
/// protocol's cancel (the fake exits on it) and resolves the card as
/// gone.
#[test]
fn cancel_resolves_an_open_card() {
    let bin = tempfile::tempdir().expect("temp dir");
    let fake = install_fake(bin.path());
    let server_dir = tempfile::tempdir().expect("temp dir");
    let chats = tempfile::tempdir().expect("temp dir");
    let events: Arc<Mutex<Vec<AcpEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let host = host_over(&fake, server_dir.path(), Arc::clone(&events));
    host.start("t-1", &chats.path().join("t-1"))
        .expect("starts");
    let (tx, rx) = mpsc::channel();
    let turn_host = Arc::clone(&host);
    std::thread::spawn(move || {
        tx.send(turn_host.send("t-1", "run rm -r junk"))
            .expect("sends");
    });
    wait_for(
        &events,
        |event| matches!(event, AcpEvent::PermissionRequest { chat_id, .. } if chat_id == "t-1"),
    )
    .expect("the ask arrives");
    assert!(host.cancel("t-1"), "the chat had something to cancel");
    assert!(
        wait_for(&events, |event| matches!(
            event,
            AcpEvent::PermissionResolved {
                resolution: AcpResolution::ServerGone,
                ..
            }
        ))
        .is_some()
    );
    let _ = rx.recv_timeout(WAIT);
}
