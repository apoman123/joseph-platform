// SPDX-License-Identifier: MIT
//! The shell-side half of the chat-session command surface (B2).
//!
//! The Terminal window hosts the chat panel; this module is the engine
//! behind the four Tauri commands it calls (`agent_session_start`,
//! [`drive_send`] for `agent_session_send`, `agent_session_stop`,
//! `agent_session_state`), kept free of the Tauri toolchain so the
//! registry, the payloads and the turn driver build and are tested on
//! every machine. The thin `#[tauri::command]` wrappers live in
//! [`crate::app`].
//!
//! # The event channel
//!
//! A turn streams its parsed [`AgentEvent`]s while it runs; the window
//! listens with the Tauri event API (`core:event:default`, already
//! granted to both windows) and filters by the `chat_id` each payload
//! carries. Three events, on the `joseph-desktop://` scheme the shell
//! already uses:
//!
//! - [`AGENT_EVENT`]: one parsed [`AgentEvent`] of a running turn
//!   ([`ChatEvent`]), as [`SessionRuntime::send_streaming`] and
//!   [`SessionRuntime::run_queued_streaming`] read it — a direct send
//!   and a drained turn stream on the same channel. The callback runs
//!   on the runtime's reader thread, so the wrapper only serializes and
//!   emits — it must not panic or block long.
//! - [`AGENT_TURN_FINISHED`]: the [`TurnOutcome`] of a turn that
//!   drained from the queue ([`ChatTurnFinished`]). The drained turn
//!   streamed its events on [`AGENT_EVENT`] while it ran, like a direct
//!   send; the outcome still arrives once, after the stream ends, so
//!   the delivery stays disjoint.
//! - [`AGENT_TURN_FAILED`]: a queued turn could not run (the CLI went
//!   away, the chat was forgotten); the prompt keeps its queue place
//!   ([`ChatTurnFailed`]).
//!
//! Delivery is disjoint: the outcome of the prompt a `send` call
//! carried comes back from that call ([`ChatSendReceipt`]); every other
//! completed turn arrives as [`AGENT_TURN_FINISHED`]. No outcome is
//! delivered twice, and none is lost.
//!
//! # The runtime registry
//!
//! The shell holds one [`SessionRuntime`] behind a [`SessionRegistry`]:
//! the registry snapshots the [`AgentSettings`] the runtime was built
//! from and rebuilds it when the settings change, as the runtime's own
//! docs prescribe. Rebuilding drops the chat-to-id maps; the CLIs' own
//! sessions survive. A turn already running holds its runtime's `Arc`,
//! so it finishes on the runtime it started on and its outcome lands in
//! that (orphaned) runtime's state — never in the new one.
//!
//! # The per-chat folder and the environment
//!
//! [`chat_workdir`] gives a chat its folder under the shell's data
//! directory, checking the chat id against the session-name rule first
//! so the folder can never become a path or a traversal. The command
//! wrappers snapshot the parent environment once, at `start`; every
//! turn re-filters it through [`crate::agent::AgentKind::passes_env`]
//! inside the runtime, so no `JOSEPH_*`/`HERMES_*` variable ever
//! reaches a CLI.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use serde::Serialize;

use crate::agent::{
    AgentError, AgentEvent, AgentSettings, SendReceipt, SessionRuntime, TurnOutcome, session_name,
};

/// The event carrying one parsed [`AgentEvent`] of a running turn: the
/// [`ChatEvent`] payload, filtered by the window on its `chat_id`.
pub const AGENT_EVENT: &str = "joseph-desktop://agent-event";

/// The event carrying the [`TurnOutcome`] of a turn that drained from
/// the queue: the [`ChatTurnFinished`] payload.
pub const AGENT_TURN_FINISHED: &str = "joseph-desktop://agent-turn-finished";

/// The event carrying why a queued turn could not run: the
/// [`ChatTurnFailed`] payload. The prompt keeps its queue place.
pub const AGENT_TURN_FAILED: &str = "joseph-desktop://agent-turn-failed";

/// One parsed [`AgentEvent`] of a chat's turn, on the wire
/// ([`AGENT_EVENT`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ChatEvent {
    /// Holds the chat the event belongs to (the panel thread id).
    pub chat_id: String,
    /// Holds the event, in the runtime's serialized shape.
    pub event: AgentEvent,
}

/// The outcome of a chat's turn that drained from the queue, on the
/// wire ([`AGENT_TURN_FINISHED`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ChatTurnFinished {
    /// Holds the chat the turn ran in.
    pub chat_id: String,
    /// Holds the turn's outcome, in the runtime's serialized shape.
    pub outcome: TurnOutcome,
}

/// Why a queued turn could not run, on the wire
/// ([`AGENT_TURN_FAILED`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ChatTurnFailed {
    /// Holds the chat whose queued turn could not run.
    pub chat_id: String,
    /// Holds the error the runtime reported; the prompt keeps its queue
    /// place and can be sent again.
    pub error: String,
}

/// What the `agent_session_send` command returned.
///
/// The ran turn's outcome is the largest variant; a receipt is handed
/// back once and destructured at once (or serialized to the window),
/// so boxing it would only ripple through every caller without saving
/// anything that matters — the runtime's `SendReceipt` reasoning.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "receipt", rename_all = "snake_case")]
pub enum ChatSendReceipt {
    /// The prompt's turn ran to completion; the call carries its
    /// outcome (the queue drain that follows reports nothing for it —
    /// delivery is disjoint, see the module docs).
    Ran {
        /// Holds the turn's outcome.
        outcome: TurnOutcome,
    },
    /// The prompt joined the chat's queue behind the running turn; its
    /// outcome will arrive as [`AGENT_TURN_FINISHED`].
    Queued {
        /// Holds the prompt's 1-based place in the queue.
        position: usize,
    },
}

/// Hosts the shell's [`SessionRuntime`], rebuilding it when the agent
/// settings change.
///
/// The runtime snapshots its [`AgentSettings`] at construction; the
/// registry holds the runtime together with the snapshot it was built
/// from and swaps in a fresh one when the settings differ. The swap is
/// the documented rebuild: the chat-to-id maps are dropped, the CLIs'
/// own sessions survive, and a turn already running finishes on the
/// runtime it started on (it holds the `Arc`).
pub struct SessionRegistry {
    /// Holds the runtime and the settings snapshot it hosts chats under.
    holder: Mutex<Holder>,
}

/// The runtime and the settings it was built from.
struct Holder {
    /// Holds the runtime the commands drive.
    runtime: Arc<SessionRuntime>,
    /// Holds the agent settings the runtime snapshots.
    settings: AgentSettings,
}

impl SessionRegistry {
    /// Returns a registry hosting chats under `settings`.
    pub fn new(settings: AgentSettings) -> SessionRegistry {
        SessionRegistry {
            holder: Mutex::new(Holder {
                runtime: Arc::new(SessionRuntime::new(settings.clone())),
                settings,
            }),
        }
    }

    /// Returns the runtime for `settings`, rebuilding it when they
    /// differ from the snapshot it was built from (see
    /// [`SessionRegistry`]). The lock is held only for the swap; the
    /// returned `Arc` keeps the runtime alive for turns in flight.
    pub fn runtime(&self, settings: &AgentSettings) -> Arc<SessionRuntime> {
        let mut holder = self.holder.lock().unwrap_or_else(PoisonError::into_inner);
        if &holder.settings != settings {
            holder.runtime = Arc::new(SessionRuntime::new(settings.clone()));
            holder.settings = settings.clone();
        }
        Arc::clone(&holder.runtime)
    }
}

/// Returns the working folder of the chat `chat_id` under `root`: the
/// id checked against the session-name rule (so the folder can never
/// become a path or a traversal) and joined under the root.
///
/// # Errors
///
/// Returns [`AgentError::BadChatId`] for an id that cannot name a
/// session and [`AgentError::RelativeWorkdir`] for a root that is not
/// absolute.
pub fn chat_workdir(root: &Path, chat_id: &str) -> Result<PathBuf, AgentError> {
    session_name(chat_id).ok_or_else(|| AgentError::BadChatId(chat_id.to_string()))?;
    if !root.is_absolute() {
        return Err(AgentError::RelativeWorkdir(root.join(chat_id)));
    }
    Ok(root.join(chat_id))
}

/// Runs the chat's turn for `prompt` and hands every parsed
/// [`AgentEvent`] to `on_event` as it is read, then returns the
/// receipt: the ran turn's outcome, or the prompt's queue place.
///
/// This is the `agent_session_send` body minus the Tauri emit: the
/// caller wires `on_event` to its event channel. The command layer
/// drives [`drain_turns`] after a ran turn; this function does not, so
/// the caller's result is not delayed by queued turns.
///
/// # Errors
///
/// The errors of [`SessionRuntime::send_streaming`], including
/// [`AgentError::NotStarted`], [`AgentError::BadPrompt`] and the gates
/// of [`SessionRuntime::start`].
pub fn drive_send(
    runtime: &SessionRuntime,
    chat_id: &str,
    prompt: &str,
    on_event: &(dyn Fn(&AgentEvent) + Send + Sync),
) -> Result<ChatSendReceipt, AgentError> {
    Ok(match runtime.send_streaming(chat_id, prompt, on_event)? {
        SendReceipt::Ran(outcome) => ChatSendReceipt::Ran { outcome },
        SendReceipt::Queued { position } => ChatSendReceipt::Queued { position },
    })
}

/// Drains the chat's queue: runs the queued prompts one at a time,
/// streaming each parsed [`AgentEvent`] to `on_event` as it is read —
/// the same channel a direct send streams on
/// ([`SessionRuntime::run_queued_streaming`]) — handing each completed
/// turn's outcome to `on_drained`, and reporting the first failure to
/// `on_failed` (the prompt keeps its queue place, so the drain stops
/// instead of spinning).
///
/// The command layer runs this on its own thread after each ran turn;
/// a prompt queued while a turn runs is therefore always picked up by
/// the thread that just finished that turn. The callbacks run on the
/// drain thread (`on_drained`, `on_failed`) and on the runtime's reader
/// thread (`on_event`): they must not panic or block long.
pub fn drain_turns(
    runtime: &SessionRuntime,
    chat_id: &str,
    on_event: &(dyn Fn(&AgentEvent) + Send + Sync),
    on_drained: &(dyn Fn(&TurnOutcome) + Send + Sync),
    on_failed: &(dyn Fn(&str) + Send + Sync),
) {
    loop {
        match runtime.run_queued_streaming(chat_id, on_event) {
            Ok(Some(outcome)) => on_drained(&outcome),
            Ok(None) => break,
            Err(err) => {
                on_failed(&err.to_string());
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns agent settings differing only in `timeout_secs`.
    fn settings(timeout_secs: u64) -> AgentSettings {
        AgentSettings {
            enabled: true,
            timeout_secs,
            ..AgentSettings::default()
        }
    }

    /// Checks the registry hands out one runtime while the settings
    /// hold and a fresh one when they change, and that a changed
    /// snapshot is what the rebuild compares against.
    #[test]
    fn registry_rebuilds_when_the_settings_change() {
        let registry = SessionRegistry::new(settings(300));
        let first = registry.runtime(&settings(300));
        // The same settings: the same runtime, chats and all.
        let again = registry.runtime(&settings(300));
        assert!(Arc::ptr_eq(&first, &again));
        // Different settings: a fresh runtime replaces the hosted one.
        let rebuilt = registry.runtime(&settings(301));
        assert!(!Arc::ptr_eq(&first, &rebuilt));
        // The rebuild compares against the new snapshot now.
        assert!(Arc::ptr_eq(&rebuilt, &registry.runtime(&settings(301))));
        // A runtime in flight survives the swap (its Arc is the old
        // one), which is what lets a running turn finish on it.
        assert!(!Arc::ptr_eq(&first, &rebuilt));
    }

    /// Checks the per-chat folder boundary: the session-name rule
    /// guards the join, so no chat id becomes a path or a traversal.
    #[test]
    fn chat_workdir_checks_the_boundary() {
        let root = Path::new("/data/agent-sessions");
        assert_eq!(
            chat_workdir(root, "t-1_2").expect("a safe id"),
            PathBuf::from("/data/agent-sessions/t-1_2")
        );
        for bad in [
            "",
            "../escape",
            "a/b",
            "a\\b",
            "a b",
            "a.b",
            &"x".repeat(49),
        ] {
            assert!(
                matches!(chat_workdir(root, bad), Err(AgentError::BadChatId(_))),
                "{bad:?} must be rejected"
            );
        }
        // A relative root is reported, not joined into a relative path.
        assert!(matches!(
            chat_workdir(Path::new("relative"), "t-1"),
            Err(AgentError::RelativeWorkdir(_))
        ));
    }

    /// Checks the wire shapes the window consumes: the receipt's tags
    /// and the event payloads' keys, with the runtime's serialized
    /// [`AgentEvent`] and [`TurnOutcome`] shapes carried unchanged.
    #[test]
    fn payloads_serialize_for_the_web_contract() {
        let ran = serde_json::to_value(ChatSendReceipt::Ran {
            outcome: TurnOutcome {
                exit_code: Some(0),
                stopped: false,
                ..TurnOutcome::default()
            },
        })
        .expect("serializes");
        assert_eq!(ran["receipt"], "ran");
        assert_eq!(ran["outcome"]["exit_code"], 0);
        assert_eq!(ran["outcome"]["events"], serde_json::json!([]));
        assert_eq!(ran["outcome"]["stderr"], "");
        assert_eq!(ran["outcome"]["truncated"], false);
        assert_eq!(ran["outcome"]["ignored_events"], 0);
        assert_eq!(ran["outcome"]["stopped"], false);
        assert_eq!(ran["outcome"]["result"], serde_json::json!(null));
        assert_eq!(
            ran["outcome"]["pre_session_failure"],
            serde_json::json!(null)
        );
        let queued =
            serde_json::to_value(ChatSendReceipt::Queued { position: 2 }).expect("serializes");
        assert_eq!(
            queued,
            serde_json::json!({"receipt": "queued", "position": 2})
        );

        let event = serde_json::to_value(ChatEvent {
            chat_id: "t-1".into(),
            event: AgentEvent::TextDelta("hi".into()),
        })
        .expect("serializes");
        assert_eq!(
            event,
            serde_json::json!({"chat_id": "t-1", "event": {"TextDelta": "hi"}})
        );
        let finished = serde_json::to_value(ChatTurnFinished {
            chat_id: "t-1".into(),
            outcome: TurnOutcome::default(),
        })
        .expect("serializes");
        assert_eq!(finished["chat_id"], "t-1");
        assert_eq!(finished["outcome"]["exit_code"], serde_json::json!(null));
        let failed = serde_json::to_value(ChatTurnFailed {
            chat_id: "t-1".into(),
            error: "gone".into(),
        })
        .expect("serializes");
        assert_eq!(
            failed,
            serde_json::json!({"chat_id": "t-1", "error": "gone"})
        );
        // The event names stay on the scheme the shell already uses.
        for name in [AGENT_EVENT, AGENT_TURN_FINISHED, AGENT_TURN_FAILED] {
            assert!(name.starts_with("joseph-desktop://agent-"), "{name}");
        }
    }
}
