// SPDX-License-Identifier: AGPL-3.0-only
//! Terminal keyboard actions, default bindings and user overrides.
//!
//! This crate is the single source of truth for the Terminal's keyboard
//! shortcuts. It is a pure domain crate: no UI, no I/O, no async. It holds:
//!
//! - [`ActionId`]: the 73 configurable actions (33 view and workspace
//!   actions, 40 drawing tools) with stable string IDs, English titles, a
//!   [`Category`] and the default chords of the pinned OpenTern v0.3.15
//!   reference (9 tools start unbound).
//! - [`Chord`]: a [`Key`] with [`Modifiers`]. The primary modifier is Ctrl on
//!   Windows and Linux and Cmd on macOS; [`Chord::label`] shows it per
//!   [`Platform`]. Chords are stored in the OpenTern syntax (`Ctrl Shift T`)
//!   and compare equal however they were spelled.
//! - [`Keymap`]: defaults plus user overrides keyed by stable action ID, with
//!   bind, unbind, reset, conflict reports and [`Keymap::resolve`].
//! - [`FocusContext`]: where focus is (chart, editor, text field, IME
//!   composition, dialog, symbol search, agent prompt, shortcut recording),
//!   each with a fixed table of contextual keys ([`ContextCommand`]) that the
//!   user cannot rebind.
//!
//! # Resolving a key
//!
//! The host turns a key event into a [`Chord`] and the focused widget into a
//! [`FocusContext`], then calls [`Keymap::resolve`], which returns exactly
//! one [`Resolution`]. The order is: the context's overriding fixed keys,
//! then the global bindings (only in contexts that allow them, never in text
//! entry, dialogs, IME composition or recording), then fixed fallback keys
//! such as typing a letter on the chart to search or Ctrl+Shift+Z for redo.
//! While an IME composes text the host passes
//! [`FocusContext::ImeComposition`] and nothing fires.
//!
//! # Saved settings
//!
//! [`Keymap::to_overrides`] writes only the changed actions as a map from
//! stable action ID to chord string, `""` meaning unbound; the host stores it
//! as JSON. [`Keymap::from_overrides`] reads it back, keeps entries for
//! action IDs it does not know (so a newer version's settings survive a
//! round trip through an older one) and reports invalid values without
//! failing the whole load. [`ActionId::from_upstream_id`] maps OpenTern's
//! own setting keys for importers.
//!
//! # Web and desktop
//!
//! Browsers keep some chords for their own tabs and windows (Ctrl/Cmd+T,
//! Ctrl+W, Ctrl+Tab, Ctrl+Shift+T, ...). [`Chord::is_browser_reserved`] and
//! [`Keymap::browser_reserved_actions`] flag them so the Web build can point
//! to another way to run those actions; the desktop app keeps the binding.
//!
//! # How the Terminal consumes it
//!
//! Today the Terminal is TypeScript. Its command IDs and normalized combos
//! (`shift+alt+mod+key`, see `normalizeCombo` in the feature registry) are
//! the same strings this crate uses: [`ActionId::id`] and
//! [`ContextCommand::id`] are command IDs, and [`Chord::to_combo`] /
//! [`Chord::parse`] convert to and from combos. The Terminal can therefore
//! adopt the action list, defaults and override format before any Rust runs
//! in the browser, with this crate's tests as the specification. When the
//! Terminal moves to Rust compiled to WebAssembly (`crates/terminal-web`), it
//! links this crate directly and calls [`Keymap::resolve`] from its key
//! handler, so desktop and Web share one implementation.

#![deny(missing_docs)]

mod action;
mod chord;
mod context;
mod key;
mod keymap;

pub use action::{ActionId, Category, DrawingTool};
pub use chord::{Chord, ChordParseError, Modifiers, Platform};
pub use context::{ContextBinding, ContextCommand, FocusContext, KeyPattern, Precedence, Target};
pub use key::Key;
pub use keymap::{BindError, Conflict, Keymap, LoadedKeymap, OverrideError, Resolution};
