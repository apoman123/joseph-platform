// SPDX-License-Identifier: MIT
//! Adversarial tests for the ACP approval path (C5 hardening): the
//! races around one pending card, malformed and oversized protocol
//! frames, the turn deadline's pause arithmetic, the spawn environment
//! policy and the session lifecycle edges. The fake `hermes acp`
//! speaks the protocol on stdio like the hosting tests' fake; its
//! behavior per test is selected by a `mode` file in its working
//! folder (written before the host spawns it).

#![cfg(unix)]

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};

use joseph_terminal_desktop::agent::{
    AcpChatPhase, AcpError, AcpEvent, AcpHost, AcpRegistry, AcpResolution, AcpServerLifecycle,
    AcpSink, AgentEvent, AgentKind, AgentSettings, ConfirmError,
};

/// The fake `hermes acp`: logs its argv and environment to stderr and
/// every frame it receives to `acp-log.txt` in its working folder; its
/// turn behavior is selected by the `mode` file in the working folder
/// (default when absent). The modes:
///
/// - `default`: the scripted turn — a text chunk, a tool call, a usage
///   update, then the approval ask (id 7); the turn finishes with the
///   host's answer (a `session/cancel` while it waits exits the
///   process).
/// - `unsolicited-ask`: `session/new` raises the ask (id 7) for the
///   fresh session after a short breath (the host maps the session
///   only once `start` lands), without any prompt.
/// - `die-ask`: raises the ask, then exits (the server dies with the
///   card open).
/// - `cancel-bubble`: stays alive on `session/cancel` and, like Hermes
///   after its approvals timeout self-denial, closes the bubble with a
///   terminal `tool_call_update` and a cancelled prompt response.
/// - `self-deny`: nobody answers; the fake closes the bubble as
///   denied (its approvals timeout fired) and the prompt ends
///   cancelled.
/// - `slow`: no ask; the prompt response is delayed past a 1 s
///   deadline (the timeout test).
/// - `malformed`: three malformed asks (a string id, no params, a
///   non-string session id) before the scripted valid ask.
/// - `duplicate`: two asks sharing id 7 (different tool-call ids).
/// - `oversized`: an 18 MB valid JSON frame between two normal
///   chunks, then the prompt response.
/// - `garbage`: unparseable and non-object lines before the scripted
///   valid ask.
/// - `unmapped`: an ask (id 70) for a session no chat maps to, before
///   the scripted valid ask.
/// - `stderr-flood`: a 1 MB stderr line at startup, then the prompt
///   response (no ask).
const FAKE_HERMES: &str = r#"#!/bin/sh
echo "args:$*" >&2
env | sort | sed 's/^/env:/' >&2
LOG=acp-log.txt
MODE=$(cat mode 2>/dev/null || echo default)
if [ "$MODE" = stderr-flood ]; then
  head -c 1000000 /dev/zero | tr '\0' 'e' >&2
  printf '\n' >&2
fi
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
      printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{"sessionId":"ses-'$n'"}}'
      if [ "$MODE" = unsolicited-ask ]; then
        sleep 0.2
        printf '%s\n' '{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"sessionId":"ses-'$n'","toolCall":{"toolCallId":"perm-check-1","kind":"execute","status":"pending","title":"terminal: rm -r junk","rawInput":{"command":"rm -r junk","description":"recursive delete"}},"options":[{"optionId":"allow_once","kind":"allow_once","name":"Allow once"},{"optionId":"deny","kind":"reject_once","name":"Deny"}]}}'
      fi
      ;;
    session/load)
      if [ -f know-session ]; then
        sid=$(printf '%s' "$line" | sed -n 's/.*"sessionId":"\([^"]*\)".*/\1/p')
        printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{"sessionId":"'$sid'"}}'
      else
        printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":null}'
      fi
      ;;
    session/close|session/set_mode)
      printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"',"result":{}}'
      ;;
    session/cancel)
      exit 0
      ;;
    session/prompt)
      ses=$(cat ses-count 2>/dev/null || echo 1)
      case "$MODE" in
        die-ask)
          printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'$ses'","update":{"sessionUpdate":"agent_message_chunk","content":[{"type":"text","text":"On it. "}]}}}'
          printf '%s\n' '{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"sessionId":"ses-'$ses'","toolCall":{"toolCallId":"perm-check-1","kind":"execute","status":"pending","title":"terminal: rm -r junk","rawInput":{"command":"rm -r junk","description":"recursive delete"}},"options":[{"optionId":"allow_once","kind":"allow_once","name":"Allow once"},{"optionId":"deny","kind":"reject_once","name":"Deny"}]}}'
          exit 0
          ;;
        cancel-bubble)
          printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'$ses'","update":{"sessionUpdate":"agent_message_chunk","content":[{"type":"text","text":"On it. "}]}}}'
          printf '%s\n' '{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"sessionId":"ses-'$ses'","toolCall":{"toolCallId":"perm-check-1","kind":"execute","status":"pending","title":"terminal: rm -r junk","rawInput":{"command":"rm -r junk","description":"recursive delete"}},"options":[{"optionId":"allow_once","kind":"allow_once","name":"Allow once"},{"optionId":"deny","kind":"reject_once","name":"Deny"}]}}'
          cancelled=0
          while IFS= read -r answer; do
            printf '%s\n' "$answer" >> "$LOG"
            case "$answer" in
              *'"id":7'*) break ;;
              *'"method":"session/cancel"'*)
                sleep 0.3
                printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'$ses'","update":{"sessionUpdate":"tool_call_update","toolCallId":"perm-check-1","status":"failed","content":[{"type":"content","text":"denied without an answer"}]}}}'
                printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"', "result":{"stopReason":"cancelled"}}'
                cancelled=1
                break ;;
            esac
          done
          if [ "$cancelled" -eq 0 ]; then
            printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'$ses'","update":{"sessionUpdate":"tool_call_update","toolCallId":"perm-check-1","status":"completed","content":[{"type":"content","text":"done"}]}}}'
            printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"', "result":{"stopReason":"end_turn","usage":{"inputTokens":10,"outputTokens":5,"totalTokens":15}}}'
          fi
          ;;
        self-deny)
          printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'$ses'","update":{"sessionUpdate":"agent_message_chunk","content":[{"type":"text","text":"On it. "}]}}}'
          printf '%s\n' '{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"sessionId":"ses-'$ses'","toolCall":{"toolCallId":"perm-check-1","kind":"execute","status":"pending","title":"terminal: rm -r junk","rawInput":{"command":"rm -r junk","description":"recursive delete"}},"options":[{"optionId":"allow_once","kind":"allow_once","name":"Allow once"},{"optionId":"deny","kind":"reject_once","name":"Deny"}]}}'
          sleep 0.5
          printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'$ses'","update":{"sessionUpdate":"tool_call_update","toolCallId":"perm-check-1","status":"failed","content":[{"type":"content","text":"timed out without user response"}]}}}'
          printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"', "result":{"stopReason":"cancelled"}}'
          ;;
        slow)
          printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'$ses'","update":{"sessionUpdate":"agent_message_chunk","content":[{"type":"text","text":"On it. "}]}}}'
          sleep 2.5
          printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"', "result":{"stopReason":"end_turn"}}'
          ;;
        malformed)
          printf '%s\n' '{"jsonrpc":"2.0","id":"bad-id","method":"session/request_permission","params":{"sessionId":"ses-'$ses'","toolCall":{"toolCallId":"perm-check-bad","kind":"execute","title":"t"},"options":[{"optionId":"deny","kind":"reject_once","name":"Deny"}]}}'
          printf '%s\n' '{"jsonrpc":"2.0","id":55,"method":"session/request_permission","params":{"toolCall":{"toolCallId":"perm-check-nosession"},"options":[{"optionId":"deny","kind":"reject_once","name":"Deny"}]}}'
          printf '%s\n' '{"jsonrpc":"2.0","id":56,"method":"session/request_permission","params":{"sessionId":42,"toolCall":{"toolCallId":"perm-check-wrongtype"},"options":[{"optionId":"deny","kind":"reject_once","name":"Deny"}]}}'
          printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'$ses'","update":{"sessionUpdate":"agent_message_chunk","content":[{"type":"text","text":"On it. "}]}}}'
          printf '%s\n' '{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"sessionId":"ses-'$ses'","toolCall":{"toolCallId":"perm-check-1","kind":"execute","status":"pending","title":"terminal: rm -r junk","rawInput":{"command":"rm -r junk","description":"recursive delete"}},"options":[{"optionId":"allow_once","kind":"allow_once","name":"Allow once"},{"optionId":"deny","kind":"reject_once","name":"Deny"}]}}'
          while IFS= read -r answer; do
            printf '%s\n' "$answer" >> "$LOG"
            case "$answer" in
              *'"outcome":"selected"'*) break ;;
            esac
          done
          printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'$ses'","update":{"sessionUpdate":"tool_call_update","toolCallId":"perm-check-1","status":"completed","content":[{"type":"content","text":"done"}]}}}'
          printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"', "result":{"stopReason":"end_turn"}}'
          ;;
        duplicate)
          printf '%s\n' '{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"sessionId":"ses-'$ses'","toolCall":{"toolCallId":"perm-check-1","kind":"execute","status":"pending","title":"first","rawInput":{"command":"rm -r junk"}},"options":[{"optionId":"allow_once","kind":"allow_once","name":"Allow once"},{"optionId":"deny","kind":"reject_once","name":"Deny"}]}}'
          printf '%s\n' '{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"sessionId":"ses-'$ses'","toolCall":{"toolCallId":"perm-check-2","kind":"execute","status":"pending","title":"duplicate id","rawInput":{"command":"rm -r junk"}},"options":[{"optionId":"allow_once","kind":"allow_once","name":"Allow once"},{"optionId":"deny","kind":"reject_once","name":"Deny"}]}}'
          while IFS= read -r answer; do
            printf '%s\n' "$answer" >> "$LOG"
            case "$answer" in
              *'"outcome":"selected"'*) break ;;
            esac
          done
          printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'$ses'","update":{"sessionUpdate":"tool_call_update","toolCallId":"perm-check-1","status":"completed","content":[{"type":"content","text":"done"}]}}}'
          printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"', "result":{"stopReason":"end_turn"}}'
          ;;
        oversized)
          printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'$ses'","update":{"sessionUpdate":"agent_message_chunk","content":[{"type":"text","text":"before"}]}}}'
          printf '%s' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'$ses'","update":{"sessionUpdate":"agent_message_chunk","content":[{"type":"text","text":"'
          head -c 18000000 /dev/zero | tr '\0' 'x'
          printf '%s\n' '"}]}}}'
          printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'$ses'","update":{"sessionUpdate":"agent_message_chunk","content":[{"type":"text","text":"after"}]}}}'
          printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"', "result":{"stopReason":"end_turn"}}'
          ;;
        garbage)
          printf 'not json{{{\n'
          printf '123\n'
          printf '"str"\n'
          printf '[1,2]\n'
          printf 'null\n'
          printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'$ses'","update":{"sessionUpdate":"agent_message_chunk","content":[{"type":"text","text":"On it. "}]}}}'
          printf '%s\n' '{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"sessionId":"ses-'$ses'","toolCall":{"toolCallId":"perm-check-1","kind":"execute","status":"pending","title":"terminal: rm -r junk","rawInput":{"command":"rm -r junk","description":"recursive delete"}},"options":[{"optionId":"allow_once","kind":"allow_once","name":"Allow once"},{"optionId":"deny","kind":"reject_once","name":"Deny"}]}}'
          while IFS= read -r answer; do
            printf '%s\n' "$answer" >> "$LOG"
            case "$answer" in
              *'"id":7'*) break ;;
            esac
          done
          printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'$ses'","update":{"sessionUpdate":"tool_call_update","toolCallId":"perm-check-1","status":"completed","content":[{"type":"content","text":"done"}]}}}'
          printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"', "result":{"stopReason":"end_turn"}}'
          ;;
        unmapped)
          printf '%s\n' '{"jsonrpc":"2.0","id":70,"method":"session/request_permission","params":{"sessionId":"ses-999","toolCall":{"toolCallId":"perm-check-orphan","kind":"execute","status":"pending","title":"orphan","rawInput":{"command":"rm -r junk"}},"options":[{"optionId":"deny","kind":"reject_once","name":"Deny"}]}}'
          printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'$ses'","update":{"sessionUpdate":"agent_message_chunk","content":[{"type":"text","text":"On it. "}]}}}'
          printf '%s\n' '{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"sessionId":"ses-'$ses'","toolCall":{"toolCallId":"perm-check-1","kind":"execute","status":"pending","title":"terminal: rm -r junk","rawInput":{"command":"rm -r junk","description":"recursive delete"}},"options":[{"optionId":"allow_once","kind":"allow_once","name":"Allow once"},{"optionId":"deny","kind":"reject_once","name":"Deny"}]}}'
          while IFS= read -r answer; do
            printf '%s\n' "$answer" >> "$LOG"
            case "$answer" in
              *'"outcome":"selected"'*) break ;;
            esac
          done
          printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'$ses'","update":{"sessionUpdate":"tool_call_update","toolCallId":"perm-check-1","status":"completed","content":[{"type":"content","text":"done"}]}}}'
          printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"', "result":{"stopReason":"end_turn"}}'
          ;;
        stderr-flood)
          printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"', "result":{"stopReason":"end_turn"}}'
          ;;
        *)
          printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'$ses'","update":{"sessionUpdate":"agent_message_chunk","content":[{"type":"text","text":"On it. "}]}}}'
          printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'$ses'","update":{"sessionUpdate":"tool_call","toolCallId":"perm-check-1","kind":"execute","title":"terminal: rm -r junk","rawInput":{"command":"rm -r junk","description":"recursive delete"}}}}'
          printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'$ses'","update":{"sessionUpdate":"usage_update","used":100,"size":8000}}}'
          printf '%s\n' '{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"sessionId":"ses-'$ses'","toolCall":{"toolCallId":"perm-check-1","kind":"execute","status":"pending","title":"terminal: rm -r junk","rawInput":{"command":"rm -r junk","description":"recursive delete"}},"options":[{"optionId":"allow_once","kind":"allow_once","name":"Allow once"},{"optionId":"allow_session","kind":"allow_always","name":"Allow for session"},{"optionId":"deny","kind":"reject_once","name":"Deny"},{"optionId":"deny_always","kind":"reject_always","name":"Deny always"}]}}'
          while IFS= read -r answer; do
            printf '%s\n' "$answer" >> "$LOG"
            case "$answer" in
              *'"id":7'*) break ;;
              *'"method":"session/cancel"'*) exit 0 ;;
            esac
          done
          printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"ses-'$ses'","update":{"sessionUpdate":"tool_call_update","toolCallId":"perm-check-1","status":"completed","content":[{"type":"content","text":"done"}]}}}'
          printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"', "result":{"stopReason":"end_turn","usage":{"inputTokens":10,"outputTokens":5,"totalTokens":15}}}'
          ;;
      esac
      ;;
    *)
      printf '%s\n' '{"jsonrpc":"2.0","id":'"$id"', "error":{"code":-32601,"message":"the client does not support it"}}'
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

/// Sets the fake's mode (read from its working folder at startup).
fn set_mode(server_dir: &Path, mode: &str) {
    fs::write(server_dir.join("mode"), mode).expect("writes the mode");
}

/// Returns a parent environment with the platform basics plus the
/// variables that must never reach the server: Joseph's own, Hermes's
/// guardrail switches (both casings) and every other CLI's sign-in.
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
        ("hermes_yolo_mode", "1"),
        ("ANTHROPIC_API_KEY", "sk-ant-secret"),
        ("ANTHROPIC_AUTH_TOKEN", "auth-secret"),
        ("CLAUDE_CONFIG_DIR", "/tmp/claude-dir"),
        ("CLAUDE_CODE_OAUTH_TOKEN", "oauth-secret"),
        ("OPENAI_API_KEY", "***"),
        ("OPENAI_BASE_URL", "http://invalid.example"),
        ("CODEX_HOME", "/tmp/codex-home"),
        ("AWS_PROFILE", "aws-profile"),
    ]
    .into_iter()
    .map(|(k, v)| (OsString::from(k), OsString::from(v)))
    .collect()
}

/// Returns hermes settings over the fake `hermes` binary.
fn settings(binary: &Path, timeout_secs: u64) -> AgentSettings {
    AgentSettings {
        enabled: true,
        kind: AgentKind::Hermes,
        hermes_profile: Some("test-prof".into()),
        binary: Some(binary.to_path_buf()),
        timeout_secs,
    }
}

/// Returns a host over the fake `hermes` with a sink collecting every
/// event.
fn host_over(
    fake: &Path,
    server_dir: &Path,
    events: Arc<Mutex<Vec<AcpEvent>>>,
    timeout_secs: u64,
) -> Arc<AcpHost> {
    let sink: AcpSink = Arc::new(move |event| {
        events.lock().expect("events").push(event.clone());
    });
    Arc::new(AcpHost::new(
        settings(fake, timeout_secs),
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

/// Waits until the fake's log carries a line `predicate` matches, or
/// the budget runs out.
fn wait_for_frame(server_dir: &Path, budget: Duration, predicate: impl Fn(&str) -> bool) -> bool {
    let deadline = Instant::now() + budget;
    while Instant::now() < deadline {
        let path = server_dir.join("acp-log.txt");
        if let Ok(text) = fs::read_to_string(&path)
            && text.lines().any(&predicate)
        {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// A fixture of one started chat over a fake with `mode` selected.
struct Fixture {
    host: Arc<AcpHost>,
    events: Arc<Mutex<Vec<AcpEvent>>>,
    server_dir: PathBuf,
    workdir: PathBuf,
    _bin: tempfile::TempDir,
    _dirs: Vec<tempfile::TempDir>,
}

fn fixture(mode: &str, timeout_secs: u64) -> Fixture {
    let bin = tempfile::tempdir().expect("temp dir");
    let fake = install_fake(bin.path());
    let server_dir = tempfile::tempdir().expect("temp dir");
    let chats = tempfile::tempdir().expect("temp dir");
    set_mode(server_dir.path(), mode);
    let events: Arc<Mutex<Vec<AcpEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let host = host_over(&fake, server_dir.path(), Arc::clone(&events), timeout_secs);
    let workdir = chats.path().join("t-1");
    Fixture {
        host,
        events,
        server_dir: server_dir.path().to_path_buf(),
        workdir,
        _bin: bin,
        _dirs: vec![server_dir, chats],
    }
}

/// Checks the race contract of one card: eight panels answering the
/// same request at once — the first resolution wins, every later
/// answer is not pending, exactly one decision frame reaches the wire
/// and exactly one user resolution is echoed (the C3 optimistic path
/// and the host's echo describe the same outcome, never two
/// decisions).
#[test]
fn concurrent_respond_first_resolution_wins() {
    let fx = fixture("default", 30);
    fx.host.start("t-1", &fx.workdir).expect("the chat starts");
    let (tx, rx) = mpsc::channel();
    let turn_host = Arc::clone(&fx.host);
    std::thread::spawn(move || {
        tx.send(turn_host.send("t-1", "go"))
            .expect("the turn result is delivered");
    });
    let ask = wait_for(&fx.events, |event| {
        matches!(event, AcpEvent::PermissionRequest { .. })
    })
    .expect("the ask arrives");
    let AcpEvent::PermissionRequest { request, .. } = ask else {
        unreachable!("just matched")
    };
    let options = [
        "deny",
        "allow_once",
        "deny",
        "allow_session",
        "deny",
        "deny_always",
        "deny",
        "deny",
    ];
    let barrier = Arc::new(Barrier::new(options.len()));
    let mut handles = Vec::new();
    for option in options {
        let host = Arc::clone(&fx.host);
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            host.respond("t-1", request.request_id, option)
        }));
    }
    let mut accepted = 0;
    let mut refused = 0;
    for handle in handles {
        match handle.join().expect("the thread runs") {
            Ok(()) => accepted += 1,
            Err(AcpError::Confirm(ConfirmError::NotPending)) => refused += 1,
            Err(other) => panic!("unexpected refusal: {other:?}"),
        }
    }
    assert_eq!(accepted, 1, "exactly one answer may win the card");
    assert_eq!(refused, options.len() - 1);
    // Exactly one decision frame reached the wire (the fake logs a
    // frame when it reads it, so wait for the log before counting —
    // only the winner ever writes, so the count is stable after).
    assert!(
        wait_for_frame(&fx.server_dir, WAIT, |frame| frame
            .contains("\"outcome\":\"selected\"")),
        "the winning decision reached the wire"
    );
    let frames = logged_frames(&fx.server_dir);
    let decisions: Vec<&String> = frames
        .iter()
        .filter(|frame| frame.contains("\"outcome\":\"selected\""))
        .collect();
    assert_eq!(
        decisions.len(),
        1,
        "the wire carries one decision: {frames:?}"
    );
    // ...and exactly one user resolution was echoed.
    let events = fx.events.lock().expect("events");
    let echoes = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                AcpEvent::PermissionResolved {
                    resolution: AcpResolution::User { .. },
                    ..
                }
            )
        })
        .count();
    assert_eq!(echoes, 1);
    drop(events);
    // The turn completes with the winning decision.
    let receipt = rx
        .recv_timeout(WAIT)
        .expect("the turn finishes")
        .expect("runs");
    assert_eq!(receipt.stop_reason, "end_turn");
}

/// Checks the respond-after-server-death path: the server dying with
/// the card open resolves it as gone (the send learns the same), and a
/// late answer is not pending.
#[test]
fn respond_after_server_death_is_not_pending() {
    let fx = fixture("die-ask", 30);
    fx.host.start("t-1", &fx.workdir).expect("the chat starts");
    let (tx, rx) = mpsc::channel();
    let turn_host = Arc::clone(&fx.host);
    std::thread::spawn(move || {
        tx.send(turn_host.send("t-1", "go"))
            .expect("the turn result is delivered");
    });
    let ask = wait_for(&fx.events, |event| {
        matches!(event, AcpEvent::PermissionRequest { .. })
    })
    .expect("the ask arrives");
    let AcpEvent::PermissionRequest { request, .. } = ask else {
        unreachable!("just matched")
    };
    let died = rx
        .recv_timeout(WAIT)
        .expect("the send reports")
        .expect_err("the server dies");
    assert!(matches!(died, AcpError::ServerGone), "{died:?}");
    // The open card was resolved as gone by the server's death.
    assert!(
        wait_for(&fx.events, |event| matches!(
            event,
            AcpEvent::PermissionResolved {
                resolution: AcpResolution::ServerGone,
                ..
            }
        ))
        .is_some()
    );
    // A late answer is not pending.
    assert!(matches!(
        fx.host.respond("t-1", request.request_id, "deny"),
        Err(AcpError::Confirm(ConfirmError::NotPending))
    ));
}

/// Checks the settings-rebuild edge: the registry swaps in a fresh
/// host, the old one dies with its server, and the card it held
/// resolves as gone on the shared event channel — the fresh host knows
/// nothing of the old chat or its request id.
#[test]
fn settings_rebuild_resolves_pending_cards_as_gone() {
    let bin = tempfile::tempdir().expect("temp dir");
    let fake = install_fake(bin.path());
    let server_dir = tempfile::tempdir().expect("temp dir");
    let chats = tempfile::tempdir().expect("temp dir");
    set_mode(server_dir.path(), "unsolicited-ask");
    let events: Arc<Mutex<Vec<AcpEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink: AcpSink = Arc::new({
        let collector = Arc::clone(&events);
        move |event| {
            collector.lock().expect("events").push(event.clone());
        }
    });
    let registry = AcpRegistry::new(server_dir.path().to_path_buf(), sink);
    let host_a = registry.host(&settings(&fake, 30));
    host_a
        .start("t-1", &chats.path().join("t-1"))
        .expect("the chat starts");
    let ask = wait_for(&events, |event| {
        matches!(event, AcpEvent::PermissionRequest { .. })
    })
    .expect("the unsolicited ask raises a card");
    let AcpEvent::PermissionRequest { request, .. } = ask else {
        unreachable!("just matched")
    };
    // The rebuild swaps the hosted host; the old one dies with its
    // server once the last handle goes.
    let host_b = registry.host(&settings(&fake, 31));
    assert!(!Arc::ptr_eq(&host_a, &host_b), "the settings changed");
    drop(host_a);
    assert!(
        wait_for(&events, |event| matches!(
            event,
            AcpEvent::PermissionResolved {
                resolution: AcpResolution::ServerGone,
                ..
            }
        ))
        .is_some(),
        "the pending card resolves as gone"
    );
    assert!(
        wait_for(&events, |event| matches!(
            event,
            AcpEvent::Server(AcpServerLifecycle::Gone { .. })
        ))
        .is_some()
    );
    // The fresh host knows nothing of the old chat or its card.
    assert!(host_b.state("t-1").is_none());
    assert!(matches!(
        host_b.respond("t-1", request.request_id, "deny"),
        Err(AcpError::Confirm(ConfirmError::NotPending))
    ));
    assert!(!host_b.status().server_running);
    // The registry hands out the same host while the settings hold.
    assert!(Arc::ptr_eq(&host_b, &registry.host(&settings(&fake, 31))));
}

/// Checks the cancel edge against real Hermes semantics: `session/cancel`
/// does not kill the server and does not answer the open ask — the
/// agent closes the bubble itself (as it does when its approvals
/// timeout self-denies), the card resolves as Timeout, the turn ends
/// cancelled and the chat recovers.
#[test]
fn cancel_resolves_the_card_via_the_agents_terminal_update() {
    let fx = fixture("cancel-bubble", 30);
    fx.host.start("t-1", &fx.workdir).expect("the chat starts");
    let (tx, rx) = mpsc::channel();
    let turn_host = Arc::clone(&fx.host);
    std::thread::spawn(move || {
        tx.send(turn_host.send("t-1", "go"))
            .expect("the turn result is delivered");
    });
    wait_for(
        &fx.events,
        |event| matches!(event, AcpEvent::PermissionRequest { chat_id, .. } if chat_id == "t-1"),
    )
    .expect("the ask arrives");
    assert!(fx.host.cancel("t-1"), "the chat had something to cancel");
    // The agent's terminal bubble closes the card as a timeout.
    assert!(
        wait_for(&fx.events, |event| matches!(
            event,
            AcpEvent::PermissionResolved {
                resolution: AcpResolution::Timeout,
                ..
            }
        ))
        .is_some(),
        "the card resolves as Timeout"
    );
    let receipt = rx
        .recv_timeout(WAIT)
        .expect("the turn finishes")
        .expect("runs");
    assert_eq!(receipt.stop_reason, "cancelled");
    let state = fx.host.state("t-1").expect("the state");
    assert_eq!(state.phase, AcpChatPhase::Idle);
    assert_eq!(state.pending_permissions, 0);
    // The server stayed alive through the cancel.
    assert!(fx.host.status().server_running);
}

/// Checks the forget edge: closing a chat with an open card denies the
/// ask on the wire (fail-closed — the agent is never left waiting),
/// the card leaves the registry (a later answer is not pending) and
/// the chat is gone.
#[test]
fn close_forgets_pending_cards_fail_closed() {
    let fx = fixture("default", 30);
    fx.host.start("t-1", &fx.workdir).expect("the chat starts");
    let (tx, rx) = mpsc::channel();
    let turn_host = Arc::clone(&fx.host);
    std::thread::spawn(move || {
        tx.send(turn_host.send("t-1", "go"))
            .expect("the turn result is delivered");
    });
    let ask = wait_for(&fx.events, |event| {
        matches!(event, AcpEvent::PermissionRequest { .. })
    })
    .expect("the ask arrives");
    let AcpEvent::PermissionRequest { request, .. } = ask else {
        unreachable!("just matched")
    };
    assert!(fx.host.close("t-1").expect("the chat closes"));
    // The open ask was denied on the wire, not left hanging.
    let frames = logged_frames(&fx.server_dir);
    assert!(
        frames.iter().any(
            |frame| frame.contains(&format!("\"id\":{}", request.request_id))
                && frame.contains("\"outcome\":\"cancelled\"")
        ),
        "the close denied the open ask: {frames:?}"
    );
    // A late answer is not pending, and the chat is gone.
    assert!(matches!(
        fx.host.respond("t-1", request.request_id, "deny"),
        Err(AcpError::Confirm(ConfirmError::NotPending))
    ));
    assert!(fx.host.state("t-1").is_none());
    // The turn ended when the denial reached the fake.
    let receipt = rx
        .recv_timeout(WAIT)
        .expect("the turn finishes")
        .expect("runs");
    assert_eq!(receipt.stop_reason, "end_turn");
}

/// Checks the malformed-ask battery: a string id draws an error
/// echoing the id, a sessionless ask and a non-string session id are
/// denied — none raises a card, none leaves the agent hanging, and
/// the valid ask of the same turn still works.
#[test]
fn malformed_permission_frames_are_answered_fail_closed() {
    let fx = fixture("malformed", 30);
    fx.host.start("t-1", &fx.workdir).expect("the chat starts");
    let (tx, rx) = mpsc::channel();
    let turn_host = Arc::clone(&fx.host);
    std::thread::spawn(move || {
        tx.send(turn_host.send("t-1", "go"))
            .expect("the turn result is delivered");
    });
    let ask = wait_for(&fx.events, |event| {
        matches!(event, AcpEvent::PermissionRequest { .. })
    })
    .expect("the valid ask arrives");
    let AcpEvent::PermissionRequest { request, .. } = ask else {
        unreachable!("just matched")
    };
    // Exactly one card was raised — the valid ask's.
    let events = fx.events.lock().expect("events");
    let cards = events
        .iter()
        .filter(|event| matches!(event, AcpEvent::PermissionRequest { .. }))
        .count();
    assert_eq!(cards, 1, "the malformed asks raised no card");
    drop(events);
    fx.host
        .respond("t-1", request.request_id, "deny")
        .expect("the valid card is answerable");
    let receipt = rx
        .recv_timeout(WAIT)
        .expect("the turn finishes")
        .expect("runs");
    assert_eq!(receipt.stop_reason, "end_turn");
    let frames = logged_frames(&fx.server_dir);
    // The string-id ask drew an error echoing its own id...
    assert!(
        frames
            .iter()
            .any(|frame| frame.contains("\"id\":\"bad-id\"") && frame.contains("\"error\"")),
        "the string-id ask was answered: {frames:?}"
    );
    // ...the sessionless and wrong-type asks were denied.
    let denied = frames
        .iter()
        .filter(|frame| frame.contains("\"outcome\":\"cancelled\""))
        .count();
    assert!(denied >= 2, "both were denied fail-closed: {frames:?}");
    // The chat's counters stayed clean.
    let state = fx.host.state("t-1").expect("the state");
    assert_eq!(state.pending_permissions, 0);
}

/// Checks the duplicate-id edge: a second ask reusing a pending
/// request id is denied fail-closed — it must not replace the first
/// card (which would orphan the chat's counter and make the turn
/// deadline pause forever).
#[test]
fn duplicate_request_ids_cannot_hijack_a_pending_card() {
    let fx = fixture("duplicate", 30);
    fx.host.start("t-1", &fx.workdir).expect("the chat starts");
    let (tx, rx) = mpsc::channel();
    let turn_host = Arc::clone(&fx.host);
    std::thread::spawn(move || {
        tx.send(turn_host.send("t-1", "go"))
            .expect("the turn result is delivered");
    });
    wait_for(&fx.events, |event| {
        matches!(event, AcpEvent::PermissionRequest { .. })
    })
    .expect("the ask arrives");
    // Let the duplicate frame be processed.
    std::thread::sleep(Duration::from_millis(300));
    let events = fx.events.lock().expect("events");
    let cards = events
        .iter()
        .filter(|event| matches!(event, AcpEvent::PermissionRequest { .. }))
        .count();
    assert_eq!(cards, 1, "the duplicate raised no card of its own");
    drop(events);
    let state = fx.host.state("t-1").expect("the state");
    assert_eq!(
        state.pending_permissions, 1,
        "the chat counts one card, not two"
    );
    // The first card is still the pending one and answerable.
    fx.host
        .respond("t-1", 7, "deny")
        .expect("the card is answerable");
    let receipt = rx
        .recv_timeout(WAIT)
        .expect("the turn finishes")
        .expect("runs");
    assert_eq!(receipt.stop_reason, "end_turn");
    // The duplicate was denied on the wire.
    let frames = logged_frames(&fx.server_dir);
    assert!(
        frames
            .iter()
            .any(|frame| frame.contains("\"id\":7") && frame.contains("\"outcome\":\"cancelled\"")),
        "the duplicate was denied: {frames:?}"
    );
    let state = fx.host.state("t-1").expect("the state");
    assert_eq!(state.pending_permissions, 0);
}

/// Checks the oversized-frame edge: an 18 MB valid JSON frame is
/// dropped (not buffered whole), the stream stays framed (the frames
/// around it survive) and the drop is logged for diagnostics.
#[test]
fn oversized_frames_are_dropped_not_buffered() {
    let fx = fixture("oversized", 30);
    fx.host.start("t-1", &fx.workdir).expect("the chat starts");
    let (tx, rx) = mpsc::channel();
    let turn_host = Arc::clone(&fx.host);
    std::thread::spawn(move || {
        tx.send(turn_host.send("t-1", "go"))
            .expect("the turn result is delivered");
    });
    let receipt = rx
        .recv_timeout(WAIT)
        .expect("the turn finishes")
        .expect("runs");
    assert_eq!(receipt.stop_reason, "end_turn");
    let events = fx.events.lock().expect("events");
    let deltas: Vec<String> = events
        .iter()
        .filter_map(|event| match event {
            AcpEvent::TurnEvent {
                event: AgentEvent::TextDelta(text),
                ..
            } => Some(text.clone()),
            _ => None,
        })
        .collect();
    drop(events);
    // The frames around the oversized one survived: framing held.
    assert!(deltas.iter().any(|delta| delta == "before"), "{deltas:?}");
    assert!(deltas.iter().any(|delta| delta == "after"), "{deltas:?}");
    // No delta carries the oversized payload.
    assert!(
        deltas.iter().all(|delta| delta.len() < 1_000_000),
        "the oversized frame was processed as a delta"
    );
    // The drop was logged for diagnostics.
    assert!(
        fx.host
            .status()
            .stderr_tail
            .contains("dropped an ACP frame"),
        "the drop was logged: {}",
        fx.host.status().stderr_tail
    );
}

/// Checks the stderr edge: a 1 MB log line is truncated for the
/// diagnostics tail (which the panel reads on every status call), not
/// buffered whole.
#[test]
fn oversized_stderr_lines_are_truncated() {
    let fx = fixture("stderr-flood", 30);
    fx.host.start("t-1", &fx.workdir).expect("the chat starts");
    // Wait for the stderr thread to ingest the flood.
    let deadline = Instant::now() + WAIT;
    let tail = loop {
        let tail = fx.host.status().stderr_tail;
        if tail.contains("eee") || Instant::now() >= deadline {
            break tail;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(tail.contains("eee"), "the line was seen: {tail}");
    assert!(
        tail.lines().all(|line| line.len() <= 5000),
        "the stderr line was not truncated ({} bytes)",
        tail.lines().map(str::len).max().unwrap_or(0)
    );
}

/// Checks the garbage edge: unparseable and non-object lines are
/// survived (the stream stays framed) and the scripted turn still
/// completes.
#[test]
fn broken_and_non_object_frames_are_survived() {
    let fx = fixture("garbage", 30);
    fx.host.start("t-1", &fx.workdir).expect("the chat starts");
    let (tx, rx) = mpsc::channel();
    let turn_host = Arc::clone(&fx.host);
    std::thread::spawn(move || {
        tx.send(turn_host.send("t-1", "go"))
            .expect("the turn result is delivered");
    });
    let ask = wait_for(&fx.events, |event| {
        matches!(event, AcpEvent::PermissionRequest { .. })
    })
    .expect("the valid ask still raises its card");
    let AcpEvent::PermissionRequest { request, .. } = ask else {
        unreachable!("just matched")
    };
    fx.host
        .respond("t-1", request.request_id, "deny")
        .expect("the card is answerable");
    let receipt = rx
        .recv_timeout(WAIT)
        .expect("the turn finishes")
        .expect("runs");
    assert_eq!(receipt.stop_reason, "end_turn");
    let state = fx.host.state("t-1").expect("the state");
    assert_eq!(state.pending_permissions, 0);
    assert_eq!(state.phase, AcpChatPhase::Idle);
}

/// Checks the spawn environment policy end to end: the `-p NAME` flag
/// precedes the `acp` subcommand, and no Joseph variable, no Hermes
/// guardrail switch (either casing) and no other CLI's sign-in reaches
/// the server — while the platform basics do.
#[test]
fn no_foreign_variables_reach_the_spawned_server() {
    let fx = fixture("default", 30);
    fx.host.start("t-1", &fx.workdir).expect("the chat starts");
    let stderr = fx.host.status().stderr_tail;
    assert!(stderr.contains("args:-p test-prof acp"), "{stderr}");
    for forbidden in [
        "env:JOSEPH_",
        "env:HERMES_",
        "env:hermes_",
        "env:ANTHROPIC_",
        "env:OPENAI_",
        "env:CLAUDE_",
        "env:CODEX_",
        "env:AWS_",
    ] {
        assert!(
            !stderr.contains(forbidden),
            "{forbidden} reached the server: {stderr}"
        );
    }
    assert!(stderr.contains("env:PATH="), "{stderr}");
    assert!(stderr.contains("env:HOME="), "{stderr}");
}

/// Checks the profile boundary at the process level: traversal and
/// malformed names are rejected before anything spawns (the fake never
/// runs — no frame log exists), and a valid profile puts the `-p NAME`
/// pair before the subcommand.
#[test]
fn traversal_profiles_never_reach_the_command_line() {
    let bin = tempfile::tempdir().expect("temp dir");
    let fake = install_fake(bin.path());
    let server_dir = tempfile::tempdir().expect("temp dir");
    let chats = tempfile::tempdir().expect("temp dir");
    let events: Arc<Mutex<Vec<AcpEvent>>> = Arc::new(Mutex::new(Vec::new()));
    for bad in ["../escape", "a/b", "Night", "", "-lead"] {
        let sink: AcpSink = Arc::new({
            let collector = Arc::clone(&events);
            move |event| {
                collector.lock().expect("events").push(event.clone());
            }
        });
        let host = AcpHost::new(
            AgentSettings {
                hermes_profile: Some(bad.to_string()),
                ..settings(&fake, 30)
            },
            server_dir.path().to_path_buf(),
            parent_env(),
            sink,
        );
        assert!(
            matches!(
                host.start("t-1", &chats.path().join("t-1")),
                Err(AcpError::BadProfile(_))
            ),
            "{bad:?} must be rejected"
        );
    }
    // The fake never ran for a rejected profile.
    assert!(!server_dir.path().join("acp-log.txt").exists());
    // The valid profile: the flag pair precedes the subcommand.
    let valid_dir = tempfile::tempdir().expect("temp dir");
    let host = host_over(&fake, valid_dir.path(), Arc::clone(&events), 30);
    host.start("t-1", &chats.path().join("t-2"))
        .expect("the valid profile starts");
    assert!(host.status().stderr_tail.contains("args:-p test-prof acp"));
}

/// Checks the re-attach edges: a known session re-attaches with its
/// id (`reattached`), and an id the agent no longer knows falls back
/// to a fresh session (`session/new`, not re-attached).
#[test]
fn attach_reattaches_known_sessions_and_falls_back_to_fresh_ones() {
    let bin = tempfile::tempdir().expect("temp dir");
    let fake = install_fake(bin.path());
    let server_dir = tempfile::tempdir().expect("temp dir");
    let chats = tempfile::tempdir().expect("temp dir");
    let events: Arc<Mutex<Vec<AcpEvent>>> = Arc::new(Mutex::new(Vec::new()));
    fs::write(server_dir.path().join("know-session"), "").expect("marks known");
    let host = host_over(&fake, server_dir.path(), Arc::clone(&events), 30);
    let attached = host
        .attach("t-9", "ses-404", &chats.path().join("t-9"))
        .expect("attaches");
    assert!(attached.reattached);
    assert_eq!(attached.session_id, "ses-404");
    drop(host); // the server dies with the host.
    // The agent no longer knows the id: a fresh session takes its place.
    fs::remove_file(server_dir.path().join("know-session")).expect("forgets");
    let host2 = host_over(&fake, server_dir.path(), Arc::clone(&events), 30);
    let attached2 = host2
        .attach("t-9", "ses-404", &chats.path().join("t-9"))
        .expect("attaches");
    assert!(!attached2.reattached);
    // The fake counts its sessions in the server folder, which
    // outlives the respawn: this is the first fresh session.
    assert_eq!(attached2.session_id, "ses-1");
}

/// Checks the generation edges: a chat of a dead generation cannot
/// send, the restart re-attaches with the next generation, and the
/// restarted chat answers.
#[test]
fn a_stale_generation_cannot_send_and_a_restart_reaps() {
    let fx = fixture("default", 30);
    let state = fx.host.start("t-1", &fx.workdir).expect("the chat starts");
    let generation = state.server_generation;
    let (tx, rx) = mpsc::channel();
    let turn_host = Arc::clone(&fx.host);
    std::thread::spawn(move || {
        tx.send(turn_host.send("t-1", "die"))
            .expect("the turn result is delivered");
    });
    let died = rx
        .recv_timeout(WAIT)
        .expect("the send reports")
        .expect_err("the server dies");
    assert!(matches!(died, AcpError::ServerGone), "{died:?}");
    // A send before the restart: the generation is stale, the server
    // is gone.
    assert!(matches!(
        fx.host.send("t-1", "go"),
        Err(AcpError::ServerGone)
    ));
    // The restart re-attaches with the next generation.
    let restarted = fx.host.start("t-1", &fx.workdir).expect("restarts");
    assert_eq!(restarted.server_generation, generation + 1);
    assert!(restarted.reattached);
    // The restarted chat answers.
    let (tx2, rx2) = mpsc::channel();
    let turn_host = Arc::clone(&fx.host);
    std::thread::spawn(move || {
        tx2.send(turn_host.send("t-1", "go"))
            .expect("the turn result is delivered");
    });
    wait_for(&fx.events, |event| {
        matches!(event, AcpEvent::PermissionRequest { .. })
    })
    .expect("the ask arrives");
    fx.host
        .respond("t-1", 7, "deny")
        .expect("the card is answerable");
    let receipt = rx2
        .recv_timeout(WAIT)
        .expect("the turn finishes")
        .expect("runs");
    assert_eq!(receipt.stop_reason, "end_turn");
}

/// Checks the deadline pause: a turn whose approval card waits outlives
/// its deadline (the clock is the user's, not the server's), and the
/// answer then lands and the turn completes.
#[test]
fn the_turn_deadline_pauses_while_a_card_waits() {
    let fx = fixture("default", 2);
    fx.host.start("t-1", &fx.workdir).expect("the chat starts");
    let (tx, rx) = mpsc::channel();
    let turn_host = Arc::clone(&fx.host);
    std::thread::spawn(move || {
        tx.send(turn_host.send("t-1", "go"))
            .expect("the turn result is delivered");
    });
    wait_for(&fx.events, |event| {
        matches!(event, AcpEvent::PermissionRequest { .. })
    })
    .expect("the ask arrives");
    // Outlive the 2 s deadline while the card waits.
    std::thread::sleep(Duration::from_millis(3500));
    assert!(
        rx.try_recv().is_err(),
        "the turn timed out while its card waited on the user"
    );
    fx.host.respond("t-1", 7, "deny").expect("the answer lands");
    let receipt = rx
        .recv_timeout(WAIT)
        .expect("the turn finishes")
        .expect("runs");
    assert_eq!(receipt.stop_reason, "end_turn");
}

/// Checks the deadline without a card: a silent agent hits the
/// deadline, the protocol's cancel goes out and the chat recovers.
#[test]
fn a_turn_without_a_card_times_out_and_cancels() {
    let fx = fixture("slow", 1);
    fx.host.start("t-1", &fx.workdir).expect("the chat starts");
    let (tx, rx) = mpsc::channel();
    let turn_host = Arc::clone(&fx.host);
    std::thread::spawn(move || {
        tx.send(turn_host.send("t-1", "go"))
            .expect("the turn result is delivered");
    });
    let timed_out = rx
        .recv_timeout(WAIT)
        .expect("the deadline reports")
        .expect_err("the turn times out");
    assert!(matches!(timed_out, AcpError::TimedOut(_)), "{timed_out:?}");
    // The protocol's cancel went out (the fake reads it after its
    // delay and logs it).
    assert!(
        wait_for_frame(&fx.server_dir, WAIT, |frame| frame
            .contains("session/cancel")),
        "the cancel reached the wire"
    );
    let state = fx.host.state("t-1").expect("the state");
    assert_eq!(state.phase, AcpChatPhase::Idle);
    assert_eq!(state.prompts_in_flight, 0);
}

/// Checks the approvals-timeout interaction: when nobody answers and
/// Hermes self-denies (closing the bubble as denied), the resolution
/// lands as Timeout — not a hang — and the chat recovers.
#[test]
fn an_approval_self_denial_resolves_as_timeout_not_hang() {
    let fx = fixture("self-deny", 30);
    fx.host.start("t-1", &fx.workdir).expect("the chat starts");
    let (tx, rx) = mpsc::channel();
    let turn_host = Arc::clone(&fx.host);
    std::thread::spawn(move || {
        tx.send(turn_host.send("t-1", "go"))
            .expect("the turn result is delivered");
    });
    wait_for(&fx.events, |event| {
        matches!(event, AcpEvent::PermissionRequest { .. })
    })
    .expect("the ask arrives");
    // Nobody answers: the agent's self-denial must resolve the card.
    assert!(
        wait_for(&fx.events, |event| matches!(
            event,
            AcpEvent::PermissionResolved {
                resolution: AcpResolution::Timeout,
                ..
            }
        ))
        .is_some(),
        "the card resolves as Timeout, not a hang"
    );
    let receipt = rx
        .recv_timeout(WAIT)
        .expect("the turn finishes")
        .expect("runs");
    assert_eq!(receipt.stop_reason, "cancelled");
    let state = fx.host.state("t-1").expect("the state");
    assert_eq!(state.pending_permissions, 0);
    assert_eq!(state.phase, AcpChatPhase::Idle);
}

/// Checks the unmapped-session denial on the wire: an ask whose
/// session maps to no chat is denied with a cancelled outcome (the
/// agent is answered, never left hanging) and raises no card.
#[test]
fn unmapped_session_asks_are_denied_on_the_wire() {
    let fx = fixture("unmapped", 30);
    fx.host.start("t-1", &fx.workdir).expect("the chat starts");
    let (tx, rx) = mpsc::channel();
    let turn_host = Arc::clone(&fx.host);
    std::thread::spawn(move || {
        tx.send(turn_host.send("t-1", "go"))
            .expect("the turn result is delivered");
    });
    let ask = wait_for(&fx.events, |event| {
        matches!(event, AcpEvent::PermissionRequest { .. })
    })
    .expect("the valid ask arrives");
    let AcpEvent::PermissionRequest { request, .. } = ask else {
        unreachable!("just matched")
    };
    fx.host
        .respond("t-1", request.request_id, "deny")
        .expect("the valid card is answerable");
    let receipt = rx
        .recv_timeout(WAIT)
        .expect("the turn finishes")
        .expect("runs");
    assert_eq!(receipt.stop_reason, "end_turn");
    let frames = logged_frames(&fx.server_dir);
    assert!(
        frames
            .iter()
            .any(|frame| frame.contains("\"id\":70") && frame.contains("\"outcome\":\"cancelled\"")),
        "the unmapped ask was denied on the wire: {frames:?}"
    );
    let events = fx.events.lock().expect("events");
    assert!(
        !events.iter().any(|event| matches!(
            event,
            AcpEvent::PermissionRequest { request, .. } if request.request_id == 70
        )),
        "the unmapped ask raised no card"
    );
}
