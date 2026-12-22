// SPDX-License-Identifier: MIT
//! The hermes ACP approval transport (T3 C2): one long-lived
//! `hermes acp` stdio server hosting every chat as an ACP session, with
//! the dangerous-command approvals bridged to the panel.
//!
//! # The hosting design: one server, many chats
//!
//! [`AcpHost`] runs **one** `hermes acp` process for the whole shell and
//! maps chats to ACP sessions, not one process per chat:
//!
//! - the protocol is built for it: `hermes acp` is a multi-session
//!   server (`session/new`, `session/load`, `session/resume`,
//!   `session/close`, per-session state, a shared four-worker executor),
//!   and every ACP message carries the `sessionId` it belongs to;
//! - the cost is one Python agent stack, not one per chat;
//! - per-chat working folders map naturally: `session/new` takes the
//!   session's `cwd`, so each chat's folder is the session's folder
//!   while the server process itself sits in a neutral shared folder;
//! - the approval surface stays single and fail-closed: one connection,
//!   one pending-permission registry keyed by the ACP request id, and
//!   every request resolved through the chat it arrived for.
//!
//! The settings snapshot is fixed like [`super::session::SessionRuntime`]'s:
//! the shell rebuilds the host when the agent settings change (the old
//! server is killed on drop; hermes's own session store survives, and a
//! rebuilt host re-attaches chats with `session/load`).
//!
//! # The wire
//!
//! ACP is JSON-RPC 2.0 over newline-delimited stdio (verified against
//! hermes v1.0.8's `agent-client-protocol` 0.9.0, schema v0.11.2):
//! stdout carries the protocol, stderr the logs. The host sends requests
//! (`initialize`, `session/new`, `session/load`, `session/prompt`,
//! `session/cancel`, `session/close`, `session/set_mode`) and reads
//! three kinds of message back: responses to its requests,
//! `session/update` notifications (mapped to [`AgentEvent`]s and info
//! updates), and `session/request_permission` requests — the agent's
//! dangerous-command approval ask, which becomes an
//! [`AcpEvent::PermissionRequest`] on the sink and a panel decision that
//! goes back on the wire. The policy the decisions follow lives in
//! [`super::confirm`]. Frames are read with a bound: a line over
//! [`MAX_FRAME_BYTES`] is drained, dropped and logged (framing intact),
//! so a corrupt or hostile peer cannot grow the reader without bound;
//! an ask dropped that way self-denies on Hermes's own timeout.
//!
//! # The event channel
//!
//! The host takes a sink at construction and pushes every [`AcpEvent`]
//! to it from its reader thread (the callback must not panic or block
//! long, as with [`super::session::SessionRuntime::send_streaming`]).
//! [`crate::app`] wires the sink to the Tauri events:
//!
//! - [`AGENT_EVENT`] (`joseph-desktop://agent-event`, the existing B2
//!   channel): [`AcpEvent::TurnEvent`] — the normalized [`AgentEvent`]
//!   stream of a turn (text deltas, tool calls, the synthesized result);
//! - [`ACP_PERMISSION_REQUEST`]: [`AcpEvent::PermissionRequest`] —
//!   `{chat_id, request}` with the option set, for the approval card;
//! - [`ACP_PERMISSION_RESOLVED`]: [`AcpEvent::PermissionResolved`] —
//!   the card closes when the user answers, Hermes times out, or the
//!   server goes away;
//! - [`ACP_INFO`]: [`AcpEvent::Info`] — usage, plan and session-mode
//!   updates;
//! - [`ACP_SESSION`]: [`AcpEvent::Session`] — the chat's state
//!   snapshot on every transition;
//! - [`ACP_SERVER`]: [`AcpEvent::Server`] — the server started or died.
//!
//! # The environment and the hard rules
//!
//! The server is spawned with the bridge's exact policy
//! ([`super::bridge`]): `env_clear` plus the
//! [`super::bridge::AgentKind::passes_env`] allowlist, so no `JOSEPH_*`
//! or `HERMES_*` variable reaches it — no `HERMES_YOLO_MODE`, no
//! `HERMES_INTERACTIVE`, no `HERMES_GATEWAY_SESSION` — and the profile
//! is selected with the validated global `-p NAME` flag before the
//! `acp` subcommand. The host never passes `--yolo`, never switches a
//! session mode on the user's behalf, and never auto-approves: an
//! unanswered request is Hermes's own timeout deny, and an unmapped,
//! malformed or duplicate-id request is denied here.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

use super::bridge::{AgentBridge, AgentKind, AgentSettings, MAX_PROMPT_BYTES};
use super::confirm::{
    ApprovalsError, ApprovalsPolicy, ConfirmError, ConfirmationPolicy, PermissionDecision,
};
use super::events::{AgentEvent, TokenUsage, TurnResult};
use super::session::session_name;

/// The event carrying one parsed [`AgentEvent`] of a chat's ACP turn —
/// the existing B2 channel, reused: the [`crate::app`] sink emits the
/// [`TurnEvent`] variant as [`crate::chat_session::ChatEvent`].
pub use crate::chat_session::AGENT_EVENT;

/// The event carrying a dangerous-command approval ask: the
/// [`PermissionRequestEvent`] payload `{chat_id, request}`, filtered by
/// the window on its `chat_id`.
pub const ACP_PERMISSION_REQUEST: &str = "joseph-desktop://agent-permission-request";

/// The event closing an approval card: the [`PermissionResolvedEvent`]
/// payload `{chat_id, request_id, resolution}`.
pub const ACP_PERMISSION_RESOLVED: &str = "joseph-desktop://agent-permission-resolved";

/// The event carrying usage, plan and session-mode updates: the
/// [`AcpInfoEvent`] payload `{chat_id, update}`.
pub const ACP_INFO: &str = "joseph-desktop://agent-acp-info";

/// The event carrying a chat's state snapshot on every transition: the
/// [`AcpSessionEvent`] payload `{chat_id, state}`.
pub const ACP_SESSION: &str = "joseph-desktop://agent-acp-session";

/// The event carrying the server's lifecycle: the
/// [`AcpServerEventPayload`] payload `{event}` — started or gone.
pub const ACP_SERVER: &str = "joseph-desktop://agent-acp-server";

/// The ACP protocol version the host speaks (the installed hermes
/// v1.0.8 pins `agent-client-protocol`'s `PROTOCOL_VERSION` to 1).
pub const PROTOCOL_VERSION: i64 = 1;

/// The deadline of the `initialize` handshake and the session RPCs.
const SESSION_TIMEOUT: Duration = Duration::from_secs(60);

/// The deadline of a small management RPC (`session/close`,
/// `session/set_mode`).
const MANAGEMENT_TIMEOUT: Duration = Duration::from_secs(30);

/// The poll interval of the turn wait (the deadline pauses during it
/// while an approval card waits on the user).
const POLL: Duration = Duration::from_millis(200);

/// The most tool-call titles remembered per chat (for naming the
/// results), oldest first.
const TOOL_TITLE_CACHE: usize = 64;

/// The most stderr lines kept for the diagnostics tail.
const STDERR_TAIL_LINES: usize = 200;

/// The most bytes of one protocol frame kept from the server's stdout.
/// A line larger than this is corrupt or hostile: its remainder is
/// drained and dropped (the stream stays framed), the drop is logged,
/// and the connection lives on — an unanswered ask self-denies on
/// Hermes's own timeout and a missed response hits the host's
/// deadline. Generous for legitimate frames: Hermes's edit-approval
/// asks carry file contents in their diff.
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// The most bytes of one stderr line kept for the diagnostics tail.
/// The tail travels to the panel on every status read; a
/// pathological log line must not bloat it.
const STDERR_LINE_BYTES: usize = 4096;

/// Returns the web contract's name of `kind` (the same mapping
/// [`crate::app`] uses for the agent status).
fn backend_name(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::ClaudeCode => "claude",
        AgentKind::Codex => "codex",
        AgentKind::Hermes => "hermes",
    }
}

/// Maps a bridge error onto the ACP error: the locate and profile rules
/// report the same things the host reports, so the message stays the
/// bridge's.
fn map_bridge_error(err: super::bridge::AgentError) -> AcpError {
    use super::bridge::AgentError;
    match err {
        AgentError::Disabled => AcpError::Disabled,
        AgentError::NotFound(name) => AcpError::NotFound(name),
        AgentError::RelativePath(path) => AcpError::RelativePath(path),
        AgentError::BadProfile(name) => AcpError::BadProfile(name),
        other => AcpError::Io(io::Error::other(other.to_string())),
    }
}

/// Why an ACP-hosted turn could not run or did not finish.
#[derive(Debug, thiserror::Error)]
pub enum AcpError {
    /// Reports that the user has not turned the agent bridge on.
    #[error("the local agent bridge is turned off")]
    Disabled,
    /// Reports that the CLI was not found.
    #[error("`{0}` was not found; install it or set its path")]
    NotFound(String),
    /// Reports a configured path that is not absolute.
    #[error("the agent path must be absolute: {0}")]
    RelativePath(PathBuf),
    /// Reports a Hermes profile name the CLI would reject.
    #[error("the Hermes profile name is not valid: {0}")]
    BadProfile(String),
    /// Reports a chat id that cannot become a session.
    #[error("the chat id {0} cannot be used as a session name")]
    BadChatId(String),
    /// Reports a chat working folder that is not absolute.
    #[error("the chat working folder must be absolute: {0}")]
    RelativeWorkdir(PathBuf),
    /// Reports a prompt larger than [`MAX_PROMPT_BYTES`] or an empty one.
    #[error("the prompt must be 1 to {MAX_PROMPT_BYTES} bytes")]
    BadPrompt,
    /// Reports a session mode the protocol does not know.
    #[error("the session mode must be `default`, `accept_edits` or `dont_ask`: {0}")]
    BadMode(String),
    /// Reports a backend the ACP transport does not host (hermes only;
    /// Claude Code and Codex keep the per-turn subprocess runtime).
    #[error("the {0} backend has no ACP transport yet")]
    UnsupportedBackend(String),
    /// Reports a chat the host has not started.
    #[error("the chat {0} has not been started")]
    NotStarted(String),
    /// Reports an operation that found the server gone: the panel
    /// starts the chat again to re-attach its session.
    #[error("the hermes ACP server is not running")]
    ServerGone,
    /// Reports a JSON-RPC error the agent answered with.
    #[error("the agent answered with error {code}: {message}")]
    Rpc {
        /// Holds the JSON-RPC error code.
        code: i64,
        /// Holds the agent's error message.
        message: String,
    },
    /// Reports a session the agent does not know (its `session/load`
    /// answered null).
    #[error("the agent does not know the session {0}")]
    SessionNotFound(String),
    /// Reports a turn past its deadline; the turn was cancelled. The
    /// deadline pauses while an approval card waits on the user.
    #[error("the turn did not finish within {0:?}")]
    TimedOut(Duration),
    /// Reports a failure to start or talk to the process.
    #[error("the agent could not be run: {0}")]
    Io(#[from] io::Error),
    /// Reports a message that is not the JSON the protocol speaks.
    #[error("the ACP message could not be parsed: {0}")]
    Json(#[from] serde_json::Error),
    /// Reports a confirmation answer the policy rejected.
    #[error(transparent)]
    Confirm(#[from] ConfirmError),
    /// Reports the approvals settings that could not be located.
    #[error(transparent)]
    Approvals(#[from] ApprovalsError),
}

/// One permission option the agent offered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AcpPermissionOption {
    /// Holds the option id the decision carries back (`allow_once`,
    /// `allow_session`, `allow_always`, `deny` or `deny_always`).
    pub option_id: String,
    /// Holds the protocol's hint about the option's nature (`allow_once`,
    /// `allow_always`, `reject_once`, `reject_always`).
    pub kind: String,
    /// Holds the human-readable label the agent wrote for the panel.
    pub name: String,
}

/// One dangerous-command approval ask, on the wire
/// ([`ACP_PERMISSION_REQUEST`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AcpPermissionRequest {
    /// Holds the JSON-RPC id of the request; the panel echoes it in its
    /// decision (`agent_permission_respond`).
    pub request_id: i64,
    /// Holds the ACP session the request arrived for.
    pub session_id: String,
    /// Holds the agent's tool-call id of the ask (Hermes's
    /// `perm-check-N`).
    pub tool_call_id: String,
    /// Holds the tool kind (`execute`, `edit`, …).
    pub kind: Option<String>,
    /// Holds the agent's title for the ask.
    pub title: Option<String>,
    /// Holds the command the agent wants to run (dangerous-command
    /// approvals), when the ask carries one.
    pub command: Option<String>,
    /// Holds the agent's description of the action, when reported.
    pub description: Option<String>,
    /// Holds the raw input the agent attached (Hermes:
    /// `{command, description}` for commands, `{tool, arguments}` for
    /// file edits), so the panel can render what the agent did not name.
    pub raw_input: Option<Value>,
    /// Holds the options the panel may choose from, in the agent's order.
    pub options: Vec<AcpPermissionOption>,
}

/// How a pending approval card stopped pending.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "by", rename_all = "snake_case")]
pub enum AcpResolution {
    /// The user answered; carries the option id.
    User {
        /// Holds the option id the panel chose.
        option_id: String,
    },
    /// Hermes's approvals timeout self-denied it (nobody answered in
    /// time).
    Timeout,
    /// The server went away with the card open.
    ServerGone,
    /// The request arrived for a session the host cannot map to a chat;
    /// the host denied it without asking (fail-closed).
    UnmappedSession,
}

/// One plan entry of a plan update.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AcpPlanEntry {
    /// Holds what the task aims to accomplish.
    pub content: String,
    /// Holds the priority (`high`, `medium`, `low`).
    pub priority: String,
    /// Holds the status (`pending`, `in_progress`, `completed`).
    pub status: String,
}

/// One usage update (the context window's fill), on the wire
/// ([`ACP_INFO`]).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AcpUsageUpdate {
    /// Holds the tokens currently in context.
    pub used: u64,
    /// Holds the total context window size in tokens.
    pub size: u64,
    /// Holds the cumulative session cost, when reported.
    pub cost: Option<Value>,
}

/// One session mode the agent offers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AcpSessionMode {
    /// Holds the mode id.
    pub id: String,
    /// Holds the mode's display name.
    pub name: String,
    /// Holds the mode's description.
    pub description: String,
}

/// One session-mode update, on the wire ([`ACP_INFO`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AcpModeUpdate {
    /// Holds the mode id now in effect (`default`, `accept_edits`,
    /// `dont_ask`).
    pub current_mode_id: String,
    /// Holds the modes the agent offers, when it listed them.
    pub available_modes: Vec<AcpSessionMode>,
}

/// An info update of one chat's session, on the wire ([`ACP_INFO`]).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AcpInfoUpdate {
    /// The context window's fill changed.
    Usage(AcpUsageUpdate),
    /// The agent's plan was replaced.
    Plan {
        /// Holds the complete new plan.
        entries: Vec<AcpPlanEntry>,
    },
    /// The session mode changed.
    Mode(AcpModeUpdate),
}

/// Whether a chat's turn is running.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpChatPhase {
    /// The chat accepts prompts.
    #[default]
    Idle,
    /// A prompt is in flight with the agent.
    Running,
    /// A permission card waits on the user (while a prompt is in
    /// flight).
    AwaitingApproval,
}

/// A snapshot of one chat's ACP state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AcpChatState {
    /// Holds the chat the panel thread id names.
    pub chat_id: String,
    /// Holds the ACP session id the chat is attached to.
    pub session_id: String,
    /// Holds the session's working folder (the chat's).
    pub workdir: PathBuf,
    /// Holds whether a turn runs or a card waits.
    pub phase: AcpChatPhase,
    /// Holds the session mode in effect (`default`, `accept_edits`,
    /// `dont_ask`), when reported.
    pub mode: Option<String>,
    /// Holds how many prompts the agent has in flight for the chat.
    pub prompts_in_flight: usize,
    /// Holds how many permission cards wait on the user.
    pub pending_permissions: usize,
    /// Holds how many turns the chat has completed.
    pub turns: u64,
    /// Holds how many `session/update` notifications the chat's
    /// updates carried that this host does not map (protocol drift
    /// stays visible).
    pub ignored_updates: usize,
    /// Holds the server generation hosting the session.
    pub server_generation: u64,
    /// Holds whether the last start re-attached an existing ACP
    /// session instead of creating one.
    pub reattached: bool,
}

/// What one finished ACP turn returned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AcpTurnReceipt {
    /// Holds the agent's stop reason (`end_turn`, `cancelled`,
    /// `refusal`, `max_tokens`, `max_turn_requests`).
    pub stop_reason: String,
    /// Holds the turn's token counts, when the agent reported them.
    pub usage: Option<TokenUsage>,
}

/// Facts about the running ACP server.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct AcpServerInfo {
    /// Holds the agent's name from the handshake, when reported.
    pub name: Option<String>,
    /// Holds the agent's version from the handshake, when reported.
    pub version: Option<String>,
    /// Holds the protocol version the agent answered with.
    pub protocol_version: i64,
}

/// The read-only ACP status the panel shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AcpStatus {
    /// Holds whether the user turned the bridge on.
    pub enabled: bool,
    /// Holds the backend name the web contract uses (`hermes` for the
    /// ACP transport; another kind means the panel still uses the
    /// per-turn runtime).
    pub kind: String,
    /// Holds the Hermes profile name, or `None` for the default.
    pub hermes_profile: Option<String>,
    /// Holds whether the server process is running.
    pub server_running: bool,
    /// Holds the current server generation (0 when none ran yet).
    pub server_generation: u64,
    /// Holds the handshake facts, when the server completed one.
    pub agent: Option<AcpServerInfo>,
    /// Holds the ids of the chats the host knows.
    pub chats: Vec<String>,
    /// Holds the tail of the server's stderr (its diagnostics), capped.
    pub stderr_tail: String,
}

/// One thing the host pushes to its sink, from the reader thread.
#[derive(Clone, Debug)]
pub enum AcpEvent {
    /// A normalized [`AgentEvent`] of a chat's turn (the B2 event
    /// channel carries it).
    TurnEvent {
        /// Holds the chat the event belongs to.
        chat_id: String,
        /// Holds the event.
        event: AgentEvent,
    },
    /// A dangerous-command approval ask; the card stays open until the
    /// panel decides (or Hermes times out).
    PermissionRequest {
        /// Holds the chat the request arrived for.
        chat_id: String,
        /// Holds the request with its option set.
        request: AcpPermissionRequest,
    },
    /// An approval card stopped pending.
    PermissionResolved {
        /// Holds the chat the request arrived for.
        chat_id: String,
        /// Holds the JSON-RPC id the request carried.
        request_id: i64,
        /// Holds how it resolved.
        resolution: AcpResolution,
    },
    /// A usage, plan or mode update of a chat's session.
    Info {
        /// Holds the chat the update belongs to.
        chat_id: String,
        /// Holds the update.
        update: AcpInfoUpdate,
    },
    /// A chat's state snapshot on a transition.
    Session {
        /// Holds the chat the snapshot belongs to.
        chat_id: String,
        /// Holds the snapshot.
        state: AcpChatState,
    },
    /// The server started or died.
    Server(AcpServerLifecycle),
}

/// The server's lifecycle event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AcpServerLifecycle {
    /// The server completed its handshake.
    Started {
        /// Holds the handshake facts.
        info: AcpServerInfo,
        /// Holds the server generation.
        generation: u64,
    },
    /// The server process went away.
    Gone {
        /// Holds the generation that died.
        generation: u64,
        /// Holds the stderr tail of the dead server.
        stderr: String,
    },
}

/// The approval-card payload on [`ACP_PERMISSION_REQUEST`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PermissionRequestEvent {
    /// Holds the chat the request arrived for.
    pub chat_id: String,
    /// Holds the request.
    pub request: AcpPermissionRequest,
}

/// The approval-card closure on [`ACP_PERMISSION_RESOLVED`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PermissionResolvedEvent {
    /// Holds the chat the request arrived for.
    pub chat_id: String,
    /// Holds the JSON-RPC id the request carried.
    pub request_id: i64,
    /// Holds how it resolved.
    pub resolution: AcpResolution,
}

/// The info-update payload on [`ACP_INFO`].
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AcpInfoEvent {
    /// Holds the chat the update belongs to.
    pub chat_id: String,
    /// Holds the update.
    pub update: AcpInfoUpdate,
}

/// The state-snapshot payload on [`ACP_SESSION`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AcpSessionEvent {
    /// Holds the chat the snapshot belongs to.
    pub chat_id: String,
    /// Holds the snapshot.
    pub state: AcpChatState,
}

/// The lifecycle payload on [`ACP_SERVER`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AcpServerEventPayload {
    /// Holds the lifecycle event.
    pub event: AcpServerEvent,
}

/// The server lifecycle on the wire.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AcpServerEvent {
    /// The server completed its handshake.
    Started {
        /// Holds the generation.
        generation: u64,
        /// Holds the handshake facts.
        info: AcpServerInfo,
    },
    /// The server process went away.
    Gone {
        /// Holds the generation that died.
        generation: u64,
        /// Holds the stderr tail of the dead server.
        stderr: String,
    },
}

impl From<&AcpServerLifecycle> for AcpServerEvent {
    /// Returns the lifecycle event in its wire shape.
    fn from(lifecycle: &AcpServerLifecycle) -> AcpServerEvent {
        match lifecycle {
            AcpServerLifecycle::Started { info, generation } => AcpServerEvent::Started {
                generation: *generation,
                info: info.clone(),
            },
            AcpServerLifecycle::Gone { generation, stderr } => AcpServerEvent::Gone {
                generation: *generation,
                stderr: stderr.clone(),
            },
        }
    }
}

/// The sink the host pushes its [`AcpEvent`]s to; it must not panic or
/// block long (it runs on the host's reader thread).
pub type AcpSink = Arc<dyn Fn(&AcpEvent) + Send + Sync>;

/// The state shared between the host, its reader thread and its stderr
/// thread.
struct Core {
    /// Holds the shared state.
    state: Mutex<State>,
    /// Holds the sink every event goes through.
    sink: AcpSink,
    /// Holds the stderr lines of the current server, capped.
    stderr: Mutex<VecDeque<String>>,
}

/// The host's shared state.
struct State {
    /// Holds the running server, while one runs.
    server: Option<Server>,
    /// Holds the server generation counter (0: none ran yet).
    generation: u64,
    /// Holds the handshake facts of the current server.
    agent: Option<AcpServerInfo>,
    /// Holds the chats, keyed by panel thread id.
    chats: HashMap<String, Chat>,
    /// Holds the reverse map: ACP session id to chat id.
    session_chats: HashMap<String, String>,
    /// Holds the senders of the host's in-flight requests, by id.
    responses: HashMap<i64, Sender<Result<Value, AcpError>>>,
    /// Holds which chat a prompt request belongs to, by id.
    prompt_routes: HashMap<i64, String>,
    /// Holds the pending permission requests, by JSON-RPC id.
    pending: HashMap<i64, PendingPermission>,
    /// Holds the next host request id (the agent's own ids start at 0;
    /// the host's start higher so the two never read alike).
    next_request_id: i64,
}

/// The running `hermes acp` server.
struct Server {
    /// Holds the child process; the host kills it on shutdown.
    child: Mutex<Child>,
    /// Holds the writer of the JSON-RPC frames.
    stdin: Mutex<std::process::ChildStdin>,
    /// Holds whether the process is the live one.
    alive: AtomicBool,
}

/// One pending approval card.
struct PendingPermission {
    /// Holds the chat the request arrived for.
    chat_id: String,
    /// Holds the agent's tool-call id (its `perm-check-N`).
    tool_call_id: String,
    /// Holds the option ids the request offered.
    option_ids: Vec<String>,
}

/// One chat's host state.
struct Chat {
    /// Holds the ACP session id.
    session_id: String,
    /// Holds the session's working folder.
    workdir: PathBuf,
    /// Holds the server generation hosting the session.
    generation: u64,
    /// Holds how many prompts the agent has in flight.
    prompts_in_flight: usize,
    /// Holds how many permission cards wait.
    pending: usize,
    /// Holds how many turns completed.
    turns: u64,
    /// Holds the session mode, when reported.
    mode: Option<String>,
    /// Holds the recent tool-call titles, for naming results.
    tool_titles: VecDeque<(String, String)>,
    /// Holds the unmapped `session/update` notifications counted.
    ignored_updates: usize,
}

impl Chat {
    /// Returns a fresh chat's state.
    fn new(session_id: String, workdir: PathBuf, generation: u64) -> Chat {
        Chat {
            session_id,
            workdir,
            generation,
            prompts_in_flight: 0,
            pending: 0,
            turns: 0,
            mode: None,
            tool_titles: VecDeque::new(),
            ignored_updates: 0,
        }
    }

    /// Returns the chat's phase.
    fn phase(&self) -> AcpChatPhase {
        if self.pending > 0 {
            AcpChatPhase::AwaitingApproval
        } else if self.prompts_in_flight > 0 {
            AcpChatPhase::Running
        } else {
            AcpChatPhase::Idle
        }
    }

    /// Returns the chat's state snapshot.
    fn state(&self, chat_id: &str, reattached: bool) -> AcpChatState {
        AcpChatState {
            chat_id: chat_id.to_string(),
            session_id: self.session_id.clone(),
            workdir: self.workdir.clone(),
            phase: self.phase(),
            mode: self.mode.clone(),
            prompts_in_flight: self.prompts_in_flight,
            pending_permissions: self.pending,
            turns: self.turns,
            ignored_updates: self.ignored_updates,
            server_generation: self.generation,
            reattached,
        }
    }

    /// Remembers a tool call's title, capped at [`TOOL_TITLE_CACHE`].
    fn remember_tool(&mut self, call_id: &str, title: &str) {
        if title.is_empty() {
            return;
        }
        self.tool_titles
            .push_back((call_id.to_string(), title.to_string()));
        while self.tool_titles.len() > TOOL_TITLE_CACHE {
            self.tool_titles.pop_front();
        }
    }

    /// Returns the remembered title of a tool call.
    fn tool_title(&self, call_id: &str) -> Option<String> {
        self.tool_titles
            .iter()
            .find(|(id, _)| id == call_id)
            .map(|(_, title)| title.clone())
    }
}

impl Core {
    /// Returns a fresh core with `sink`.
    fn new(sink: AcpSink) -> Core {
        Core {
            state: Mutex::new(State {
                server: None,
                generation: 0,
                agent: None,
                chats: HashMap::new(),
                session_chats: HashMap::new(),
                responses: HashMap::new(),
                prompt_routes: HashMap::new(),
                pending: HashMap::new(),
                next_request_id: 1000,
            }),
            sink,
            stderr: Mutex::new(VecDeque::new()),
        }
    }

    /// Takes the state lock, ignoring a panic in another thread.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records one stderr line in the capped tail.
    fn push_stderr(&self, line: &str) {
        let mut tail = self.stderr.lock().unwrap_or_else(PoisonError::into_inner);
        tail.push_back(line.to_string());
        while tail.len() > STDERR_TAIL_LINES {
            tail.pop_front();
        }
    }

    /// Empties the stderr tail (a new server generation starts clean).
    fn clear_stderr(&self) {
        self.stderr
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// Returns the joined stderr tail.
    fn stderr_tail(&self) -> String {
        let tail = self.stderr.lock().unwrap_or_else(PoisonError::into_inner);
        tail.iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Writes one JSON-RPC frame to the server's stdin.
    fn write_frame(&self, frame: &Value) -> Result<(), AcpError> {
        let mut line = serde_json::to_string(frame)?;
        line.push('\n');
        let state = self.lock();
        let Some(server) = &state.server else {
            return Err(AcpError::ServerGone);
        };
        let mut stdin = server.stdin.lock().unwrap_or_else(PoisonError::into_inner);
        stdin.write_all(line.as_bytes())?;
        stdin.flush()?;
        Ok(())
    }

    /// Sends a request and waits for its response with a deadline; the
    /// deadline never pauses (only [`Core::await_turn_response`] does).
    fn request(&self, method: &str, params: Value, deadline: Duration) -> Result<Value, AcpError> {
        let (id, rx) = self.register_request();
        let frame =
            serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if let Err(err) = self.write_frame(&frame) {
            self.forget_request(id);
            return Err(err);
        }
        self.await_response(id, rx, deadline, None)
    }

    /// Registers one outgoing request and returns its id and the
    /// receiver of its response.
    fn register_request(&self) -> (i64, std::sync::mpsc::Receiver<Result<Value, AcpError>>) {
        let mut state = self.lock();
        let id = state.next_request_id;
        state.next_request_id += 1;
        let (tx, rx) = mpsc::channel();
        state.responses.insert(id, tx);
        (id, rx)
    }

    /// Sends a notification (no response expected).
    fn notify(&self, method: &str, params: Value) -> Result<(), AcpError> {
        self.write_frame(&serde_json::json!({"jsonrpc": "2.0", "method": method, "params": params}))
    }

    /// Waits for the response of request `id`; while `pause_chat` names
    /// a chat with a pending approval card the deadline pauses — the
    /// clock is the user's, not the server's.
    fn await_response(
        &self,
        id: i64,
        rx: std::sync::mpsc::Receiver<Result<Value, AcpError>>,
        deadline: Duration,
        pause_chat: Option<&str>,
    ) -> Result<Value, AcpError> {
        let mut deadline_at = Instant::now() + deadline;
        loop {
            match rx.recv_timeout(POLL) {
                Ok(result) => {
                    self.forget_request(id);
                    return result;
                }
                Err(RecvTimeoutError::Timeout) => {
                    if pause_chat.is_some_and(|chat| self.chat_pending(chat)) {
                        deadline_at += POLL;
                        continue;
                    }
                    if Instant::now() >= deadline_at {
                        self.forget_request(id);
                        return Err(AcpError::TimedOut(deadline));
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.forget_request(id);
                    return Err(AcpError::ServerGone);
                }
            }
        }
    }

    /// Returns whether `chat` has a permission card waiting on the user.
    fn chat_pending(&self, chat_id: &str) -> bool {
        let state = self.lock();
        state
            .chats
            .get(chat_id)
            .is_some_and(|chat| chat.pending > 0)
    }

    /// Drops the records of a finished request.
    fn forget_request(&self, id: i64) {
        let mut state = self.lock();
        state.responses.remove(&id);
        state.prompt_routes.remove(&id);
    }

    /// Routes one message read from the server's stdout.
    fn handle_message(&self, message: &Value) {
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").cloned();
        match (method, id) {
            (Some(method), Some(id)) => self.handle_request(method, &id, message.get("params")),
            (Some("session/update"), None) => self.handle_session_update(message.get("params")),
            (Some(_), None) => {}
            (None, Some(id)) => self.handle_response(&id, message),
            (None, None) => {}
        }
    }

    /// Routes a response to one of the host's requests.
    fn handle_response(&self, id: &Value, message: &Value) {
        let Some(id) = id.as_i64() else { return };
        let sender = self.lock().responses.remove(&id);
        let Some(sender) = sender else { return };
        let result = match message.get("error") {
            Some(error) => Err(AcpError::Rpc {
                code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
                message: error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("the agent reported an error")
                    .to_string(),
            }),
            None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
        };
        let _ = sender.send(result);
    }

    /// Routes one request the agent sent: the only one the host knows
    /// is the approval ask; anything else gets a method-not-found
    /// answer so the agent is never left waiting.
    fn handle_request(&self, method: &str, id: &Value, params: Option<&Value>) {
        if method == "session/request_permission" {
            self.handle_permission_request(id, params);
            return;
        }
        let error = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": -32601, "message": format!("the client does not support {method}")},
        });
        let _ = self.write_frame(&error);
    }

    /// Writes the fail-closed denial of one request (the protocol's
    /// cancelled outcome): an unmapped session, an unparsable request or
    /// a vanished chat can never execute anything.
    fn deny_request(&self, request_id: i64) {
        let decision = PermissionDecision::unknown_session();
        let frame =
            serde_json::json!({"jsonrpc": "2.0", "id": request_id, "result": decision.to_wire()});
        let _ = self.write_frame(&frame);
    }

    /// Registers one approval ask and pushes it to the sink. A frame
    /// the protocol cannot act on is answered fail-closed — an error
    /// or a cancellation — never silently dropped: the agent must not
    /// be left waiting on a request this host cannot process.
    fn handle_permission_request(&self, id: &Value, params: Option<&Value>) {
        let Some(request_id) = id.as_i64() else {
            // The registry is keyed by numeric ids; answer with an
            // error echoing the frame's own id so the agent is never
            // left waiting.
            let error = serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32600, "message": "the permission request carries no numeric id"},
            });
            let _ = self.write_frame(&error);
            self.push_stderr("the ACP server sent a permission request without a numeric id");
            return;
        };
        let Some(params) = params else {
            // Fail-closed: a request that carries no params names no
            // session and maps to no chat.
            self.deny_request(request_id);
            self.push_stderr(&format!(
                "denied permission request {request_id}: the request names no session"
            ));
            return;
        };
        let Some(session_id) = params.get("sessionId").and_then(Value::as_str) else {
            // Fail-closed: a session id of the wrong type names no session.
            self.deny_request(request_id);
            self.push_stderr(&format!(
                "denied permission request {request_id}: the request names no session"
            ));
            return;
        };
        let chat_id = self.lock().session_chats.get(session_id).cloned();
        let Some(chat_id) = chat_id else {
            // Fail-closed: an unmapped session can never execute.
            self.deny_request(request_id);
            self.push_stderr(&format!(
                "denied permission request {request_id}: session {session_id} maps to no chat"
            ));
            return;
        };
        let Some(request) = parse_permission_request(request_id, session_id, params) else {
            self.deny_request(request_id);
            return;
        };
        let snapshot = {
            let mut state = self.lock();
            // The registry is keyed by request id: a second ask reusing
            // a pending id would replace the first card and orphan its
            // chat's counter — the card could never be answered and the
            // chat's turn deadline would pause forever. Deny the
            // duplicate instead and keep the first card intact.
            if state.pending.contains_key(&request_id) {
                drop(state);
                self.deny_request(request_id);
                self.push_stderr(&format!(
                    "denied permission request {request_id}: its id is already pending"
                ));
                return;
            }
            let Some(chat) = state.chats.get_mut(&chat_id) else {
                drop(state);
                self.deny_request(request_id);
                return;
            };
            chat.pending += 1;
            let snapshot = chat.state(&chat_id, false);
            let option_ids = request
                .options
                .iter()
                .map(|o| o.option_id.clone())
                .collect();
            state.pending.insert(
                request_id,
                PendingPermission {
                    chat_id: chat_id.clone(),
                    tool_call_id: request.tool_call_id.clone(),
                    option_ids,
                },
            );
            snapshot
        };
        (self.sink)(&AcpEvent::PermissionRequest {
            chat_id: chat_id.clone(),
            request,
        });
        (self.sink)(&AcpEvent::Session {
            chat_id,
            state: snapshot,
        });
    }

    /// Routes one `session/update` notification to its chat's mapping:
    /// text deltas, tool calls and results become [`AgentEvent`]s,
    /// usage/plan/mode become info updates, and a terminal tool-call
    /// update also closes the approval card it matches.
    fn handle_session_update(&self, params: Option<&Value>) {
        let Some(params) = params else { return };
        let Some(session_id) = params.get("sessionId").and_then(Value::as_str) else {
            return;
        };
        let Some(update) = params.get("update") else {
            return;
        };
        let chat_id = self.lock().session_chats.get(session_id).cloned();
        let Some(chat_id) = chat_id else { return };
        let tag = update
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or("");
        match tag {
            "agent_message_chunk" => {
                let text = chunk_text(update);
                if !text.is_empty() {
                    (self.sink)(&AcpEvent::TurnEvent {
                        chat_id,
                        event: AgentEvent::TextDelta(text),
                    });
                }
            }
            "tool_call" => {
                let call_id = update
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let title = update
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let input = update.get("rawInput").cloned();
                {
                    let mut state = self.lock();
                    if let Some(chat) = state.chats.get_mut(&chat_id) {
                        chat.remember_tool(&call_id, &title);
                    }
                }
                (self.sink)(&AcpEvent::TurnEvent {
                    chat_id,
                    event: AgentEvent::ToolUse {
                        name: if title.is_empty() {
                            "tool".to_string()
                        } else {
                            title
                        },
                        call_id: Some(call_id),
                        input,
                    },
                });
            }
            "tool_call_update" => self.handle_tool_call_update(&chat_id, update),
            "usage_update" => {
                let usage = AcpUsageUpdate {
                    used: update.get("used").and_then(Value::as_u64).unwrap_or(0),
                    size: update.get("size").and_then(Value::as_u64).unwrap_or(0),
                    cost: update.get("cost").cloned(),
                };
                (self.sink)(&AcpEvent::Info {
                    chat_id,
                    update: AcpInfoUpdate::Usage(usage),
                });
            }
            "plan" => {
                let entries = update
                    .get("entries")
                    .and_then(Value::as_array)
                    .map(|entries| {
                        entries
                            .iter()
                            .filter_map(|entry| {
                                Some(AcpPlanEntry {
                                    content: entry
                                        .get("content")
                                        .and_then(Value::as_str)?
                                        .to_string(),
                                    priority: entry
                                        .get("priority")
                                        .and_then(Value::as_str)
                                        .unwrap_or("medium")
                                        .to_string(),
                                    status: entry
                                        .get("status")
                                        .and_then(Value::as_str)
                                        .unwrap_or("pending")
                                        .to_string(),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                (self.sink)(&AcpEvent::Info {
                    chat_id,
                    update: AcpInfoUpdate::Plan { entries },
                });
            }
            "current_mode_update" => {
                let mode = AcpModeUpdate {
                    current_mode_id: update
                        .get("currentModeId")
                        .and_then(Value::as_str)
                        .unwrap_or("default")
                        .to_string(),
                    available_modes: update
                        .get("availableModes")
                        .and_then(Value::as_array)
                        .map(|modes| {
                            modes
                                .iter()
                                .filter_map(|mode| {
                                    Some(AcpSessionMode {
                                        id: mode.get("id").and_then(Value::as_str)?.to_string(),
                                        name: mode
                                            .get("name")
                                            .and_then(Value::as_str)
                                            .unwrap_or("")
                                            .to_string(),
                                        description: mode
                                            .get("description")
                                            .and_then(Value::as_str)
                                            .unwrap_or("")
                                            .to_string(),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                };
                let current = mode.current_mode_id.clone();
                {
                    let mut state = self.lock();
                    if let Some(chat) = state.chats.get_mut(&chat_id) {
                        chat.mode = Some(current);
                    }
                }
                (self.sink)(&AcpEvent::Info {
                    chat_id,
                    update: AcpInfoUpdate::Mode(mode),
                });
            }
            // user_message_chunk (the echo of the prompt), thoughts,
            // available commands, config options, session info and
            // resources: this slice does not map them; the chat counts
            // the skip so drift stays visible.
            _ => {
                let mut state = self.lock();
                if let Some(chat) = state.chats.get_mut(&chat_id) {
                    chat.ignored_updates += 1;
                }
            }
        }
    }

    /// Routes one `tool_call_update`: a terminal status closes the tool
    /// call (and any approval card of the same chat matching its id —
    /// Hermes closes the bubble when its timeout self-denies); anything
    /// else is skipped. The card match is chat-scoped: a colliding
    /// tool-call id from another session never closes another chat's
    /// card.
    fn handle_tool_call_update(&self, chat_id: &str, update: &Value) {
        let call_id = update
            .get("toolCallId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let status = update
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !matches!(status.as_str(), "completed" | "failed") {
            return;
        }
        let resolved = {
            let mut state = self.lock();
            let matched = state
                .pending
                .iter()
                .find(|(_, pending)| pending.chat_id == chat_id && pending.tool_call_id == call_id)
                .map(|(id, _)| *id);
            let mut resolved = None;
            if let Some(id) = matched
                && let Some(pending) = state.pending.remove(&id)
            {
                if let Some(chat) = state.chats.get_mut(&pending.chat_id) {
                    chat.pending = chat.pending.saturating_sub(1);
                }
                resolved = Some((id, pending.chat_id));
            }
            resolved
        };
        if let Some((id, chat_id)) = resolved {
            (self.sink)(&AcpEvent::PermissionResolved {
                chat_id,
                request_id: id,
                resolution: AcpResolution::Timeout,
            });
        }
        let name = {
            let state = self.lock();
            state
                .chats
                .get(chat_id)
                .and_then(|chat| chat.tool_title(&call_id))
        };
        (self.sink)(&AcpEvent::TurnEvent {
            chat_id: chat_id.to_string(),
            event: AgentEvent::ToolResult {
                name,
                call_id: Some(call_id),
                output: content_text(update.get("content")),
                duration_ms: None,
                is_error: status == "failed",
            },
        });
    }

    /// Marks every chat idle, fails every in-flight request and every
    /// pending card with `ServerGone`, and reports the server gone.
    fn server_died(&self, generation: u64) {
        let (cards, states, responses) = {
            let mut state = self.lock();
            let cards: Vec<(i64, String)> = state
                .pending
                .drain()
                .map(|(id, pending)| (id, pending.chat_id))
                .collect();
            for chat in state.chats.values_mut() {
                chat.prompts_in_flight = 0;
                chat.pending = 0;
            }
            if let Some(server) = &state.server {
                server.alive.store(false, Ordering::Relaxed);
            }
            let states: Vec<(String, AcpChatState)> = state
                .chats
                .iter()
                .map(|(id, chat)| (id.clone(), chat.state(id, false)))
                .collect();
            let responses: Vec<Sender<Result<Value, AcpError>>> =
                state.responses.drain().map(|(_, sender)| sender).collect();
            (cards, states, responses)
        };
        // Every waiter learns the server is gone at once.
        for sender in responses {
            let _ = sender.send(Err(AcpError::ServerGone));
        }
        for (id, chat_id) in cards {
            (self.sink)(&AcpEvent::PermissionResolved {
                chat_id,
                request_id: id,
                resolution: AcpResolution::ServerGone,
            });
        }
        for (chat_id, state) in states {
            (self.sink)(&AcpEvent::Session { chat_id, state });
        }
        let stderr = self.stderr_tail();
        (self.sink)(&AcpEvent::Server(AcpServerLifecycle::Gone {
            generation,
            stderr,
        }));
    }
}

/// Reads one newline-delimited line, keeping at most `keep` bytes of
/// its content. `leftover` carries the bytes of an unfinished line
/// across calls (one read chunk can end mid-line — or hold several
/// lines). A line longer than `keep` is cut: the remainder is drained
/// and discarded (the stream stays framed and the reader's memory stays
/// bounded), and the flag says the kept content was truncated. A line
/// whose content exceeds `keep` is always cut; one that reaches
/// exactly `keep` depends on the chunk boundaries. `None` ends the
/// stream (EOF with no partial line).
fn read_line_capped(
    reader: &mut impl BufRead,
    leftover: &mut Vec<u8>,
    keep: usize,
) -> io::Result<Option<(String, bool)>> {
    let mut buf = [0u8; 8192];
    let mut kept: Vec<u8> = Vec::new();
    let mut cut = false;
    loop {
        if let Some(pos) = leftover.iter().position(|&b| b == b'\n') {
            let room = keep.saturating_sub(kept.len());
            kept.extend_from_slice(&leftover[..pos.min(room)]);
            cut |= pos > room;
            leftover.drain(..=pos);
            return Ok(Some((String::from_utf8_lossy(&kept).into_owned(), cut)));
        }
        if !cut {
            let room = keep.saturating_sub(kept.len());
            kept.extend_from_slice(&leftover[..leftover.len().min(room)]);
            if kept.len() >= keep {
                cut = true;
            }
        }
        leftover.clear();
        let n = reader.read(&mut buf)?;
        if n == 0 {
            return Ok(
                (!kept.is_empty()).then(|| (String::from_utf8_lossy(&kept).into_owned(), cut))
            );
        }
        leftover.extend_from_slice(&buf[..n]);
    }
}

/// The ACP host: one long-lived `hermes acp` server, every chat an ACP
/// session, every approval bridged to the panel.
///
/// Not `Clone`: cloning would fork the server and the chat state. The
/// shell holds one behind an [`AcpRegistry`] and rebuilds it when the
/// agent settings change (the drop kills the server; hermes's session
/// store survives and a fresh host re-attaches the chats).
pub struct AcpHost {
    /// Holds the settings snapshot the host runs under.
    settings: AgentSettings,
    /// Holds the neutral folder the server process itself runs in.
    server_dir: PathBuf,
    /// Holds the parent-environment snapshot every spawn filters.
    parent_env: Vec<(OsString, OsString)>,
    /// Holds the shared state and the sink.
    core: Arc<Core>,
    /// Holds the policy the approval decisions follow.
    policy: ConfirmationPolicy,
    /// Holds the spawn serialization: one server at a time.
    spawn_lock: Mutex<()>,
}

impl AcpHost {
    /// Returns a host running chats under `settings`: the server spawns
    /// lazily on the first [`AcpHost::start`] or [`AcpHost::send`],
    /// with the bridge's environment policy (the `JOSEPH_*`/`HERMES_*`
    /// deny rules and the allowlist) and the validated `-p NAME` profile
    /// flag before the `acp` subcommand. `server_dir` is the neutral
    /// folder the server process runs in (each chat's session carries
    /// its own `cwd`); `parent_env` is the snapshot every spawn filters.
    pub fn new(
        settings: AgentSettings,
        server_dir: PathBuf,
        parent_env: Vec<(OsString, OsString)>,
        sink: AcpSink,
    ) -> AcpHost {
        AcpHost {
            settings,
            server_dir,
            parent_env,
            core: Arc::new(Core::new(sink)),
            policy: ConfirmationPolicy,
            spawn_lock: Mutex::new(()),
        }
    }

    /// Returns the settings snapshot the host runs under.
    pub const fn settings(&self) -> &AgentSettings {
        &self.settings
    }

    /// Returns the hermes ACP server's state: running or not, the
    /// handshake facts, the chats it knows and the stderr tail. Never
    /// spawns anything.
    pub fn status(&self) -> AcpStatus {
        let state = self.core.lock();
        AcpStatus {
            enabled: self.settings.enabled,
            kind: backend_name(self.settings.kind).to_string(),
            hermes_profile: self.settings.hermes_profile.clone(),
            server_running: state
                .server
                .as_ref()
                .is_some_and(|server| server.alive.load(Ordering::Relaxed)),
            server_generation: state.generation,
            agent: state.agent.clone(),
            chats: state.chats.keys().cloned().collect(),
            stderr_tail: self.core.stderr_tail(),
        }
    }

    /// Starts the chat: its folder (absolute, created), its ACP session
    /// — `session/new` for a fresh chat, `session/load` for a chat
    /// whose session outlived the server, falling back to `session/new`
    /// when the agent no longer knows the id. Spawns the server when
    /// none runs.
    ///
    /// # Errors
    ///
    /// Returns [`AcpError::BadChatId`], [`AcpError::RelativeWorkdir`],
    /// [`AcpError::Disabled`], [`AcpError::UnsupportedBackend`],
    /// [`AcpError::NotFound`], [`AcpError::RelativePath`],
    /// [`AcpError::BadProfile`], [`AcpError::Io`],
    /// [`AcpError::ServerGone`], [`AcpError::Rpc`] or
    /// [`AcpError::TimedOut`].
    pub fn start(&self, chat_id: &str, workdir: &Path) -> Result<AcpChatState, AcpError> {
        session_name(chat_id).ok_or_else(|| AcpError::BadChatId(chat_id.to_string()))?;
        if !workdir.is_absolute() {
            return Err(AcpError::RelativeWorkdir(workdir.to_path_buf()));
        }
        std::fs::create_dir_all(workdir)?;
        let generation = self.ensure_server()?;
        let existing = {
            let state = self.core.lock();
            state
                .chats
                .get(chat_id)
                .map(|chat| (chat.session_id.clone(), chat.generation))
        };
        let (session_id, reattached) = match existing {
            Some((sid, hosted_at)) if hosted_at == generation => {
                // The same server still hosts the session: refresh only.
                let mut state = self.core.lock();
                if let Some(chat) = state.chats.get_mut(chat_id) {
                    chat.workdir = workdir.to_path_buf();
                }
                (sid, false)
            }
            Some((sid, _)) => match self.load_session(&sid, workdir) {
                Ok(()) => (sid, true),
                Err(AcpError::SessionNotFound(_)) => (self.new_session(workdir)?, true),
                Err(err) => return Err(err),
            },
            None => (self.new_session(workdir)?, false),
        };
        Ok(self.enter_chat(chat_id, &session_id, workdir, generation, reattached))
    }

    /// Attaches the chat to a known ACP session (`session/load`): the
    /// panel's resume path, for a session id it kept (the chat's own
    /// ACP session survives the shell in Hermes's store). When the
    /// agent no longer knows the id, a fresh session takes its place.
    ///
    /// # Errors
    ///
    /// The errors of [`AcpHost::start`], minus the fresh-chat cases.
    pub fn attach(
        &self,
        chat_id: &str,
        session_id: &str,
        workdir: &Path,
    ) -> Result<AcpChatState, AcpError> {
        session_name(chat_id).ok_or_else(|| AcpError::BadChatId(chat_id.to_string()))?;
        if !workdir.is_absolute() {
            return Err(AcpError::RelativeWorkdir(workdir.to_path_buf()));
        }
        std::fs::create_dir_all(workdir)?;
        let generation = self.ensure_server()?;
        let (sid, reattached) = match self.load_session(session_id, workdir) {
            Ok(()) => (session_id.to_string(), true),
            Err(AcpError::SessionNotFound(_)) => (self.new_session(workdir)?, false),
            Err(err) => return Err(err),
        };
        Ok(self.enter_chat(chat_id, &sid, workdir, generation, reattached))
    }

    /// Lands a started or attached chat in the registry and returns its
    /// snapshot: the reverse map follows the session, the old one of a
    /// replaced session leaves.
    fn enter_chat(
        &self,
        chat_id: &str,
        session_id: &str,
        workdir: &Path,
        generation: u64,
        reattached: bool,
    ) -> AcpChatState {
        let snapshot = {
            let mut state = self.core.lock();
            let replaced = state.chats.get(chat_id).map(|chat| chat.session_id.clone());
            if let Some(old) = replaced.filter(|old| old != session_id) {
                // Drop the reverse-map entry of the replaced session.
                state.session_chats.remove(&old);
            }
            {
                let chat = state.chats.entry(chat_id.to_string()).or_insert_with(|| {
                    Chat::new(session_id.to_string(), workdir.to_path_buf(), generation)
                });
                chat.session_id = session_id.to_string();
                chat.workdir = workdir.to_path_buf();
                chat.generation = generation;
            }
            state
                .session_chats
                .insert(session_id.to_string(), chat_id.to_string());
            let chat = state.chats.get(chat_id).expect("the chat was just entered");
            chat.state(chat_id, reattached)
        };
        (self.core.sink)(&AcpEvent::Session {
            chat_id: chat_id.to_string(),
            state: snapshot.clone(),
        });
        snapshot
    }

    /// Sends `prompt` to the chat's session and waits for the turn: the
    /// agent streams its updates through the sink while the call blocks,
    /// and the receipt carries the stop reason and the token counts.
    /// The deadline is [`AgentSettings::timeout_secs`], and it pauses
    /// while an approval card waits on the user — the clock is the
    /// user's, not the server's. A prompt the agent accepts while its
    /// turn runs is queued by the agent itself (its own semantics).
    ///
    /// # Errors
    ///
    /// Returns [`AcpError::NotStarted`], [`AcpError::BadPrompt`],
    /// [`AcpError::ServerGone`] (start the chat again to re-attach),
    /// [`AcpError::TimedOut`] (the turn was cancelled),
    /// [`AcpError::Rpc`], [`AcpError::Io`] or [`AcpError::Json`].
    pub fn send(&self, chat_id: &str, prompt: &str) -> Result<AcpTurnReceipt, AcpError> {
        if prompt.is_empty() || prompt.len() > MAX_PROMPT_BYTES {
            return Err(AcpError::BadPrompt);
        }
        let deadline = Duration::from_secs(self.settings.timeout_secs.max(1));
        let (session_id, rpc_id, rx) = {
            let mut state = self.core.lock();
            let Some(chat) = state.chats.get(chat_id) else {
                return Err(AcpError::NotStarted(chat_id.to_string()));
            };
            let server_alive = state
                .server
                .as_ref()
                .is_some_and(|server| server.alive.load(Ordering::Relaxed));
            if chat.generation != state.generation || !server_alive {
                return Err(AcpError::ServerGone);
            }
            let session_id = chat.session_id.clone();
            let chat = state
                .chats
                .get_mut(chat_id)
                .expect("the chat was just read");
            chat.prompts_in_flight += 1;
            let rpc_id = state.next_request_id;
            state.next_request_id += 1;
            let (tx, rx) = mpsc::channel();
            state.responses.insert(rpc_id, tx);
            state.prompt_routes.insert(rpc_id, chat_id.to_string());
            (session_id, rpc_id, rx)
        };
        let frame = serde_json::json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "method": "session/prompt",
            "params": {
                "sessionId": session_id,
                "prompt": [{"type": "text", "text": prompt}],
            },
        });
        if let Err(err) = self.core.write_frame(&frame) {
            self.settle_turn(chat_id, rpc_id, None);
            return Err(err);
        }
        let result = self
            .core
            .await_response(rpc_id, rx, deadline, Some(chat_id));
        match result {
            Ok(value) => {
                let receipt = turn_receipt(&value);
                self.settle_turn(chat_id, rpc_id, Some(&receipt));
                Ok(receipt)
            }
            Err(AcpError::TimedOut(timed_out)) => {
                // Cancel the turn the way the protocol does, then report.
                let _ = self.cancel_session(&session_id);
                self.settle_turn(chat_id, rpc_id, None);
                Err(AcpError::TimedOut(timed_out))
            }
            Err(err) => {
                self.settle_turn(chat_id, rpc_id, None);
                Err(err)
            }
        }
    }

    /// Lands a finished turn in the chat: the counters, the synthesized
    /// [`AgentEvent::Result`] (only a turn that answered gets one) and
    /// the state snapshot.
    fn settle_turn(&self, chat_id: &str, rpc_id: i64, receipt: Option<&AcpTurnReceipt>) {
        let (snapshot, session_id) = {
            let mut state = self.core.lock();
            state.responses.remove(&rpc_id);
            state.prompt_routes.remove(&rpc_id);
            let Some(chat) = state.chats.get_mut(chat_id) else {
                return;
            };
            chat.prompts_in_flight = chat.prompts_in_flight.saturating_sub(1);
            if receipt.is_some() {
                chat.turns += 1;
            }
            (chat.state(chat_id, false), chat.session_id.clone())
        };
        if let Some(receipt) = receipt {
            (self.core.sink)(&AcpEvent::TurnEvent {
                chat_id: chat_id.to_string(),
                event: AgentEvent::Result(TurnResult {
                    session_id: Some(session_id),
                    exit_code: None,
                    text: None,
                    tokens: receipt.usage.clone(),
                    duration_ms: None,
                    error: None,
                    num_turns: None,
                    replay_gap: false,
                }),
            });
        }
        (self.core.sink)(&AcpEvent::Session {
            chat_id: chat_id.to_string(),
            state: snapshot,
        });
    }

    /// Cancels the chat's running turn (the protocol's
    /// `session/cancel`), best effort.
    ///
    /// Returns whether the chat existed and had something to cancel.
    pub fn cancel(&self, chat_id: &str) -> bool {
        let session_id = {
            let state = self.core.lock();
            match state.chats.get(chat_id) {
                Some(chat) if chat.prompts_in_flight > 0 || chat.pending > 0 => {
                    Some(chat.session_id.clone())
                }
                _ => None,
            }
        };
        let Some(session_id) = session_id else {
            return false;
        };
        self.cancel_session(&session_id).is_ok()
    }

    /// Closes the chat's ACP session (`session/close`) and forgets it.
    /// Open approval cards go with the chat, fail-closed: every ask is
    /// denied on the wire (the agent is never left waiting on a chat
    /// the host forgot) and leaves the registry, so a later answer to
    /// one is not pending.
    ///
    /// Returns whether the chat existed.
    pub fn close(&self, chat_id: &str) -> Result<bool, AcpError> {
        let session_id = {
            let state = self.core.lock();
            match state.chats.get(chat_id) {
                Some(chat) => chat.session_id.clone(),
                None => return Ok(false),
            }
        };
        // Take the chat's open cards first and deny them on the wire
        // before `session/close`: the agent's blocked approval worker
        // unblocks at once, and the close's wait for the turn to idle
        // does not stall on it.
        let cards: Vec<i64> = {
            let mut state = self.core.lock();
            let cards: Vec<i64> = state
                .pending
                .iter()
                .filter(|(_, pending)| pending.chat_id == chat_id)
                .map(|(id, _)| *id)
                .collect();
            state
                .pending
                .retain(|_, pending| pending.chat_id != chat_id);
            cards
        };
        for request_id in &cards {
            self.core.deny_request(*request_id);
        }
        // A close the agent cannot answer still forgets the chat.
        let _ = self.core.request(
            "session/close",
            serde_json::json!({"sessionId": session_id}),
            MANAGEMENT_TIMEOUT,
        );
        // A card that arrived in the window above goes with the chat
        // too (its ask waits on the agent's own timeout).
        let stragglers: Vec<i64> = {
            let mut state = self.core.lock();
            let stragglers: Vec<i64> = state
                .pending
                .iter()
                .filter(|(_, pending)| pending.chat_id == chat_id)
                .map(|(id, _)| *id)
                .collect();
            state
                .pending
                .retain(|_, pending| pending.chat_id != chat_id);
            state.session_chats.remove(&session_id);
            state.chats.remove(chat_id);
            stragglers
        };
        for request_id in &stragglers {
            self.core.deny_request(*request_id);
        }
        Ok(true)
    }

    /// Switches the chat's session mode (`default`, `accept_edits` or
    /// `dont_ask`) — the panel's explicit user action; the host never
    /// switches one on its own.
    ///
    /// # Errors
    ///
    /// Returns [`AcpError::BadMode`] for an unknown mode id,
    /// [`AcpError::NotStarted`], [`AcpError::ServerGone`],
    /// [`AcpError::Rpc`] or [`AcpError::Io`].
    pub fn set_mode(&self, chat_id: &str, mode_id: &str) -> Result<AcpChatState, AcpError> {
        if !matches!(mode_id, "default" | "accept_edits" | "dont_ask") {
            return Err(AcpError::BadMode(mode_id.to_string()));
        }
        let session_id = {
            let state = self.core.lock();
            state
                .chats
                .get(chat_id)
                .map(|chat| chat.session_id.clone())
                .ok_or_else(|| AcpError::NotStarted(chat_id.to_string()))?
        };
        self.core.request(
            "session/set_mode",
            serde_json::json!({"sessionId": session_id, "modeId": mode_id}),
            MANAGEMENT_TIMEOUT,
        )?;
        let snapshot = {
            let mut state = self.core.lock();
            let chat = state
                .chats
                .get_mut(chat_id)
                .ok_or_else(|| AcpError::NotStarted(chat_id.to_string()))?;
            chat.mode = Some(mode_id.to_string());
            chat.state(chat_id, false)
        };
        (self.core.sink)(&AcpEvent::Session {
            chat_id: chat_id.to_string(),
            state: snapshot.clone(),
        });
        Ok(snapshot)
    }

    /// Answers one pending approval card with the panel's decision.
    ///
    /// `request_id` is the JSON-RPC id the request carried and
    /// `option_id` one of the options it offered; the chat must be the
    /// request's. The decision goes back on the wire in ACP shape
    /// ([`super::confirm::PermissionDecision`]). Validation and taking
    /// the card happen under one lock: a rejected answer leaves the
    /// card open, an accepted one is taken even if the write then fails
    /// (the server is gone) — the card then resolves as gone on the
    /// event channel, never silently.
    ///
    /// # Errors
    ///
    /// Returns [`AcpError::Confirm`] for a request that is not pending,
    /// another chat's, or an unoffered option — all fail-closed — or
    /// [`AcpError::ServerGone`]/[`AcpError::Io`] when the answer could
    /// not be written.
    pub fn respond(&self, chat_id: &str, request_id: i64, option_id: &str) -> Result<(), AcpError> {
        let decision = {
            let mut state = self.core.lock();
            let Some(pending) = state.pending.get(&request_id) else {
                return Err(ConfirmError::NotPending.into());
            };
            let decision = self.policy.decide(
                &pending.chat_id,
                true,
                chat_id,
                option_id,
                &pending.option_ids,
            )?;
            let pending = state
                .pending
                .remove(&request_id)
                .expect("the request was just read");
            if let Some(chat) = state.chats.get_mut(&pending.chat_id) {
                chat.pending = chat.pending.saturating_sub(1);
            }
            decision
        };
        let frame = serde_json::json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "result": decision.to_wire(),
        });
        if let Err(err) = self.core.write_frame(&frame) {
            // The card was taken but the decision never reached the
            // wire: the server is gone. Resolve the card honestly on
            // the event channel — the panel must never keep a card the
            // host no longer tracks (the server's own death drain
            // already missed it: it left the registry above).
            (self.core.sink)(&AcpEvent::PermissionResolved {
                chat_id: chat_id.to_string(),
                request_id,
                resolution: AcpResolution::ServerGone,
            });
            return Err(err);
        }
        (self.core.sink)(&AcpEvent::PermissionResolved {
            chat_id: chat_id.to_string(),
            request_id,
            resolution: AcpResolution::User {
                option_id: option_id.to_string(),
            },
        });
        Ok(())
    }

    /// Returns the chat's state snapshot, or `None` when the chat was
    /// never started or was closed.
    pub fn state(&self, chat_id: &str) -> Option<AcpChatState> {
        let state = self.core.lock();
        state
            .chats
            .get(chat_id)
            .map(|chat| chat.state(chat_id, false))
    }

    /// Returns the approvals settings of the configured profile, read
    /// from its `config.yaml` (surfaced, never changed).
    ///
    /// # Errors
    ///
    /// Returns [`AcpError::Approvals`] when `$HOME` is missing or the
    /// profile name is malformed.
    pub fn policy(&self) -> Result<ApprovalsPolicy, AcpError> {
        ApprovalsPolicy::read(self.settings.hermes_profile.as_deref()).map_err(AcpError::from)
    }

    /// Spawns the server when none runs and returns its generation: the
    /// handshake completed, the reader and stderr threads run.
    fn ensure_server(&self) -> Result<u64, AcpError> {
        let _guard = self
            .spawn_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        {
            let state = self.core.lock();
            if let Some(server) = &state.server
                && server.alive.load(Ordering::Relaxed)
            {
                return Ok(state.generation);
            }
        }
        // Reap the dead server before spawning the next one.
        self.reap_server();
        self.validate_settings()?;
        std::fs::create_dir_all(&self.server_dir)?;
        let bridge = AgentBridge::new(self.settings.clone());
        let binary = bridge.locate(&self.parent_env).map_err(map_bridge_error)?;
        let mut args = self.settings.profile_flag().map_err(map_bridge_error)?;
        args.push("acp".to_string());
        let mut command = Command::new(&binary);
        command
            .args(&args)
            .current_dir(&self.server_dir)
            .env_clear()
            .envs(
                self.parent_env
                    .iter()
                    .filter(|(key, _)| self.settings.kind.passes_env(key))
                    .map(|(k, v)| (k.as_os_str(), v.as_os_str())),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("no stdin pipe"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("no stdout pipe"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("no stderr pipe"))?;
        self.core.clear_stderr();
        let generation = {
            let mut state = self.core.lock();
            state.generation += 1;
            state.agent = None;
            state.server = Some(Server {
                child: Mutex::new(child),
                stdin: Mutex::new(stdin),
                alive: AtomicBool::new(true),
            });
            state.generation
        };
        let core_reader = Arc::clone(&self.core);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut leftover: Vec<u8> = Vec::new();
            loop {
                match read_line_capped(&mut reader, &mut leftover, MAX_FRAME_BYTES) {
                    Ok(Some((line, false))) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        if let Ok(message) = serde_json::from_str::<Value>(trimmed) {
                            core_reader.handle_message(&message);
                        } else {
                            // A line on the protocol pipe that is not
                            // JSON: corruption or drift, kept visible.
                            core_reader.push_stderr("the ACP server sent a line that is not JSON");
                        }
                    }
                    Ok(Some((_, true))) => {
                        // Corrupt or hostile frame: dropped (the helper
                        // drained the line, so framing stays intact)
                        // and logged. An ask left unanswered this way
                        // self-denies on Hermes's own timeout.
                        core_reader.push_stderr(&format!(
                            "dropped an ACP frame larger than {MAX_FRAME_BYTES} bytes"
                        ));
                    }
                    Ok(None) => break,
                    Err(_) => break,
                }
            }
            core_reader.server_died(generation);
        });
        let core_stderr = Arc::clone(&self.core);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stderr);
            let mut leftover: Vec<u8> = Vec::new();
            loop {
                match read_line_capped(&mut reader, &mut leftover, STDERR_LINE_BYTES) {
                    Ok(Some((line, false))) => core_stderr.push_stderr(&line),
                    Ok(Some((line, true))) => {
                        core_stderr.push_stderr(&format!("{line}...[truncated]"));
                    }
                    Ok(None) => break,
                    Err(_) => break,
                }
            }
        });
        let info = self.handshake()?;
        {
            let mut state = self.core.lock();
            state.agent = Some(info.clone());
        }
        (self.core.sink)(&AcpEvent::Server(AcpServerLifecycle::Started {
            info: info.clone(),
            generation,
        }));
        Ok(generation)
    }

    /// Runs the `initialize` handshake and returns the agent's facts.
    fn handshake(&self) -> Result<AcpServerInfo, AcpError> {
        let params = serde_json::json!({
            "protocolVersion": PROTOCOL_VERSION,
            "clientCapabilities": {
                "fs": {"readTextFile": false, "writeTextFile": false},
                "terminal": false,
            },
            "clientInfo": {
                "name": "joseph-terminal-desktop",
                "title": "Joseph Terminal",
                "version": env!("CARGO_PKG_VERSION"),
            },
        });
        let result = self.core.request("initialize", params, SESSION_TIMEOUT)?;
        Ok(AcpServerInfo {
            name: result
                .get("agentInfo")
                .and_then(|info| info.get("name"))
                .and_then(Value::as_str)
                .map(str::to_string),
            version: result
                .get("agentInfo")
                .and_then(|info| info.get("version"))
                .and_then(Value::as_str)
                .map(str::to_string),
            protocol_version: result
                .get("protocolVersion")
                .and_then(Value::as_i64)
                .unwrap_or(PROTOCOL_VERSION),
        })
    }

    /// Kills the server process when one is recorded (best effort).
    fn reap_server(&self) {
        let mut state = self.core.lock();
        if let Some(server) = state.server.take() {
            let mut child = server.child.lock().unwrap_or_else(PoisonError::into_inner);
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// Validates the settings the ACP transport needs: the bridge on,
    /// the hermes backend, the profile well-formed.
    fn validate_settings(&self) -> Result<(), AcpError> {
        if !self.settings.enabled {
            return Err(AcpError::Disabled);
        }
        if self.settings.kind != AgentKind::Hermes {
            return Err(AcpError::UnsupportedBackend(
                backend_name(self.settings.kind).to_string(),
            ));
        }
        if let Err(err) = self.settings.profile_flag() {
            return Err(AcpError::BadProfile(match err {
                super::bridge::AgentError::BadProfile(name) => name,
                other => other.to_string(),
            }));
        }
        if let Some(binary) = &self.settings.binary
            && !binary.is_absolute()
        {
            return Err(AcpError::RelativePath(binary.clone()));
        }
        Ok(())
    }

    /// Creates a session for `workdir` (`session/new`) and returns its
    /// id. The agent requires the `mcpServers` list even when empty.
    fn new_session(&self, workdir: &Path) -> Result<String, AcpError> {
        let params = serde_json::json!({"cwd": workdir, "mcpServers": []});
        let result = self.core.request("session/new", params, SESSION_TIMEOUT)?;
        result
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .ok_or_else(|| AcpError::Rpc {
                code: 0,
                message: "the agent answered session/new without a sessionId".to_string(),
            })
    }

    /// Re-attaches a persisted session (`session/load`); the agent
    /// answers null for an id it no longer knows.
    fn load_session(&self, session_id: &str, workdir: &Path) -> Result<(), AcpError> {
        let params = serde_json::json!({
            "sessionId": session_id,
            "cwd": workdir,
            "mcpServers": [],
        });
        let result = self.core.request("session/load", params, SESSION_TIMEOUT)?;
        if result.is_null() {
            return Err(AcpError::SessionNotFound(session_id.to_string()));
        }
        Ok(())
    }

    /// Sends the `session/cancel` notification of one session.
    fn cancel_session(&self, session_id: &str) -> Result<(), AcpError> {
        self.core.notify(
            "session/cancel",
            serde_json::json!({"sessionId": session_id}),
        )
    }
}

impl Drop for AcpHost {
    /// Kills the server process (best effort); the reader and stderr
    /// threads end with the pipes.
    fn drop(&mut self) {
        self.reap_server();
    }
}

/// Builds the turn receipt from a `session/prompt` response.
fn turn_receipt(value: &Value) -> AcpTurnReceipt {
    let usage = value
        .get("usage")
        .filter(|usage| !usage.is_null())
        .map(|usage| TokenUsage {
            input: usage.get("inputTokens").and_then(Value::as_u64),
            output: usage.get("outputTokens").and_then(Value::as_u64),
            total: usage.get("totalTokens").and_then(Value::as_u64),
            cache_read: usage.get("cachedReadTokens").and_then(Value::as_u64),
            cache_write: usage.get("cachedWriteTokens").and_then(Value::as_u64),
        });
    AcpTurnReceipt {
        stop_reason: value
            .get("stopReason")
            .and_then(Value::as_str)
            .unwrap_or("end_turn")
            .to_string(),
        usage,
    }
}

/// Parses one `session/request_permission` request into its wire shape;
/// `None` when the message does not carry the fields the protocol
/// requires (the caller denies fail-closed).
fn parse_permission_request(
    request_id: i64,
    session_id: &str,
    params: &Value,
) -> Option<AcpPermissionRequest> {
    let tool_call = params.get("toolCall")?;
    let options = params.get("options")?.as_array()?;
    let parsed_options: Vec<AcpPermissionOption> = options
        .iter()
        .filter_map(|option| {
            Some(AcpPermissionOption {
                option_id: option.get("optionId").and_then(Value::as_str)?.to_string(),
                kind: option
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                name: option
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            })
        })
        .collect();
    if parsed_options.is_empty() {
        return None;
    }
    let raw_input = tool_call.get("rawInput").cloned();
    // Hermes's dangerous-command asks carry `{command, description}`;
    // its file-edit asks carry `{tool, arguments}`.
    let (command, description) = match &raw_input {
        Some(Value::Object(input)) => (
            input
                .get("command")
                .and_then(Value::as_str)
                .map(str::to_string),
            input
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_string),
        ),
        _ => (None, None),
    };
    Some(AcpPermissionRequest {
        request_id,
        session_id: session_id.to_string(),
        tool_call_id: tool_call
            .get("toolCallId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        kind: tool_call
            .get("kind")
            .and_then(Value::as_str)
            .map(str::to_string),
        title: tool_call
            .get("title")
            .and_then(Value::as_str)
            .map(str::to_string),
        command,
        description,
        raw_input,
        options: parsed_options,
    })
}

/// Returns the concatenated text of a content-chunk update.
fn chunk_text(update: &Value) -> String {
    let Some(blocks) = update.get("content").and_then(Value::as_array) else {
        return String::new();
    };
    blocks
        .iter()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("")
}

/// Returns the concatenated text of a tool call's content (its output).
fn content_text(content: Option<&Value>) -> Option<String> {
    let blocks = content?.as_array()?;
    let text: Vec<&str> = blocks
        .iter()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect();
    if text.is_empty() {
        None
    } else {
        Some(text.join("\n"))
    }
}

/// Hosts the shell's [`AcpHost`], rebuilding it when the agent settings
/// change (the drop kills the old server; hermes's session store
/// survives and the fresh host re-attaches the chats with
/// `session/load`).
///
/// The mirror of [`crate::chat_session::SessionRegistry`]'s rebuild
/// semantics: a running server dies with the rebuild — the turns on it
/// are lost, exactly as a settings change drops the per-turn runtime's
/// chat maps.
pub struct AcpRegistry {
    /// Holds the host and the settings snapshot it was built from.
    holder: Mutex<Holder>,
}

/// The hosted host and its snapshot.
struct Holder {
    /// Holds the host the commands drive, once built.
    host: Option<Arc<AcpHost>>,
    /// Holds the agent settings the host snapshots.
    settings: AgentSettings,
    /// Holds the neutral folder the server runs in.
    server_dir: PathBuf,
    /// Holds the sink every event of every generation goes through.
    sink: AcpSink,
}

impl AcpRegistry {
    /// Returns a registry hosting hosts under `server_dir` (the neutral
    /// folder the server process runs in; each chat's session carries
    /// its own `cwd`) with `sink`.
    pub fn new(server_dir: PathBuf, sink: AcpSink) -> AcpRegistry {
        AcpRegistry {
            holder: Mutex::new(Holder {
                host: None,
                settings: AgentSettings::default(),
                server_dir,
                sink,
            }),
        }
    }

    /// Returns the host for `settings`, building or rebuilding it when
    /// they differ from the snapshot it was built from. The lock is
    /// held only for the swap; the returned `Arc` keeps the host alive
    /// for calls in flight.
    pub fn host(&self, settings: &AgentSettings) -> Arc<AcpHost> {
        let mut holder = self.holder.lock().unwrap_or_else(PoisonError::into_inner);
        if holder.host.is_none() || &holder.settings != settings {
            let parent_env: Vec<(OsString, OsString)> = std::env::vars_os().collect();
            holder.host = Some(Arc::new(AcpHost::new(
                settings.clone(),
                holder.server_dir.clone(),
                parent_env,
                Arc::clone(&holder.sink),
            )));
            holder.settings = settings.clone();
        }
        Arc::clone(holder.host.as_ref().expect("the host was just built"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::confirm::ConfirmError;
    use super::super::session::SESSION_NAME_PREFIX;
    use super::*;

    /// Returns hermes backend settings with `enabled` on.
    fn hermes_settings() -> AgentSettings {
        AgentSettings {
            enabled: true,
            kind: AgentKind::Hermes,
            ..AgentSettings::default()
        }
    }

    /// Returns a host with a sink collecting every event.
    fn host_with_events() -> (AcpHost, Arc<Mutex<Vec<AcpEvent>>>) {
        let events: Arc<Mutex<Vec<AcpEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let collector: Arc<Mutex<Vec<AcpEvent>>> = Arc::clone(&events);
        let sink: AcpSink = Arc::new(move |event| {
            collector
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(event.clone());
        });
        let host = AcpHost::new(hermes_settings(), std::env::temp_dir(), Vec::new(), sink);
        (host, events)
    }

    /// Registers a chat the reader can map a session to.
    fn register_chat(host: &AcpHost, chat_id: &str, session_id: &str) {
        let mut state = host.core.lock();
        state.chats.insert(
            chat_id.to_string(),
            Chat::new(session_id.to_string(), std::env::temp_dir(), 1),
        );
        state
            .session_chats
            .insert(session_id.to_string(), chat_id.to_string());
    }

    /// Checks the event names stay on the scheme the shell uses and the
    /// approval event carries the shape the task pinned:
    /// `{chat_id, request}` with the option set.
    #[test]
    fn event_names_follow_the_scheme() {
        for name in [
            ACP_PERMISSION_REQUEST,
            ACP_PERMISSION_RESOLVED,
            ACP_INFO,
            ACP_SESSION,
            ACP_SERVER,
        ] {
            assert!(name.starts_with("joseph-desktop://agent-"), "{name}");
        }
        assert_eq!(
            ACP_PERMISSION_REQUEST,
            "joseph-desktop://agent-permission-request"
        );
    }

    /// Checks the permission-request parsing: Hermes's dangerous-command
    /// ask (rawInput `{command, description}`) and its file-edit ask
    /// (rawInput `{tool, arguments}`), with the option set in order.
    #[test]
    fn permission_requests_parse_both_shapes() {
        let command_params = serde_json::json!({
            "sessionId": "ses-1",
            "toolCall": {
                "toolCallId": "perm-check-3",
                "kind": "execute",
                "status": "pending",
                "title": "dangerous: rm -r junk",
                "rawInput": {"command": "rm -r junk", "description": "recursive delete"},
            },
            "options": [
                {"optionId": "allow_once", "kind": "allow_once", "name": "Allow once"},
                {"optionId": "deny", "kind": "reject_once", "name": "Deny"},
            ],
        });
        let request = parse_permission_request(7, "ses-1", &command_params).expect("a command ask");
        assert_eq!(request.request_id, 7);
        assert_eq!(request.session_id, "ses-1");
        assert_eq!(request.tool_call_id, "perm-check-3");
        assert_eq!(request.kind.as_deref(), Some("execute"));
        assert_eq!(request.command.as_deref(), Some("rm -r junk"));
        assert_eq!(request.description.as_deref(), Some("recursive delete"));
        assert_eq!(request.options.len(), 2);
        assert_eq!(request.options[0].option_id, "allow_once");
        assert_eq!(request.options[1].name, "Deny");

        let edit_params = serde_json::json!({
            "sessionId": "ses-1",
            "toolCall": {
                "toolCallId": "perm-check-4",
                "kind": "edit",
                "title": "edit src/main.rs",
                "rawInput": {"tool": "write_file", "arguments": {"path": "src/main.rs"}},
            },
            "options": [
                {"optionId": "allow_once", "kind": "allow_once", "name": "Allow edit"},
                {"optionId": "deny", "kind": "reject_once", "name": "Deny"},
            ],
        });
        let request = parse_permission_request(8, "ses-1", &edit_params).expect("an edit ask");
        assert_eq!(request.command, None);
        assert_eq!(request.kind.as_deref(), Some("edit"));
        assert_eq!(
            request
                .raw_input
                .and_then(|raw| raw.get("arguments").cloned()),
            Some(serde_json::json!({"path": "src/main.rs"}))
        );

        // A message without the required fields is not parsed (the
        // caller denies fail-closed).
        assert!(parse_permission_request(9, "ses-1", &serde_json::json!({})).is_none());
        let no_options = serde_json::json!({
            "sessionId": "s", "toolCall": {"toolCallId": "t"}, "options": [],
        });
        assert!(parse_permission_request(10, "ses-1", &no_options).is_none());
    }

    /// Checks the session/update mappings: text chunks, tool calls,
    /// terminal tool-call updates, usage, plan and mode; an unknown tag
    /// is counted, not fatal.
    #[test]
    fn session_updates_map_to_events() {
        let (host, events) = host_with_events();
        register_chat(&host, "t-1", "ses-1");
        let update = |tag: &str, extra: Value| {
            let mut update = serde_json::json!({"sessionUpdate": tag});
            if let (Some(obj), Some(extra)) = (update.as_object_mut(), extra.as_object()) {
                for (key, value) in extra {
                    obj.insert(key.clone(), value.clone());
                }
            }
            host.core.handle_message(&serde_json::json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {"sessionId": "ses-1", "update": update},
            }));
        };
        update(
            "agent_message_chunk",
            serde_json::json!({"content": [{"type": "text", "text": "Hel"}, {"type": "text", "text": "lo"}]}),
        );
        update(
            "tool_call",
            serde_json::json!({"toolCallId": "tc-1", "title": "terminal", "rawInput": {"command": "ls"}}),
        );
        update(
            "tool_call_update",
            serde_json::json!({"toolCallId": "tc-1", "status": "completed", "content": [{"type": "content", "text": "file1"}]}),
        );
        update(
            "usage_update",
            serde_json::json!({"used": 1200, "size": 8000}),
        );
        update(
            "plan",
            serde_json::json!({"entries": [{"content": "task", "priority": "high", "status": "pending"}]}),
        );
        update(
            "current_mode_update",
            serde_json::json!({"currentModeId": "accept_edits", "availableModes": [{"id": "default", "name": "Default", "description": "Ask before edits."}]}),
        );
        update(
            "agent_thought_chunk",
            serde_json::json!({"content": [{"type": "text", "text": "hmm"}]}),
        );

        let events = events.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(matches!(
            &events[0],
            AcpEvent::TurnEvent { event: AgentEvent::TextDelta(text), .. } if text == "Hello"
        ));
        assert!(matches!(
            &events[1],
            AcpEvent::TurnEvent { event: AgentEvent::ToolUse { name, call_id, .. }, .. }
                if name == "terminal" && call_id.as_deref() == Some("tc-1")
        ));
        assert!(matches!(
            &events[2],
            AcpEvent::TurnEvent { event: AgentEvent::ToolResult { name, output, is_error, .. }, .. }
                if name.as_deref() == Some("terminal") && output.as_deref() == Some("file1") && !is_error
        ));
        assert!(matches!(
            &events[3],
            AcpEvent::Info { update: AcpInfoUpdate::Usage(usage), .. } if usage.used == 1200 && usage.size == 8000
        ));
        assert!(matches!(
            &events[4],
            AcpEvent::Info { update: AcpInfoUpdate::Plan { entries }, .. }
                if entries.len() == 1 && entries[0].content == "task" && entries[0].priority == "high"
        ));
        assert!(matches!(
            &events[5],
            AcpEvent::Info { update: AcpInfoUpdate::Mode(mode), .. }
                if mode.current_mode_id == "accept_edits" && mode.available_modes.len() == 1
        ));
        // The thought chunk was counted, not mapped.
        assert_eq!(events.len(), 6);
        let state = host.core.lock();
        assert_eq!(state.chats.get("t-1").unwrap().ignored_updates, 1);
        assert_eq!(
            state.chats.get("t-1").unwrap().mode.as_deref(),
            Some("accept_edits")
        );
    }

    /// Checks the fail-closed path: a permission request whose session
    /// maps to no chat is answered `cancelled` without a card.
    #[test]
    fn unmapped_permission_requests_are_denied() {
        let (host, events) = host_with_events();
        // No chat registered and no server: the request cannot map and
        // the denial frame cannot be written — both fine for the pins.
        let params = serde_json::json!({
            "sessionId": "ses-unknown",
            "toolCall": {"toolCallId": "perm-check-1", "kind": "execute", "title": "t",
                         "rawInput": {"command": "rm -r junk", "description": "d"}},
            "options": [{"optionId": "deny", "kind": "reject_once", "name": "Deny"}],
        });
        host.core.handle_message(&serde_json::json!({
            "jsonrpc": "2.0", "id": 3, "method": "session/request_permission", "params": params,
        }));
        let events = events.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(events.is_empty());
        let state = host.core.lock();
        assert!(state.pending.is_empty());
    }

    /// Checks the approval-card lifecycle through the host: a mapped
    /// request raises the card, a cross-chat answer and an unoffered
    /// option are rejected leaving the card open, an accepted answer
    /// takes the card (the write fails on the dead server), and a
    /// second answer is not-pending.
    #[test]
    fn approval_cards_are_chat_scoped_and_validated() {
        let (host, events) = host_with_events();
        register_chat(&host, "t-1", "ses-1");
        let params = serde_json::json!({
            "sessionId": "ses-1",
            "toolCall": {"toolCallId": "perm-check-9", "kind": "execute", "title": "t",
                         "rawInput": {"command": "git push --force", "description": "force"}},
            "options": [
                {"optionId": "allow_once", "kind": "allow_once", "name": "Allow once"},
                {"optionId": "deny", "kind": "reject_once", "name": "Deny"},
            ],
        });
        host.core.handle_message(&serde_json::json!({
            "jsonrpc": "2.0", "id": 11, "method": "session/request_permission", "params": params,
        }));
        {
            let events = events.lock().unwrap_or_else(PoisonError::into_inner);
            assert!(events.iter().any(|event| matches!(
                event,
                AcpEvent::PermissionRequest { chat_id, request }
                    if chat_id == "t-1" && request.command.as_deref() == Some("git push --force")
            )));
        }
        {
            let state = host.core.lock();
            assert_eq!(state.chats.get("t-1").unwrap().pending, 1);
            assert_eq!(
                state.chats.get("t-1").unwrap().phase(),
                AcpChatPhase::AwaitingApproval
            );
        }
        // Another chat's answer: rejected, the card stays open.
        assert!(matches!(
            host.respond("t-2", 11, "deny"),
            Err(AcpError::Confirm(ConfirmError::CrossChat))
        ));
        // An unoffered option: rejected, the card stays open.
        assert!(matches!(
            host.respond("t-1", 11, "allow_forever"),
            Err(AcpError::Confirm(ConfirmError::UnknownOption(_)))
        ));
        {
            let state = host.core.lock();
            assert_eq!(state.chats.get("t-1").unwrap().pending, 1);
        }
        // The accepted answer: the card is taken before the write, so
        // the dead-server write error leaves it not-pending.
        assert!(matches!(
            host.respond("t-1", 11, "deny"),
            Err(AcpError::ServerGone)
        ));
        assert!(matches!(
            host.respond("t-1", 11, "deny"),
            Err(AcpError::Confirm(ConfirmError::NotPending))
        ));
        let state = host.core.lock();
        assert_eq!(state.chats.get("t-1").unwrap().pending, 0);
    }

    /// Checks the turn receipt parsing: the stop reason and the token
    /// counts of a `session/prompt` response.
    #[test]
    fn turn_receipts_carry_the_stop_reason_and_usage() {
        let value = serde_json::json!({
            "stopReason": "end_turn",
            "usage": {"inputTokens": 10, "outputTokens": 5, "totalTokens": 15,
                      "cachedReadTokens": 2, "cachedWriteTokens": 1},
        });
        let receipt = turn_receipt(&value);
        assert_eq!(receipt.stop_reason, "end_turn");
        let usage = receipt.usage.expect("usage");
        assert_eq!(usage.input, Some(10));
        assert_eq!(usage.output, Some(5));
        assert_eq!(usage.total, Some(15));
        assert_eq!(usage.cache_read, Some(2));
        // No usage, no stop reason: the defaults.
        let bare = turn_receipt(&serde_json::json!({}));
        assert_eq!(bare.stop_reason, "end_turn");
        assert_eq!(bare.usage, None);
    }

    /// Checks the spawn policy: the hermes backend only, the profile
    /// flag validated before the `acp` subcommand, and never a
    /// guardrail switch.
    #[test]
    fn the_host_refuses_anything_but_validated_hermes() {
        let dir = std::env::temp_dir();
        let sink: AcpSink = Arc::new(|_| {});
        // The bridge off: nothing runs.
        let off = AcpHost::new(
            AgentSettings::default(),
            dir.clone(),
            Vec::new(),
            Arc::clone(&sink),
        );
        assert!(matches!(off.validate_settings(), Err(AcpError::Disabled)));
        // Another backend: no ACP transport.
        let claude = AcpHost::new(
            AgentSettings {
                enabled: true,
                kind: AgentKind::ClaudeCode,
                ..AgentSettings::default()
            },
            dir.clone(),
            Vec::new(),
            Arc::clone(&sink),
        );
        assert!(matches!(
            claude.validate_settings(),
            Err(AcpError::UnsupportedBackend(_))
        ));
        // A malformed profile never reaches the command line.
        let bad = AcpHost::new(
            AgentSettings {
                enabled: true,
                kind: AgentKind::Hermes,
                hermes_profile: Some("../etc".to_string()),
                ..AgentSettings::default()
            },
            dir.clone(),
            Vec::new(),
            Arc::clone(&sink),
        );
        assert!(matches!(
            bad.validate_settings(),
            Err(AcpError::BadProfile(_))
        ));
        // The valid shape: the flag pair precedes the subcommand.
        let good = AcpHost::new(
            AgentSettings {
                enabled: true,
                kind: AgentKind::Hermes,
                hermes_profile: Some("night-desk".to_string()),
                ..AgentSettings::default()
            },
            dir,
            Vec::new(),
            sink,
        );
        good.validate_settings().expect("valid settings");
        let mut args = good.settings().profile_flag().expect("flag");
        args.push("acp".to_string());
        assert_eq!(args, ["-p", "night-desk", "acp"]);
        assert!(!args.iter().any(|arg| arg.contains("yolo")));
    }

    /// Checks the chat naming boundary and the phase derivation.
    #[test]
    fn chat_states_derive_their_phase() {
        let mut chat = Chat::new("ses-1".to_string(), std::env::temp_dir(), 1);
        assert_eq!(chat.phase(), AcpChatPhase::Idle);
        chat.prompts_in_flight = 1;
        assert_eq!(chat.phase(), AcpChatPhase::Running);
        chat.pending = 1;
        assert_eq!(chat.phase(), AcpChatPhase::AwaitingApproval);
        chat.pending = 0;
        chat.prompts_in_flight = 0;
        assert_eq!(chat.phase(), AcpChatPhase::Idle);
        // The session-name rule guards the chat id.
        assert!(session_name("t-1").is_some());
        assert_eq!(session_name("../escape"), None);
        assert!(SESSION_NAME_PREFIX.starts_with("joseph-"));
    }

    /// Checks the wire shapes the panel consumes: the approval card's
    /// keys, the resolution tags and the info-update tags.
    #[test]
    fn payloads_serialize_for_the_web_contract() {
        let request = AcpPermissionRequest {
            request_id: 7,
            session_id: "ses-1".to_string(),
            tool_call_id: "perm-check-3".to_string(),
            kind: Some("execute".to_string()),
            title: Some("dangerous: rm -r junk".to_string()),
            command: Some("rm -r junk".to_string()),
            description: Some("recursive delete".to_string()),
            raw_input: Some(
                serde_json::json!({"command": "rm -r junk", "description": "recursive delete"}),
            ),
            options: vec![AcpPermissionOption {
                option_id: "allow_once".to_string(),
                kind: "allow_once".to_string(),
                name: "Allow once".to_string(),
            }],
        };
        let value = serde_json::to_value(PermissionRequestEvent {
            chat_id: "t-1".to_string(),
            request: request.clone(),
        })
        .expect("serializes");
        assert_eq!(value["chat_id"], "t-1");
        assert_eq!(value["request"]["request_id"], 7);
        assert_eq!(value["request"]["command"], "rm -r junk");
        // Our wire is snake_case like every B2 payload; the option ids
        // themselves keep the protocol's values.
        assert_eq!(value["request"]["options"][0]["option_id"], "allow_once");

        let resolved = serde_json::to_value(PermissionResolvedEvent {
            chat_id: "t-1".to_string(),
            request_id: 7,
            resolution: AcpResolution::User {
                option_id: "deny".to_string(),
            },
        })
        .expect("serializes");
        assert_eq!(resolved["resolution"]["by"], "user");
        assert_eq!(resolved["resolution"]["option_id"], "deny");
        let timeout = serde_json::to_value(AcpResolution::Timeout).expect("serializes");
        assert_eq!(timeout, serde_json::json!({"by": "timeout"}));

        let info = serde_json::to_value(AcpInfoUpdate::Usage(AcpUsageUpdate {
            used: 10,
            size: 100,
            cost: None,
        }))
        .expect("serializes");
        assert_eq!(info["kind"], "usage");
        assert_eq!(info["used"], 10);

        let lifecycle = AcpServerLifecycle::Started {
            info: AcpServerInfo {
                name: Some("hermes-agent".to_string()),
                version: Some("1.0.8".to_string()),
                protocol_version: 1,
            },
            generation: 2,
        };
        let payload = serde_json::to_value(AcpServerEventPayload {
            event: (&lifecycle).into(),
        })
        .expect("serializes");
        assert_eq!(payload["event"]["event"], "started");
        assert_eq!(payload["event"]["generation"], 2);
        assert_eq!(payload["event"]["info"]["version"], "1.0.8");
    }

    /// Returns a well-formed `session/request_permission` frame: `id`
    /// is the JSON-RPC id (any value), `session` the session id value
    /// and `call_id` the agent's tool-call id.
    fn permission_frame(id: impl Into<Value>, session: impl Into<Value>, call_id: &str) -> Value {
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": id.into(),
            "method": "session/request_permission",
            "params": {
                "sessionId": session.into(),
                "toolCall": {
                    "toolCallId": call_id,
                    "kind": "execute",
                    "status": "pending",
                    "title": "dangerous: rm -r junk",
                    "rawInput": {"command": "rm -r junk", "description": "force"},
                },
                "options": [
                    {"optionId": "allow_once", "kind": "allow_once", "name": "Allow once"},
                    {"optionId": "deny", "kind": "reject_once", "name": "Deny"},
                ],
            },
        })
    }

    /// Checks the duplicate-id boundary: the registry is keyed by
    /// request id, so a second ask reusing a pending id must be denied
    /// fail-closed — replacing the first card would orphan its chat's
    /// counter (the card could never be answered and the chat's turn
    /// deadline would pause forever).
    #[test]
    fn a_duplicate_request_id_cannot_replace_a_pending_card() {
        let (host, events) = host_with_events();
        register_chat(&host, "t-1", "ses-1");
        register_chat(&host, "t-2", "ses-2");
        host.core
            .handle_message(&permission_frame(7, "ses-1", "perm-check-1"));
        // The duplicate reuses the pending id for another chat.
        host.core
            .handle_message(&permission_frame(7, "ses-2", "perm-check-2"));
        {
            let state = host.core.lock();
            assert_eq!(state.pending.len(), 1);
            assert_eq!(state.pending[&7].chat_id, "t-1");
            assert_eq!(state.pending[&7].tool_call_id, "perm-check-1");
            assert_eq!(state.chats.get("t-1").unwrap().pending, 1);
            assert_eq!(state.chats.get("t-2").unwrap().pending, 0);
        }
        let events = events.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, AcpEvent::PermissionRequest { .. }))
                .count(),
            1,
            "the duplicate raised no card of its own"
        );
        drop(events);
        // The first card is still the pending one and answerable (the
        // write fails: no server runs).
        assert!(matches!(
            host.respond("t-1", 7, "deny"),
            Err(AcpError::ServerGone)
        ));
        let state = host.core.lock();
        assert!(state.pending.is_empty());
        assert_eq!(state.chats.get("t-1").unwrap().pending, 0);
    }

    /// Checks the chat-scoped bubble contract: a terminal
    /// `tool_call_update` closes only cards of the chat the update
    /// arrived for — a colliding tool-call id in another chat must
    /// never close that chat's card.
    #[test]
    fn a_terminal_update_only_closes_its_own_chats_card() {
        let (host, events) = host_with_events();
        register_chat(&host, "t-1", "ses-1");
        register_chat(&host, "t-2", "ses-2");
        // t-2's card carries the tool-call id t-1's turn is about to
        // close — the ids collide across the two chats.
        host.core
            .handle_message(&permission_frame(7, "ses-2", "perm-check-1"));
        let update = |session: &str| {
            serde_json::json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {"sessionId": session, "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "perm-check-1",
                    "status": "completed",
                    "content": [],
                }},
            })
        };
        // The update from t-1's session must not touch t-2's card.
        host.core.handle_message(&update("ses-1"));
        {
            let state = host.core.lock();
            assert!(
                state.pending.contains_key(&7),
                "t-2's card survived another chat's update"
            );
            assert_eq!(state.chats.get("t-2").unwrap().pending, 1);
        }
        let events = events.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, AcpEvent::PermissionResolved { .. })),
            "no card resolved"
        );
        drop(events);
        // The matching update from t-2's session does close it.
        host.core.handle_message(&update("ses-2"));
        let state = host.core.lock();
        assert!(!state.pending.contains_key(&7));
        assert_eq!(state.chats.get("t-2").unwrap().pending, 0);
    }

    /// Checks the forget boundary at the registry level: closing a
    /// chat takes its open cards with it — a later answer to a
    /// forgotten card is not pending, never a decision on the wire.
    #[test]
    fn close_forgets_the_chats_pending_cards() {
        let (host, _events) = host_with_events();
        register_chat(&host, "t-1", "ses-1");
        host.core
            .handle_message(&permission_frame(11, "ses-1", "perm-check-9"));
        assert!(host.close("t-1").expect("the chat closes"));
        {
            let state = host.core.lock();
            assert!(state.pending.is_empty());
        }
        assert!(host.state("t-1").is_none());
        assert!(matches!(
            host.respond("t-1", 11, "deny"),
            Err(AcpError::Confirm(ConfirmError::NotPending))
        ));
    }

    /// Checks the undeliverable-decision edge: the card is taken even
    /// when the decision cannot be written (the server is gone), and
    /// the card still resolves on the event channel — the panel must
    /// never keep a card the host no longer tracks.
    #[test]
    fn a_decision_that_could_not_be_written_still_resolves_its_card() {
        let (host, events) = host_with_events();
        register_chat(&host, "t-1", "ses-1");
        host.core
            .handle_message(&permission_frame(11, "ses-1", "perm-check-9"));
        // No server: the card is taken, the write fails.
        assert!(matches!(
            host.respond("t-1", 11, "deny"),
            Err(AcpError::ServerGone)
        ));
        let events = events.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(
            events.iter().any(|event| matches!(
                event,
                AcpEvent::PermissionResolved {
                    chat_id,
                    request_id,
                    resolution: AcpResolution::ServerGone,
                } if chat_id == "t-1" && *request_id == 11
            )),
            "the card resolved as gone on the event channel"
        );
    }

    /// Checks the capped line reader: one read chunk can hold several
    /// lines or end mid-line, an over-long line is cut at the keep
    /// limit with its remainder drained (the next line still starts
    /// clean), empty lines survive, and EOF ends the stream.
    #[test]
    fn the_capped_line_reader_bounds_frames_and_keeps_framing() {
        use std::io::Cursor;
        // Several lines in one chunk, one per call.
        let mut cursor = Cursor::new(b"hello\nworld\n".to_vec());
        let mut leftover = Vec::new();
        assert_eq!(
            read_line_capped(&mut cursor, &mut leftover, 100).unwrap(),
            Some(("hello".to_string(), false))
        );
        assert_eq!(
            read_line_capped(&mut cursor, &mut leftover, 100).unwrap(),
            Some(("world".to_string(), false))
        );
        assert_eq!(
            read_line_capped(&mut cursor, &mut leftover, 100).unwrap(),
            None
        );
        // A line of exactly `keep` bytes fits; one over is cut.
        let mut cursor = Cursor::new(b"abcd\nefgh\n".to_vec());
        let mut leftover = Vec::new();
        assert_eq!(
            read_line_capped(&mut cursor, &mut leftover, 4).unwrap(),
            Some(("abcd".to_string(), false))
        );
        assert_eq!(
            read_line_capped(&mut cursor, &mut leftover, 4).unwrap(),
            Some(("efgh".to_string(), false))
        );
        let mut cursor = Cursor::new(b"abcde\n".to_vec());
        let mut leftover = Vec::new();
        assert_eq!(
            read_line_capped(&mut cursor, &mut leftover, 4).unwrap(),
            Some(("abcd".to_string(), true))
        );
        // A cut line's remainder is drained: the next call starts at
        // the following line, framing intact.
        let mut data = vec![b'a'; 40];
        data.push(b'\n');
        data.extend_from_slice(b"z\n");
        let mut cursor = Cursor::new(data);
        let mut leftover = Vec::new();
        let (text, cut) = read_line_capped(&mut cursor, &mut leftover, 8)
            .unwrap()
            .unwrap();
        assert!(cut);
        assert_eq!(text.len(), 8);
        assert_eq!(
            read_line_capped(&mut cursor, &mut leftover, 8).unwrap(),
            Some(("z".to_string(), false))
        );
        // EOF mid-line keeps the partial line; EOF with nothing is None.
        let mut cursor = Cursor::new(b"abc".to_vec());
        let mut leftover = Vec::new();
        assert_eq!(
            read_line_capped(&mut cursor, &mut leftover, 4).unwrap(),
            Some(("abc".to_string(), false))
        );
        assert_eq!(
            read_line_capped(&mut cursor, &mut leftover, 4).unwrap(),
            None
        );
        // Empty lines survive — they must not end the stream.
        let mut cursor = Cursor::new(b"\n\nx\n".to_vec());
        let mut leftover = Vec::new();
        assert_eq!(
            read_line_capped(&mut cursor, &mut leftover, 4).unwrap(),
            Some(("".to_string(), false))
        );
        assert_eq!(
            read_line_capped(&mut cursor, &mut leftover, 4).unwrap(),
            Some(("".to_string(), false))
        );
        assert_eq!(
            read_line_capped(&mut cursor, &mut leftover, 4).unwrap(),
            Some(("x".to_string(), false))
        );
    }

    /// Checks the malformed-frame boundary at the registry level: a
    /// non-numeric id, no params, a non-string session id, a missing
    /// tool call and an unusable option set raise no card and never
    /// touch the chat's counters. (The wire answers are pinned by the
    /// fake-hermes integration tests.)
    #[test]
    fn malformed_permission_requests_never_raise_a_card() {
        let (host, events) = host_with_events();
        register_chat(&host, "t-1", "ses-1");
        for frame in [
            serde_json::json!({"jsonrpc": "2.0", "id": "abc",
                "method": "session/request_permission",
                "params": {"sessionId": "ses-1", "toolCall": {"toolCallId": "t"},
                           "options": [{"optionId": "deny"}]}}),
            serde_json::json!({"jsonrpc": "2.0", "id": 55,
                "method": "session/request_permission"}),
            serde_json::json!({"jsonrpc": "2.0", "id": 56,
                "method": "session/request_permission",
                "params": {"sessionId": 42, "toolCall": {"toolCallId": "t"},
                           "options": [{"optionId": "deny"}]}}),
            serde_json::json!({"jsonrpc": "2.0", "id": 57,
                "method": "session/request_permission",
                "params": {"sessionId": "ses-1", "options": []}}),
            serde_json::json!({"jsonrpc": "2.0", "id": 58,
                "method": "session/request_permission",
                "params": {"sessionId": "ses-1", "toolCall": {"toolCallId": "t"},
                           "options": [{"kind": "allow_once"}]}}),
        ] {
            host.core.handle_message(&frame);
        }
        let state = host.core.lock();
        assert!(state.pending.is_empty());
        assert_eq!(state.chats.get("t-1").unwrap().pending, 0);
        let events = events.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, AcpEvent::PermissionRequest { .. })),
            "no malformed frame raised a card"
        );
    }
}
