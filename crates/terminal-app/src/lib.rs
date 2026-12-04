// SPDX-License-Identifier: AGPL-3.0-only
//! The Rust/Wasm Terminal shell.
//!
//! A Leptos client-side app composed from the Rust Terminal crates: the
//! workspace tabs, top bar, drawing toolbar, watchlist and bottom panel
//! around a Canvas 2D chart. `joseph-chart-core` lays out the candles,
//! `joseph-indicators` computes the studies, `joseph-drawing-core` places,
//! hit-tests and edits drawings, `joseph-terminal-keymap` resolves
//! shortcuts by focus context, and `joseph-terminal-web`'s treemap lays out
//! the market overview. The browser talks to Market only over its
//! versioned HTTP and WebSocket API.
//!
//! The modules outside `ui` hold the state and geometry as plain Rust so
//! `cargo test` covers them natively; `ui` is the browser adapter, built
//! for `wasm32-unknown-unknown` only.

pub mod drawings;
pub mod keys;
pub mod market;
pub mod overview;
pub mod studies;
pub mod timeframe;
pub mod viewport;
pub mod watchlist;
pub mod workspace;

#[cfg(target_arch = "wasm32")]
mod ui;
