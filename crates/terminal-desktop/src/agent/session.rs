// SPDX-License-Identifier: MIT
//! Per-chat streaming sessions over per-turn one-shot subprocesses.
//!
//! The discovery design (G-WP1) replaces the one-shot bridge for chats:
//! a chat keeps its identity while each turn runs a fresh subprocess of
//! the same CLI, because no installed backend offers a stable
//! long-lived stdin/stdout protocol the desktop could host safely —
//! Hermes, Claude Code and Codex (`codex exec`) each answer one query
//! per process and carry the conversation themselves (Codex's
//! `app-server` JSON-RPC daemon is experimental; a seam). The runtime
//! hosts that pattern:
//!
//! - **One chat, one name.** The chat's panel thread id becomes the
//!   session name [`SESSION_NAME_PREFIX`]`<panel-thread-id>`; the id is
//!   limited to `[A-Za-z0-9_-]` of up to 48 characters, so the name can
//!   never become a path, a flag or another feature's session.
//! - **Continuity is the CLI's own.** Hermes gets
//!   `-c <name> --create-if-missing --in <folder>` on every turn: the
//!   CLI creates the named thread on the first turn and continues it
//!   after, and `--in <folder>` — the gateway's sanctioned replacement
//!   for the `--no-restore-cwd` flag it rejects — keeps the turn in the
//!   chat's folder instead of the session's recorded one. Claude Code
//!   has no named sessions: the runtime maps the chat to the CLI's own
//!   session id (from the `init` or `result` event, Hermes's stderr
//!   fallback included) and passes `--resume <id>` from the second turn
//!   on.
//!   Codex's `exec` stream announces its thread id in `thread.started`;
//!   the runtime maps the chat to it and passes `exec resume <id>` from
//!   the second turn on.
//! - **The environment policy is the bridge's, exactly.** [`start`]
//!   snapshots the parent environment; every turn re-filters it through
//!   [`AgentKind::passes_env`] (the `JOSEPH_*`/`HERMES_*` deny rules and
//!   the allowlist) and spawns with `env_clear`, so no session path can
//!   widen what the one-shot path passed. Nothing ever sets
//!   `HERMES_INTERACTIVE`, `HERMES_GATEWAY_SESSION` or `--yolo`.
//! - **The per-chat workdir policy.** [`SessionRuntime::start`] takes the
//!   chat's working folder (the shell passes a per-chat folder under its
//!   data directory), creates it, and runs every turn of the chat in it.
//! - **Start, send, stop, queue.** [`SessionRuntime::send`] runs the turn
//!   on the calling thread; a prompt sent while the chat's turn is
//!   running joins a FIFO instead, which [`SessionRuntime::run_queued`]
//!   drains one at a time. [`SessionRuntime::stop`] is best effort: it
//!   kills the running process (Claude Code's docs prefer a graceful
//!   SIGINT turn-end — a seam for a libc-based stop), and queued prompts
//!   stay queued.
//! - **Streaming.** [`SessionRuntime::send_streaming`] hands every parsed
//!   [`AgentEvent`] to the caller's callback as it is read, so the
//!   desktop command surface (B2) can forward events to the panel (B3)
//!   without waiting for the turn to end.
//!   [`SessionRuntime::run_queued_streaming`] does the same for the turn
//!   a queue drain runs, so a drained turn streams to the panel exactly
//!   like a direct send.
//!
//! The deadline is per turn ([`AgentSettings::timeout_secs`]); a turn
//! past it is killed and reported as [`AgentError::TimedOut`], like the
//! one-shot run.
//!
//! [`start`]: SessionRuntime::start

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::Serialize;

use super::bridge::{
    AgentBridge, AgentError, AgentKind, AgentSettings, MAX_OUTPUT_BYTES, MAX_PROMPT_BYTES,
    read_capped,
};
use super::events::{AgentEvent, TurnResult, adapter_for};

/// The prefix every session name carries: a chat's sessions never
/// collide with the user's own Hermes sessions or another Joseph
/// feature's.
pub const SESSION_NAME_PREFIX: &str = "joseph-";

/// The longest panel thread id accepted in a session name.
const MAX_THREAD_ID_LEN: usize = 48;

/// The longest session id accepted for continuity: a CLI's own id,
/// checked before it is passed back as an argument.
const MAX_SESSION_ID_LEN: usize = 128;

/// Returns the session name of the chat whose panel thread id is
/// `panel_thread_id`: [`SESSION_NAME_PREFIX`] followed by the id, which
/// must be 1 to [`MAX_THREAD_ID_LEN`] characters of `[A-Za-z0-9_-]` so
/// the name can never become a path, a flag or a traversal.
///
/// Returns `None` when the id is not safe to name a session with.
pub fn session_name(panel_thread_id: &str) -> Option<String> {
    if panel_thread_id.is_empty() || panel_thread_id.len() > MAX_THREAD_ID_LEN {
        return None;
    }
    if !panel_thread_id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }
    Some(format!("{SESSION_NAME_PREFIX}{panel_thread_id}"))
}

/// Returns whether `id` is a session id the runtime records and passes
/// back to the CLI: a non-empty string of `[A-Za-z0-9._-]` up to
/// [`MAX_SESSION_ID_LEN`] characters that does not start with `-` (which
/// argparse would read as a flag, not as the id).
fn is_valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_SESSION_ID_LEN
        && !id.starts_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

/// Returns the arguments of one turn of the chat named `name`, with the
/// continuity the backend offers: Hermes continues (or creates) its
/// named thread and points the turn at `folder` with the gateway's
/// `--in`, Claude Code resumes the session id of earlier turns, and
/// Codex resumes its thread id of earlier turns.
///
/// # Errors
///
/// Returns [`AgentError::BadProfile`] for a malformed Hermes profile.
fn turn_args(
    settings: &AgentSettings,
    name: &str,
    resume: Option<&str>,
    folder: &Path,
) -> Result<Vec<String>, AgentError> {
    match settings.kind {
        AgentKind::Hermes => {
            let mut args = settings.profile_flag()?;
            args.push("chat".to_string());
            // The CLI's own named-thread continuation: create on the
            // first turn, continue after; `--in` points the turn at
            // the chat's folder — the gateway's sanctioned replacement
            // for the `--no-restore-cwd` flag it rejects.
            args.push("-c".to_string());
            args.push(name.to_string());
            args.push("--create-if-missing".to_string());
            args.push("--in".to_string());
            args.push(folder.to_string_lossy().into_owned());
            // The rest of the verified one-shot list: the query on
            // stdin, the JSONL protocol, the tool source tag.
            args.extend(
                AgentKind::Hermes.args()[1..]
                    .iter()
                    .map(|arg| (*arg).to_string()),
            );
            Ok(args)
        }
        AgentKind::ClaudeCode => {
            // Print mode with the JSONL stream; `--verbose` is what the
            // CLI's own examples pair with `stream-json`. Whole message
            // blocks arrive (token deltas need
            // `--include-partial-messages`, a B3 seam).
            let mut args: Vec<String> = ["-p", "--output-format", "stream-json", "--verbose"]
                .iter()
                .map(|arg| (*arg).to_string())
                .collect();
            if let Some(id) = resume.filter(|id| is_valid_session_id(id)) {
                args.push("--resume".to_string());
                args.push(id.to_string());
            }
            Ok(args)
        }
        AgentKind::Codex => {
            // Per-turn one-shot hosting: `codex exec` reads the prompt
            // from stdin (`-`) and writes its JSONL event stream to
            // stdout. `--skip-git-repo-check` lets the turn run in the
            // chat's folder, which is not a git repository. Continuity
            // is the CLI's own thread id: the first turn starts a
            // thread, later turns `exec resume` it; `--all` drops the
            // cwd filter, so a chat whose folder was refreshed between
            // turns still finds its thread. An id that is not
            // argument-safe is dropped rather than passed through.
            let mut args = vec!["exec".to_string()];
            let id = resume.filter(|id| is_valid_session_id(id));
            if id.is_some() {
                args.push("resume".to_string());
            }
            args.push("--json".to_string());
            args.push("--skip-git-repo-check".to_string());
            if let Some(id) = id {
                args.push("--all".to_string());
                args.push(id.to_string());
            }
            args.push("-".to_string());
            Ok(args)
        }
    }
}

/// Whether a chat's turn is running.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatPhase {
    /// The chat accepts prompts: [`SessionRuntime::send`] runs the turn.
    #[default]
    Idle,
    /// A turn is running: prompts join the queue instead.
    Running,
}

/// A snapshot of one chat's runtime state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ChatState {
    /// Holds the session name, [`SESSION_NAME_PREFIX`]`<panel-thread-id>`.
    pub name: String,
    /// Holds whether a turn is running.
    pub phase: ChatPhase,
    /// Holds how many prompts wait behind the running turn.
    pub queued: usize,
    /// Holds the CLI's session id of the latest turn that reported one.
    pub cli_session_id: Option<String>,
    /// Holds how many turns the chat has run (a turn counts whether it
    /// succeeded or failed).
    pub turns: u64,
    /// Holds the folder every turn of the chat runs in.
    pub workdir: PathBuf,
}

/// The outcome of one completed turn.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct TurnOutcome {
    /// Holds the normalized events, in stream order.
    pub events: Vec<AgentEvent>,
    /// Holds the terminal `result` record, when the stream carried one.
    pub result: Option<TurnResult>,
    /// Holds the process exit code, or `None` when a signal ended it.
    pub exit_code: Option<i32>,
    /// Holds standard error, lossily decoded, capped: the CLI's
    /// diagnostics (and Hermes's trailing `session_id:` line).
    pub stderr: String,
    /// Holds whether stdout or stderr was cut at [`MAX_OUTPUT_BYTES`].
    pub truncated: bool,
    /// Holds how many non-empty stdout lines the adapter skipped (not
    /// JSON, or lines whose events this slice does not normalize —
    /// unknown types, and on Codex the `turn.started`, plan and
    /// reasoning lines): protocol drift stays visible instead of
    /// failing the turn.
    pub ignored_events: usize,
    /// Holds whether [`SessionRuntime::stop`] ended the turn.
    pub stopped: bool,
    /// Holds the CLI's stderr text when the stream never started: no
    /// `init` and no `result`, but diagnostics — Hermes's hard error for
    /// a nonexistent profile, for example. `None` otherwise.
    pub pre_session_failure: Option<String>,
}

/// What [`SessionRuntime::send`] returned.
///
/// The ran turn's outcome is the largest variant; a receipt is handed
/// back once and destructured at once, so boxing it would only ripple
/// through every caller without saving anything that matters.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendReceipt {
    /// The turn ran to completion on the calling thread.
    Ran(TurnOutcome),
    /// The prompt joined the chat's queue behind the running turn;
    /// [`SessionRuntime::run_queued`] or
    /// [`SessionRuntime::run_queued_streaming`] drains it. `position` is
    /// the prompt's 1-based place in the queue.
    Queued {
        /// Holds the 1-based queue position.
        position: usize,
    },
}

/// Hosts the chats of one agent kind: per-chat sessions over per-turn
/// one-shot subprocesses, with the bridge's environment policy.
///
/// The shell holds one runtime and rebuilds it when the settings change
/// (the runtime snapshots [`AgentSettings`] at construction, like the
/// bridge does per run). Chat state lives in the runtime, so rebuilding
/// it drops continuity maps — the CLIs' own sessions survive; only the
/// chat-to-id mapping is lost.
///
/// The runtime is neither `Clone` nor `Debug`: cloning it would fork the
/// chat state, and the state holds live children and locks.
pub struct SessionRuntime {
    /// Holds the bridge whose settings and locate rules the turns follow.
    bridge: AgentBridge,
    /// Holds the per-chat state, keyed by panel thread id.
    chats: Mutex<HashMap<String, ChatSession>>,
}

/// The state of one running subprocess, shared with [`SessionRuntime::stop`].
struct RunningTurn {
    /// Holds whether [`SessionRuntime::stop`] signalled the turn.
    stop: Arc<AtomicBool>,
    /// Holds the child; the turn polls it, `stop` kills it.
    child: Mutex<Child>,
}

/// The state of one chat.
struct ChatSession {
    /// Holds the session name.
    name: String,
    /// Holds the folder every turn runs in.
    workdir: PathBuf,
    /// Holds the parent environment snapshot of [`SessionRuntime::start`].
    env: Vec<(OsString, OsString)>,
    /// Holds the CLI's session id of the latest turn that reported one.
    cli_session_id: Option<String>,
    /// Holds how many turns the chat has run.
    turns: u64,
    /// Holds whether a turn is running.
    phase: ChatPhase,
    /// Holds the prompts sent while a turn runs, in order.
    queued: VecDeque<String>,
    /// Holds the running turn's handle, while one runs.
    running: Option<Arc<RunningTurn>>,
}

impl ChatSession {
    /// Returns a fresh chat's state.
    fn new(name: String, workdir: PathBuf, env: Vec<(OsString, OsString)>) -> ChatSession {
        ChatSession {
            name,
            workdir,
            env,
            cli_session_id: None,
            turns: 0,
            phase: ChatPhase::Idle,
            queued: VecDeque::new(),
            running: None,
        }
    }

    /// Returns the chat's state snapshot.
    fn state(&self) -> ChatState {
        ChatState {
            name: self.name.clone(),
            phase: self.phase,
            queued: self.queued.len(),
            cli_session_id: self.cli_session_id.clone(),
            turns: self.turns,
            workdir: self.workdir.clone(),
        }
    }

    /// Records one finished turn: the turn count, and the CLI's session
    /// id for continuity — the `result` record's id wins, then the
    /// `init` line's, then Hermes's trailing stderr `session_id:` line.
    /// A turn that reports nothing keeps the id it already had.
    fn record(&mut self, outcome: &TurnOutcome) {
        self.turns += 1;
        let from_result = outcome
            .result
            .as_ref()
            .and_then(|result| result.session_id.as_deref())
            .filter(|id| is_valid_session_id(id))
            .map(String::from);
        let from_init = outcome.events.iter().find_map(|event| match event {
            AgentEvent::Init { session_id, .. } => session_id
                .as_deref()
                .filter(|id| is_valid_session_id(id))
                .map(String::from),
            _ => None,
        });
        let from_stderr = outcome
            .stderr
            .lines()
            .rev()
            .find(|line| line.starts_with("session_id:"))
            .and_then(|line| line.strip_prefix("session_id:"))
            .map(str::trim)
            .filter(|id| is_valid_session_id(id))
            .map(String::from);
        if let Some(id) = from_result.or(from_init).or(from_stderr) {
            self.cli_session_id = Some(id);
        }
    }
}

/// What ended a turn's process.
enum TurnEnd {
    /// The process exited on its own.
    Exited(ExitStatus),
    /// The deadline passed; the process was killed.
    TimedOut(Duration),
    /// `try_wait` failed; the process state is unknown.
    WaitFailed(io::Error),
}

/// The stdout parse state shared between the reader thread and the turn.
#[derive(Default)]
struct ParsedStream {
    /// Holds the parsed events, in stream order.
    events: Vec<AgentEvent>,
    /// Holds the skipped non-empty lines.
    ignored: usize,
    /// Holds whether stdout was cut at [`MAX_OUTPUT_BYTES`].
    truncated: bool,
}

impl SessionRuntime {
    /// Returns a runtime hosting chats under `settings`. The settings
    /// snapshot is fixed: the shell rebuilds the runtime when the user
    /// changes them.
    pub fn new(settings: AgentSettings) -> SessionRuntime {
        SessionRuntime {
            bridge: AgentBridge::new(settings),
            chats: Mutex::new(HashMap::new()),
        }
    }

    /// Starts the chat of panel thread `panel_thread_id`: validates and
    /// remembers its name ([`session_name`]), its working folder (which
    /// must be absolute and is created) and its parent environment
    /// snapshot, and fails now on everything the first turn would hit —
    /// the bridge switch, the binary, the Hermes profile. Starting a
    /// chat that exists refreshes its folder and environment and keeps
    /// its continuity, queue and turn count.
    ///
    /// Returns the chat's state snapshot.
    ///
    /// # Errors
    ///
    /// Returns [`AgentError::BadChatId`], [`AgentError::RelativeWorkdir`],
    /// [`AgentError::Disabled`], [`AgentError::NotFound`],
    /// [`AgentError::RelativePath`], [`AgentError::BadProfile`] or
    /// [`AgentError::Io`].
    pub fn start(
        &self,
        panel_thread_id: &str,
        workdir: &Path,
        parent_env: &[(OsString, OsString)],
    ) -> Result<ChatState, AgentError> {
        let name = session_name(panel_thread_id)
            .ok_or_else(|| AgentError::BadChatId(panel_thread_id.to_string()))?;
        if !workdir.is_absolute() {
            return Err(AgentError::RelativeWorkdir(workdir.to_path_buf()));
        }
        self.bridge.locate(parent_env)?;
        let _profile = self.bridge.settings().profile_flag()?;
        std::fs::create_dir_all(workdir)?;
        let mut chats = self.lock();
        if let Some(chat) = chats.get_mut(panel_thread_id) {
            chat.workdir = workdir.to_path_buf();
            chat.env = parent_env.to_vec();
        } else {
            chats.insert(
                panel_thread_id.to_string(),
                ChatSession::new(name, workdir.to_path_buf(), parent_env.to_vec()),
            );
        }
        Ok(chats
            .get(panel_thread_id)
            .expect("the chat was just entered")
            .state())
    }

    /// Sends `prompt` to the chat: the turn runs on the calling thread
    /// and its outcome comes back; a prompt sent while the chat's turn
    /// is running joins the queue instead (see
    /// [`SessionRuntime::run_queued`]). The prompt obeys the same
    /// [`MAX_PROMPT_BYTES`] bound as the one-shot run.
    ///
    /// # Errors
    ///
    /// Returns [`AgentError::NotStarted`], [`AgentError::BadPrompt`],
    /// [`AgentError::BadProfile`], [`AgentError::Disabled`],
    /// [`AgentError::NotFound`], [`AgentError::TimedOut`],
    /// [`AgentError::Io`] or [`AgentError::SessionUnsupported`]. A
    /// nonzero CLI exit is not an error: it is in
    /// [`TurnOutcome::exit_code`] and the turn's events.
    pub fn send(&self, panel_thread_id: &str, prompt: &str) -> Result<SendReceipt, AgentError> {
        self.send_inner(panel_thread_id, prompt, None)
    }

    /// Sends `prompt` like [`SessionRuntime::send`], handing every parsed
    /// [`AgentEvent`] to `emit` as it is read, so the desktop command
    /// surface can forward the stream to the panel while the turn runs.
    /// The callback runs on the runtime's reader thread: it must be
    /// thread-safe and must not panic or block long.
    ///
    /// # Errors
    ///
    /// The errors of [`SessionRuntime::send`].
    pub fn send_streaming(
        &self,
        panel_thread_id: &str,
        prompt: &str,
        emit: &(dyn Fn(&AgentEvent) + Send + Sync),
    ) -> Result<SendReceipt, AgentError> {
        self.send_inner(panel_thread_id, prompt, Some(emit))
    }

    /// Runs the next queued prompt of the chat, if the chat is idle and
    /// its queue is not empty; the queued prompt keeps its place when
    /// spawning fails.
    ///
    /// Returns `None` when the chat has nothing queued or a turn is
    /// running; the caller (the desktop command surface) drives the
    /// drain after each turn.
    ///
    /// # Errors
    ///
    /// The errors of [`SessionRuntime::send`], minus [`AgentError::BadPrompt`]
    /// (queued prompts were validated when they were sent).
    pub fn run_queued(&self, panel_thread_id: &str) -> Result<Option<TurnOutcome>, AgentError> {
        self.run_queued_inner(panel_thread_id, None)
    }

    /// Runs the next queued prompt like [`SessionRuntime::run_queued`],
    /// handing every parsed [`AgentEvent`] to `emit` as it is read, so a
    /// drained turn streams to the panel exactly like a direct send
    /// ([`SessionRuntime::send_streaming`]). The callback runs on the
    /// runtime's reader thread: it must be thread-safe and must not
    /// panic or block long. Only the events stream — the queue's
    /// semantics (FIFO, the prompt keeping its place on a spawn failure,
    /// the `None` when busy or empty) are [`SessionRuntime::run_queued`]'s.
    ///
    /// # Errors
    ///
    /// The errors of [`SessionRuntime::run_queued`].
    pub fn run_queued_streaming(
        &self,
        panel_thread_id: &str,
        emit: &(dyn Fn(&AgentEvent) + Send + Sync),
    ) -> Result<Option<TurnOutcome>, AgentError> {
        self.run_queued_inner(panel_thread_id, Some(emit))
    }

    /// The shared body of [`SessionRuntime::run_queued`] and
    /// [`SessionRuntime::run_queued_streaming`]: pop the queue's front
    /// when the chat is idle, spawn its turn with `sink` as the event
    /// stream's sink, and run it; the prompt keeps its place when
    /// spawning fails.
    fn run_queued_inner(
        &self,
        panel_thread_id: &str,
        sink: Option<&(dyn Fn(&AgentEvent) + Send + Sync)>,
    ) -> Result<Option<TurnOutcome>, AgentError> {
        let mut chats = self.lock();
        let chat = chats
            .get_mut(panel_thread_id)
            .ok_or_else(|| AgentError::NotStarted(panel_thread_id.to_string()))?;
        if chat.phase == ChatPhase::Running {
            return Ok(None);
        }
        let Some(prompt) = chat.queued.pop_front() else {
            return Ok(None);
        };
        let running = match self.spawn_locked(chat) {
            Ok(running) => running,
            Err(err) => {
                // The turn could not start: the prompt keeps its place.
                chat.queued.push_front(prompt);
                return Err(err);
            }
        };
        drop(chats);
        Ok(Some(self.run_and_finalize(
            panel_thread_id,
            running,
            &prompt,
            sink,
        )?))
    }

    /// Stops the chat's running turn, best effort: the process is killed
    /// (a hard kill on Unix — a graceful Claude Code SIGINT turn-end is a
    /// seam), the turn's outcome carries [`TurnOutcome::stopped`], and
    /// queued prompts stay queued.
    ///
    /// Returns whether a turn was running and was signalled.
    pub fn stop(&self, panel_thread_id: &str) -> bool {
        let chats = self.lock();
        let Some(running) = chats
            .get(panel_thread_id)
            .and_then(|chat| chat.running.as_ref())
        else {
            return false;
        };
        running.stop.store(true, Ordering::Relaxed);
        let _ = running
            .child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .kill();
        true
    }

    /// Returns the chat's state snapshot, or `None` when the chat was
    /// never started or was forgotten.
    pub fn state(&self, panel_thread_id: &str) -> Option<ChatState> {
        let chats = self.lock();
        chats.get(panel_thread_id).map(ChatSession::state)
    }

    /// Drops the chat's state: its name, continuity, queue and turn
    /// count. A turn that is still running keeps running, but its
    /// outcome has no chat to land in — prefer forgetting when the chat
    /// is idle or after [`SessionRuntime::stop`].
    ///
    /// Returns whether the chat existed.
    pub fn forget(&self, panel_thread_id: &str) -> bool {
        let mut chats = self.lock();
        chats.remove(panel_thread_id).is_some()
    }

    /// Takes the chat lock, ignoring a panic in another thread.
    fn lock(&self) -> MutexGuard<'_, HashMap<String, ChatSession>> {
        self.chats.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The shared body of [`SessionRuntime::send`] and
    /// [`SessionRuntime::send_streaming`]: validate, queue when a turn
    /// runs, else spawn and run the turn.
    fn send_inner(
        &self,
        panel_thread_id: &str,
        prompt: &str,
        sink: Option<&(dyn Fn(&AgentEvent) + Send + Sync)>,
    ) -> Result<SendReceipt, AgentError> {
        if prompt.is_empty() || prompt.len() > MAX_PROMPT_BYTES {
            return Err(AgentError::BadPrompt);
        }
        let mut chats = self.lock();
        let chat = chats
            .get_mut(panel_thread_id)
            .ok_or_else(|| AgentError::NotStarted(panel_thread_id.to_string()))?;
        if chat.phase == ChatPhase::Running {
            chat.queued.push_back(prompt.to_string());
            return Ok(SendReceipt::Queued {
                position: chat.queued.len(),
            });
        }
        let running = self.spawn_locked(chat)?;
        drop(chats);
        Ok(SendReceipt::Ran(self.run_and_finalize(
            panel_thread_id,
            running,
            prompt,
            sink,
        )?))
    }

    /// Marks the chat running and spawns its turn's process, while the
    /// caller holds the chat lock — so [`SessionRuntime::stop`] can
    /// never miss a turn that is starting. A spawn failure puts the
    /// phase back.
    fn spawn_locked(&self, chat: &mut ChatSession) -> Result<Arc<RunningTurn>, AgentError> {
        chat.phase = ChatPhase::Running;
        match self.spawn_chat(chat) {
            Ok(running) => {
                chat.running = Some(Arc::clone(&running));
                Ok(running)
            }
            Err(err) => {
                chat.phase = ChatPhase::Idle;
                Err(err)
            }
        }
    }

    /// Spawns one turn's subprocess: the bridge's locate rules, the
    /// turn's arguments, the chat's folder, and the environment
    /// snapshot filtered through the bridge's allowlist exactly as the
    /// one-shot run filters it.
    fn spawn_chat(&self, chat: &ChatSession) -> Result<Arc<RunningTurn>, AgentError> {
        let args = turn_args(
            self.bridge.settings(),
            &chat.name,
            chat.cli_session_id.as_deref(),
            &chat.workdir,
        )?;
        let binary = self.bridge.locate(&chat.env)?;
        let mut command = Command::new(&binary);
        command
            .args(&args)
            .current_dir(&chat.workdir)
            .env_clear()
            .envs(
                chat.env
                    .iter()
                    .filter(|(key, _)| self.bridge.settings().kind.passes_env(key))
                    .map(|(k, v)| (k.as_os_str(), v.as_os_str())),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = command.spawn()?;
        Ok(Arc::new(RunningTurn {
            stop: Arc::new(AtomicBool::new(false)),
            child: Mutex::new(child),
        }))
    }

    /// Runs the turn and lands its outcome in the chat (phase back to
    /// idle, continuity recorded), whatever the outcome was.
    fn run_and_finalize(
        &self,
        panel_thread_id: &str,
        running: Arc<RunningTurn>,
        prompt: &str,
        sink: Option<&(dyn Fn(&AgentEvent) + Send + Sync)>,
    ) -> Result<TurnOutcome, AgentError> {
        let outcome = self.run_turn(&running, prompt, sink);
        let mut chats = self.lock();
        if let Some(chat) = chats.get_mut(panel_thread_id) {
            chat.phase = ChatPhase::Idle;
            chat.running = None;
            if let Ok(outcome) = &outcome {
                chat.record(outcome);
            }
        }
        outcome
    }

    /// Runs one turn's process to its end: the prompt on stdin, the
    /// stdout stream parsed line by line into events (and handed to the
    /// sink as it is read), stderr kept as capped diagnostics, and the
    /// per-turn deadline watching the process.
    fn run_turn(
        &self,
        running: &Arc<RunningTurn>,
        prompt: &str,
        sink: Option<&(dyn Fn(&AgentEvent) + Send + Sync)>,
    ) -> Result<TurnOutcome, AgentError> {
        let settings = self.bridge.settings();
        let adapter = adapter_for(settings.kind).ok_or_else(|| {
            AgentError::SessionUnsupported(settings.kind.binary_name().to_string())
        })?;
        let mut child = running.child.lock().unwrap_or_else(PoisonError::into_inner);
        let mut stdin = child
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
        // A CLI that exits without reading its input closes the pipe;
        // that is its choice, not a runtime failure.
        let _ = stdin.write_all(prompt.as_bytes());
        drop(stdin);
        drop(child);

        let parsed = Arc::new(Mutex::new(ParsedStream::default()));
        let (end, out_joined, stderr_joined) = std::thread::scope(|scope| {
            let parse_slot = Arc::clone(&parsed);
            let out_handle = scope.spawn(move || {
                let mut bytes = 0usize;
                let mut cut = false;
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    bytes += line.len() + 1;
                    if bytes > MAX_OUTPUT_BYTES {
                        // Keep draining so the process can finish, but
                        // stop parsing: the stream is cut.
                        cut = true;
                        continue;
                    }
                    let events = adapter.parse_line(&line);
                    if events.is_empty() {
                        parse_slot
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .ignored += 1;
                    } else {
                        if let Some(emit) = sink {
                            for event in &events {
                                emit(event);
                            }
                        }
                        parse_slot
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .events
                            .extend(events);
                    }
                }
                parse_slot
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .truncated = cut;
            });
            let err_handle = scope.spawn(move || read_capped(stderr));
            let deadline = Duration::from_secs(settings.timeout_secs.max(1));
            let started = Instant::now();
            let end = loop {
                {
                    let mut guard = running.child.lock().unwrap_or_else(PoisonError::into_inner);
                    match guard.try_wait() {
                        Ok(Some(status)) => break TurnEnd::Exited(status),
                        Ok(None) => {}
                        Err(err) => break TurnEnd::WaitFailed(err),
                    }
                }
                if started.elapsed() >= deadline {
                    // Stopping is best effort; the readers end with the
                    // pipes.
                    let _ = running
                        .child
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .kill();
                    let _ = running
                        .child
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .wait();
                    break TurnEnd::TimedOut(deadline);
                }
                std::thread::sleep(Duration::from_millis(20));
            };
            // The process has exited or been killed: both pipes close
            // and the readers end. A reader that panicked comes back
            // as the join error, not a re-panic.
            let out_joined = out_handle.join();
            let stderr_joined = err_handle.join();
            (end, out_joined, stderr_joined)
        });
        out_joined.map_err(|_| io::Error::other("stdout reader panicked"))?;
        let stderr_read = stderr_joined.map_err(|_| io::Error::other("stderr reader panicked"))?;
        let (stderr_text, err_cut) = stderr_read?;
        let status = match end {
            TurnEnd::Exited(status) => status,
            TurnEnd::TimedOut(deadline) => return Err(AgentError::TimedOut(deadline)),
            TurnEnd::WaitFailed(err) => return Err(err.into()),
        };
        let (events, ignored, out_cut) = {
            let mut guard = parsed.lock().unwrap_or_else(PoisonError::into_inner);
            (
                std::mem::take(&mut guard.events),
                guard.ignored,
                guard.truncated,
            )
        };
        let result = events.iter().find_map(|event| match event {
            AgentEvent::Result(result) => Some(result.clone()),
            _ => None,
        });
        // Hermes's hard errors land before any event: no `init`, no
        // `result`, but diagnostics on stderr (a nonexistent profile,
        // for example). Surface them instead of an empty answer.
        let has_init = events
            .iter()
            .any(|event| matches!(event, AgentEvent::Init { .. }));
        let pre_session_failure = if result.is_none() && !has_init && !stderr_text.trim().is_empty()
        {
            Some(stderr_text.trim().to_string())
        } else {
            None
        };
        Ok(TurnOutcome {
            exit_code: status.code(),
            events,
            result,
            stderr: stderr_text,
            truncated: out_cut || err_cut,
            ignored_events: ignored,
            stopped: running.stop.load(Ordering::Relaxed),
            pre_session_failure,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the naming scheme: the `joseph-` prefix and the id charset
    /// that keeps the name a name, not a path or a flag.
    #[test]
    fn session_names_follow_the_scheme() {
        assert_eq!(session_name("t1").as_deref(), Some("joseph-t1"));
        assert_eq!(
            session_name("chart-42_XY").as_deref(),
            Some("joseph-chart-42_XY")
        );
        let longest = "x".repeat(MAX_THREAD_ID_LEN);
        assert!(session_name(&longest).is_some());
        let too_long = "x".repeat(MAX_THREAD_ID_LEN + 1);
        for bad in [
            "",
            "../x",
            "a b",
            "a.b",
            "a/b",
            "a\\b",
            too_long.as_str(),
            "ünïcode",
        ] {
            assert_eq!(session_name(bad), None, "{bad:?} must be rejected");
        }
    }

    /// Checks the turn arguments per backend: Hermes's named-thread
    /// continuation and `--in` folder on every turn behind the profile
    /// flag, Claude Code's print-mode stream with `--resume` only once
    /// a session id exists, and Codex's per-turn `exec` with `resume`
    /// only once a thread id exists.
    #[test]
    fn turn_args_carry_continuity_per_backend() {
        let folder = Path::new("/tmp/joseph-chat");
        let hermes = AgentSettings {
            enabled: true,
            kind: AgentKind::Hermes,
            hermes_profile: Some("night-desk".into()),
            ..AgentSettings::default()
        };
        assert_eq!(
            turn_args(&hermes, "joseph-thread-1", None, folder).expect("args"),
            [
                "-p",
                "night-desk",
                "chat",
                "-c",
                "joseph-thread-1",
                "--create-if-missing",
                "--in",
                "/tmp/joseph-chat",
                "--query-file",
                "-",
                "--format",
                "stream-json",
                "--source",
                "tool",
            ]
        );
        // No profile: no `-p`; the session id is recorded for display,
        // Hermes's continuity is the name.
        let bare = AgentSettings {
            enabled: true,
            kind: AgentKind::Hermes,
            ..AgentSettings::default()
        };
        assert_eq!(
            turn_args(&bare, "joseph-t", Some("ses-1"), folder).expect("args"),
            [
                "chat",
                "-c",
                "joseph-t",
                "--create-if-missing",
                "--in",
                "/tmp/joseph-chat",
                "--query-file",
                "-",
                "--format",
                "stream-json",
                "--source",
                "tool",
            ]
        );
        // A malformed profile is rejected before the CLI is started.
        let bad = AgentSettings {
            enabled: true,
            kind: AgentKind::Hermes,
            hermes_profile: Some("../x".into()),
            ..AgentSettings::default()
        };
        assert!(matches!(
            turn_args(&bad, "joseph-t", None, folder),
            Err(AgentError::BadProfile(_))
        ));
        // Claude Code: the first turn has no resume flag; later turns
        // carry the session id; an id that is not argument-safe is
        // dropped rather than passed through. The folder is Hermes's:
        // the other backends take their cwd from the process.
        let claude = AgentSettings {
            enabled: true,
            kind: AgentKind::ClaudeCode,
            ..AgentSettings::default()
        };
        assert_eq!(
            turn_args(&claude, "joseph-t", None, folder).expect("first turn"),
            ["-p", "--output-format", "stream-json", "--verbose"]
        );
        assert_eq!(
            turn_args(&claude, "joseph-t", Some("cl-9"), folder).expect("resumed"),
            [
                "-p",
                "--output-format",
                "stream-json",
                "--verbose",
                "--resume",
                "cl-9",
            ]
        );
        assert_eq!(
            turn_args(&claude, "joseph-t", Some("--danger"), folder).expect("filtered"),
            ["-p", "--output-format", "stream-json", "--verbose"]
        );
        // Codex: the first turn is a plain one-shot `exec` with the
        // prompt on stdin; later turns resume the thread id; an id that
        // is not argument-safe is dropped rather than passed through.
        let codex = AgentSettings {
            enabled: true,
            kind: AgentKind::Codex,
            ..AgentSettings::default()
        };
        assert_eq!(
            turn_args(&codex, "joseph-t", None, folder).expect("first turn"),
            ["exec", "--json", "--skip-git-repo-check", "-"]
        );
        assert_eq!(
            turn_args(
                &codex,
                "joseph-t",
                Some("01a29c17-0783-7cb3-b4d2-dd64dc975f15"),
                folder
            )
            .expect("resumed"),
            [
                "exec",
                "resume",
                "--json",
                "--skip-git-repo-check",
                "--all",
                "01a29c17-0783-7cb3-b4d2-dd64dc975f15",
                "-"
            ]
        );
        assert_eq!(
            turn_args(&codex, "joseph-t", Some("--danger"), folder).expect("filtered"),
            ["exec", "--json", "--skip-git-repo-check", "-"]
        );
    }

    /// Checks the session-id rule: an id is recorded and passed back only
    /// when it is argument-safe.
    #[test]
    fn session_ids_must_be_argument_safe() {
        for good in ["ses-1", "01934abc-def", "a.b_c-9"] {
            assert!(is_valid_session_id(good), "{good:?} must be valid");
        }
        let too_long = "x".repeat(MAX_SESSION_ID_LEN + 1);
        for bad in ["", "-lead", "a b", "a/b", "a\\b", "../x", too_long.as_str()] {
            assert!(!is_valid_session_id(bad), "{bad:?} must be rejected");
        }
    }

    /// Checks the continuity recording: the result's id wins, then the
    /// init line's, then Hermes's stderr line; a turn that reports
    /// nothing keeps the id it had, and an unsafe id is never recorded.
    #[test]
    fn continuity_records_the_cli_session_id() {
        let mut chat = ChatSession::new("joseph-t".into(), PathBuf::from("/tmp"), Vec::new());
        chat.record(&TurnOutcome {
            events: vec![
                AgentEvent::Init {
                    model: None,
                    session_id: Some("from-init".to_string()),
                },
                AgentEvent::Result(TurnResult {
                    session_id: Some("from-result".to_string()),
                    ..TurnResult::default()
                }),
            ],
            // The runtime extracts the terminal record from the stream;
            // the fixture must mirror that.
            result: Some(TurnResult {
                session_id: Some("from-result".to_string()),
                ..TurnResult::default()
            }),
            ..TurnOutcome::default()
        });
        assert_eq!(chat.cli_session_id.as_deref(), Some("from-result"));
        chat.record(&TurnOutcome {
            events: vec![AgentEvent::Init {
                model: None,
                session_id: Some("from-init".to_string()),
            }],
            ..TurnOutcome::default()
        });
        assert_eq!(chat.cli_session_id.as_deref(), Some("from-init"));
        chat.record(&TurnOutcome {
            stderr: "diagnostics\nsession_id: from-stderr\n".to_string(),
            ..TurnOutcome::default()
        });
        assert_eq!(chat.cli_session_id.as_deref(), Some("from-stderr"));
        chat.record(&TurnOutcome::default());
        assert_eq!(chat.cli_session_id.as_deref(), Some("from-stderr"));
        chat.record(&TurnOutcome {
            events: vec![AgentEvent::Result(TurnResult {
                session_id: Some("--danger".to_string()),
                ..TurnResult::default()
            })],
            result: Some(TurnResult {
                session_id: Some("--danger".to_string()),
                ..TurnResult::default()
            }),
            ..TurnOutcome::default()
        });
        assert_eq!(chat.cli_session_id.as_deref(), Some("from-stderr"));
        assert_eq!(chat.turns, 5);
    }
}
