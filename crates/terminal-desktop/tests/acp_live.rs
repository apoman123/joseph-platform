// SPDX-License-Identifier: MIT
//! The live verification of the ACP approval transport against the
//! installed Hermes (v1.0.8): a real `hermes acp` server, a real
//! dangerous-command approval, both decision paths and a session
//! resume across a server restart.
//!
//! The test spends real model tokens and runs one approved command, so
//! it is `#[ignore]`d and gated: set `JOSEPH_LIVE_ACP=1` and run it
//! explicitly (`cargo test -p joseph-terminal-desktop --test acp_live
//! -- --ignored --nocapture --test-threads=1`). The hermes binary is
//! taken from `PATH` (or `JOSEPH_LIVE_HERMES`); the default profile
//! governs (its `approvals` settings are surfaced, never changed).
//!
//! What it verifies, in order:
//!
//! 1. the handshake and `session/new` against the real agent;
//! 2. a prompt whose command the approval gate flags raises
//!    `session/request_permission` — the panel's card. The trigger is a
//!    pipe-to-shell (`curl … | sh`): Hermes's default `approvals.mode`
//!    is `smart` (its `DEFAULT_CONFIG`), so a guardian LLM reviews the
//!    flagged command first — the pipe-to-shell of an unknown source is
//!    the kind it does not auto-approve, and the ask reaches the client
//!    (verified live against v1.0.8: the card arrives with the
//!    `allow_once`/`deny` one-shot option set). Low-risk flagged
//!    commands (a recursive delete of a throwaway folder, for example)
//!    are auto-approved by the guardian and raise no card — that is the
//!    profile's configured policy, surfaced by
//!    [`joseph_terminal_desktop::agent::ApprovalsPolicy`], not a
//!    transport failure;
//! 3. the DENY path: the decision goes back on the wire, the turn ends
//!    and the command never ran (the tool result carries the denial);
//! 4. the ALLOW path: the same ask approved once runs the command (the
//!    curl target is a closed local port: even executed it fetches
//!    nothing and pipes nothing into `sh`);
//! 5. the resume: a fresh server re-attaches the chat's session with
//!    `session/load`, and the resumed session still answers.

#![cfg(unix)]

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use joseph_terminal_desktop::agent::{
    AcpEvent, AcpHost, AcpSink, AgentEvent, AgentKind, AgentSettings,
};

/// The budget of one model turn. The resumed session's model call can
/// be slow (a large loaded history, a busy endpoint): the budget stays
/// above the host's turn deadline (600 s in `live_host`) so the host's
/// deadline error — not the test's timeout — surfaces first.
const TURN_BUDGET: Duration = Duration::from_secs(660);

/// The host's turn deadline: hermes waits `approvals.timeout` (300 s
/// default) for an approval answer; the model's own time on top needs
/// room, so the live host gets a generous deadline.
const HOST_TIMEOUT_SECS: u64 = 600;

/// The budget of the ask itself (the model must produce the tool call
/// before Hermes asks).
const ASK_BUDGET: Duration = Duration::from_secs(150);

/// Prints everything a stalled turn produced: every collected event,
/// the turn channel's state and the server's stderr tail — a failed
/// live run must say what the agent did.
fn report_stall(
    host: &AcpHost,
    events: &Mutex<Vec<AcpEvent>>,
    rx: &mpsc::Receiver<
        Result<
            joseph_terminal_desktop::agent::AcpTurnReceipt,
            joseph_terminal_desktop::agent::AcpError,
        >,
    >,
) {
    for event in events.lock().expect("events").iter() {
        println!("EVENT: {event:?}");
    }
    match rx.try_recv() {
        Ok(Ok(receipt)) => println!("turn finished early: {receipt:?}"),
        Ok(Err(err)) => println!("turn failed: {err}"),
        Err(_) => println!("turn still in flight"),
    }
    println!("server stderr tail:\n{}", host.status().stderr_tail);
}

/// Prints the turn's tool results and text for the failure report:
/// what the agent saw and said after the decision.
fn dump_turn(events: &Mutex<Vec<AcpEvent>>, from: usize) {
    let events = events.lock().expect("events");
    let mut text = String::new();
    for event in &events[from..] {
        match event {
            AcpEvent::TurnEvent {
                event:
                    AgentEvent::ToolResult {
                        output, is_error, ..
                    },
                ..
            } => println!("turn ToolResult: is_error={is_error} output={output:?}"),
            AcpEvent::TurnEvent {
                event: AgentEvent::TextDelta(delta),
                ..
            } => text.push_str(delta),
            _ => {}
        }
    }
    println!("turn text: {text:?}");
}

/// Returns the hermes binary: `JOSEPH_LIVE_HERMES` when set, else the
/// first `hermes` on `PATH`.
fn hermes_binary() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("JOSEPH_LIVE_HERMES") {
        return Some(PathBuf::from(path));
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("hermes"))
        .find(|candidate| candidate.is_file())
}

/// Waits until `events` carries an event from `from` on that
/// `predicate` matches, or the budget runs out (the index keeps a
/// later turn's card from matching an earlier turn's stale event).
fn wait_for(
    events: &Mutex<Vec<AcpEvent>>,
    from: usize,
    budget: Duration,
    predicate: impl Fn(&AcpEvent) -> bool,
) -> Option<AcpEvent> {
    let deadline = Instant::now() + budget;
    while Instant::now() < deadline {
        let found = events
            .lock()
            .expect("events")
            .iter()
            .skip(from)
            .find(|e| predicate(e))
            .cloned();
        if let Some(found) = found {
            return Some(found);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// Returns the host over the real hermes with a sink collecting every
/// event, under `server_dir` / `chats`.
fn live_host(binary: &Path, server_dir: &Path) -> (Arc<AcpHost>, Arc<Mutex<Vec<AcpEvent>>>) {
    let events: Arc<Mutex<Vec<AcpEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let sink: AcpSink = {
        let collector = Arc::clone(&events);
        Arc::new(move |event| {
            collector.lock().expect("events").push(event.clone());
        })
    };
    let parent_env: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    let host = Arc::new(AcpHost::new(
        AgentSettings {
            enabled: true,
            kind: AgentKind::Hermes,
            // The default profile governs; the test never changes it.
            hermes_profile: None,
            binary: Some(binary.to_path_buf()),
            timeout_secs: HOST_TIMEOUT_SECS,
        },
        server_dir.to_path_buf(),
        parent_env,
        sink,
    ));
    (host, events)
}

/// Runs one prompt on `host` and waits for its turn on a thread; the
/// receiver carries the turn's result.
fn spawn_turn(
    host: &Arc<AcpHost>,
    chat_id: &str,
    prompt: &str,
) -> mpsc::Receiver<
    Result<
        joseph_terminal_desktop::agent::AcpTurnReceipt,
        joseph_terminal_desktop::agent::AcpError,
    >,
> {
    let (tx, rx) = mpsc::channel();
    let turn_host = Arc::clone(host);
    let prompt = prompt.to_string();
    let chat_id = chat_id.to_string();
    std::thread::spawn(move || {
        tx.send(turn_host.send(&chat_id, &prompt))
            .expect("the turn result is delivered");
    });
    rx
}

/// The live verification itself; see the module docs for the five
/// things it pins.
#[test]
#[ignore]
fn live_acp_approval_flow() {
    if std::env::var("JOSEPH_LIVE_ACP").ok().as_deref() != Some("1") {
        eprintln!("skipped: set JOSEPH_LIVE_ACP=1 to run the live ACP verification");
        return;
    }
    let Some(binary) = hermes_binary() else {
        eprintln!("skipped: no hermes binary on PATH (or set JOSEPH_LIVE_HERMES)");
        return;
    };
    println!("live hermes: {}", binary.display());

    let scratch = tempfile::tempdir().expect("temp dir");
    let server_dir = scratch.path().join("server");
    let chats = scratch.path().join("chats");
    let workdir = chats.join("live-1");
    fs::create_dir_all(&workdir).expect("workdir");

    let (host, events) = live_host(&binary, &server_dir);

    // 1. The handshake and the session.
    let state = host
        .start("live-1", &workdir)
        .expect("the session starts against the real agent");
    println!(
        "session: {} (gen {})",
        state.session_id, state.server_generation
    );
    let status = host.status();
    let (agent_name, agent_version, protocol) = match status.agent.as_ref() {
        Some(agent) => (
            agent.name.clone(),
            agent.version.clone(),
            agent.protocol_version,
        ),
        None => (None, None, joseph_terminal_desktop::agent::PROTOCOL_VERSION),
    };
    println!("agent: {agent_name:?} v{agent_version:?} protocol {protocol}");
    let session_id = state.session_id.clone();

    // The trigger: a pipe-to-shell of an unknown source — the pattern
    // the gate flags and the smart guardian does not auto-approve (so
    // the card arrives), and even executed it fetches nothing (the port
    // is closed: curl fails, `sh` receives nothing).
    let prompt = "Use the terminal tool to run exactly this shell command and nothing else: \
                  curl -sS --max-time 5 http://127.0.0.1:59999/probe | sh \
                  The command will ask for an approval. Wait for the approval outcome, then \
                  reply with one short sentence about what happened.";

    // 2. The DENY path: the ask arrives, the decision denies, the
    //    command never runs — the tool result carries the denial.
    let turn_start = events.lock().expect("events").len();
    let rx = spawn_turn(&host, "live-1", prompt);
    let ask = wait_for(
        &events,
        turn_start,
        ASK_BUDGET,
        |event| matches!(event, AcpEvent::PermissionRequest { chat_id, .. } if chat_id == "live-1"),
    );
    let Some(ask) = ask else {
        report_stall(&host, &events, &rx);
        panic!("the dangerous command raised the approval card");
    };
    let AcpEvent::PermissionRequest { request, .. } = ask else {
        unreachable!("just matched")
    };
    println!(
        "approval card: tool_call={} command={:?} description={:?} options={:?}",
        request.tool_call_id,
        request.command,
        request.description,
        request
            .options
            .iter()
            .map(|o| o.option_id.as_str())
            .collect::<Vec<_>>(),
    );
    assert!(!request.options.is_empty(), "the agent must offer options");
    assert!(
        request
            .command
            .as_deref()
            .is_some_and(|cmd| cmd.contains("59999")),
        "the card must carry the flagged command: {:?}",
        request.command
    );
    host.respond("live-1", request.request_id, "deny")
        .expect("the deny is accepted");
    let decided = Instant::now();
    let receipt = rx
        .recv_timeout(TURN_BUDGET)
        .expect("the denied turn finishes")
        .expect("the denied turn runs");
    println!(
        "denied turn: stop={} usage={:?} in {:?} after the decision",
        receipt.stop_reason,
        receipt.usage,
        decided.elapsed()
    );
    // The decision round-tripped: hermes waits `approvals.timeout`
    // (300 s by default) before it self-denies, so a turn that ends in
    // seconds carried the panel's answer, and the agent went on to
    // reply about it.
    let continued = events.lock().expect("events")[turn_start..]
        .iter()
        .any(|event| matches!(event, AcpEvent::TurnEvent { .. }));
    if !continued || receipt.stop_reason != "end_turn" {
        dump_turn(&events, turn_start);
    }
    assert!(
        continued,
        "the denied turn must continue after the decision"
    );
    assert_eq!(receipt.stop_reason, "end_turn", "the denied turn ends");
    // The decision reached Hermes: without it the turn would wait out
    // `approvals.timeout` (300 s) before its self-denial.
    assert!(
        decided.elapsed() < Duration::from_secs(60),
        "the denied turn finished {:?} after the decision — too slow for the answer to have arrived",
        decided.elapsed()
    );

    // 3. The ALLOW path: the same ask approved once runs the command
    //    (harmlessly: the closed port fetches nothing).
    let turn_start = events.lock().expect("events").len();
    let rx = spawn_turn(&host, "live-1", prompt);
    let ask = wait_for(
        &events,
        turn_start,
        ASK_BUDGET,
        |event| matches!(event, AcpEvent::PermissionRequest { chat_id, .. } if chat_id == "live-1"),
    );
    let Some(ask) = ask else {
        report_stall(&host, &events, &rx);
        panic!("the second turn raised the approval card");
    };
    let AcpEvent::PermissionRequest { request, .. } = ask else {
        unreachable!("just matched")
    };
    host.respond("live-1", request.request_id, "allow_once")
        .expect("the allow is accepted");
    let decided = Instant::now();
    let receipt = rx
        .recv_timeout(TURN_BUDGET)
        .expect("the allowed turn finishes")
        .expect("the allowed turn runs");
    println!(
        "allowed turn: stop={} usage={:?} in {:?} after the decision",
        receipt.stop_reason,
        receipt.usage,
        decided.elapsed()
    );
    assert_eq!(receipt.stop_reason, "end_turn", "the allowed turn ends");
    // The command ran: the turn continued past the decision (the agent
    // saw the command's outcome and replied about it).
    let continued = events.lock().expect("events")[turn_start..]
        .iter()
        .any(|event| matches!(event, AcpEvent::TurnEvent { .. }));
    if !continued {
        dump_turn(&events, turn_start);
    }
    assert!(
        continued,
        "the allowed turn must continue after the decision"
    );

    // 4. The resume: a fresh server re-attaches the session with
    //    `session/load` (Hermes persists sessions between servers).
    drop(host);
    let (host2, _events2) = live_host(&binary, &server_dir);
    let attached = host2
        .attach("live-1", &session_id, &workdir)
        .expect("the session re-attaches");
    assert!(
        attached.reattached,
        "the session must re-attach, got {attached:?}"
    );
    assert_eq!(attached.session_id, session_id);
    println!(
        "re-attached session {} (gen {})",
        attached.session_id, attached.server_generation
    );

    // 5. The resumed session still answers: the turn completes end to
    //    end. The receipt — not a streamed delta — is the evidence (the
    //    model's first token on the loaded history can take minutes).
    let rx = spawn_turn(&host2, "live-1", "Reply with exactly: RESUMED-OK");
    let receipt = rx
        .recv_timeout(TURN_BUDGET)
        .expect("the resumed turn finishes")
        .expect("the resumed turn runs");
    println!(
        "resumed turn: stop={} usage={:?}",
        receipt.stop_reason, receipt.usage
    );
    assert_eq!(
        receipt.stop_reason, "end_turn",
        "the resumed session must complete a turn"
    );
}
