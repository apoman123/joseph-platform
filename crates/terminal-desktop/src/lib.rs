// SPDX-License-Identifier: MIT
//! The Joseph Terminal desktop shell.
//!
//! The desktop app is a Tauri 2 window around the Terminal web UI (the
//! Next.js Terminal today, the Rust/WebAssembly Terminal later), loaded by
//! URL or from an asset folder ([`ui_source`]). This library holds every
//! part of the shell that does not need a window, so it builds and is
//! tested on any machine; the window itself is the `gui` feature
//! (`src/main.rs` and [`app`]).
//!
//! - [`keys`]: Cmd on macOS, Ctrl elsewhere, for chords and menu
//!   accelerators, on top of `joseph-terminal-keymap`.
//! - [`keychain`]: Market and Execution session tokens in the OS keychain.
//! - [`update`]: Ed25519-signed update manifests, offered only with the
//!   user's consent, with staged installs and rollback on a failed start.
//! - [`handoff`]: encrypted LAN transfer of a workspace between two
//!   instances (X25519 PAKE with a six-digit code, ChaCha20-Poly1305).
//! - [`agent`]: the opt-in bridge to a local Claude Code, Codex or Hermes
//!   CLI.
//! - [`chat_session`]: the shell-side engine of the chat-session command
//!   surface the Terminal window calls (registry, payloads, turn driver).
//! - [`workspace_file`]: the Terminal's workspace file formats at the
//!   native open and save dialogs.
//! - [`deep_link`]: `joseph://` links and files passed at launch.
//! - [`settings`]: the shell's settings file (no secrets).
//!
//! See `docs/migration/DESKTOP.md` for building, packaging and what each
//! platform still needs.

#![deny(missing_docs)]

pub mod agent;
#[cfg(feature = "gui")]
pub mod app;
pub mod chat_session;
pub mod deep_link;
pub mod handoff;
pub mod keychain;
pub mod keys;
pub mod settings;
pub mod ui_source;
pub mod update;
pub mod workspace_file;
