// SPDX-License-Identifier: MIT
//! The optional bridge to a locally installed coding agent CLI.
//!
//! When the user turns it on in the desktop settings (it is off by
//! default), the shell can run a locally installed Claude Code (`claude`),
//! Codex (`codex`) or Hermes (`hermes`) CLI with a prompt from the
//! Terminal and show its answer. The module has two faces, sharing one
//! safety policy:
//!
//! - [`bridge`]: the one-shot run the settings dialog uses — one prompt
//!   on stdin, the answer on stdout, a cleared environment with an
//!   explicit allowlist ([`AgentKind::passes_env`]), a deadline and capped
//!   output. Its full policy documentation lives with it.
//! - [`session`]: the session runtime the chat panel uses — per-chat
//!   sessions over per-turn one-shot subprocesses, streaming the CLI's
//!   JSONL events through [`events`]' adapters, with session continuity
//!   the CLIs' own mechanisms and the very same environment policy: the
//!   `JOSEPH_*`/`HERMES_*` deny rules, the allowlist, `env_clear`, and
//!   nothing that switches a CLI's approval guardrails off.
//!
//! Everything the bridge exported before the module split is re-exported
//! here, so `agent::AgentBridge` and friends keep their paths.
//!
//! All three backends are hosted: Hermes and Claude Code over their
//! stream-json protocols, Codex over `codex exec --json` (its
//! experimental `app-server` JSON-RPC daemon is a seam for richer
//! streaming and approvals later).

mod bridge;
mod events;
mod session;

pub use bridge::{
    AgentBridge, AgentError, AgentKind, AgentOutput, AgentSettings, CLAUDE_CODE_ENV, CODEX_ENV,
    HERMES_ENV_PREFIX, JOSEPH_ENV_PREFIX, MAX_OUTPUT_BYTES, MAX_PROMPT_BYTES, NETWORK_ENV,
    PASSED_ENV, env_name_is, find_on_path, is_valid_hermes_profile,
};
pub use events::{
    AgentEvent, ClaudeAdapter, CodexAdapter, EventAdapter, HermesAdapter, TokenUsage, TurnResult,
    adapter_for,
};
pub use session::{
    ChatPhase, ChatState, SESSION_NAME_PREFIX, SendReceipt, SessionRuntime, TurnOutcome,
    session_name,
};
