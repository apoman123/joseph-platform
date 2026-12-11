// SPDX-License-Identifier: MIT
//! Chart drawing tools, drawing documents with undo/redo, and lossless
//! migration of the drawings the Terminal has saved.
//!
//! This is a pure domain crate: no UI, rendering backend, async runtime, I/O
//! or HTTP. It compiles for `wasm32-unknown-unknown` so the Rust Terminal
//! (`crates/terminal-web`) can link it directly; wiring it into a renderer
//! is a later step and today's TypeScript Terminal is unchanged.
//!
//! - [`Tool`]: the registry of the 40 keymap drawing tools (IDs shared with
//!   `joseph-terminal-keymap`), with placement, anchor counts, default
//!   [`Style`]s and the tool id their documents are stored under.
//! - [`Viewport`] ([`TimeAxis`], [`PriceAxis`]): chart coordinates ↔ time
//!   and price, consistent with `joseph-chart-core`'s layout; [`snap`] is
//!   the OHLC magnet.
//! - [`geometry`]: per-tool primitives, handles, hit-testing with
//!   [`Tolerance`]s and handle drags; [`measure`] holds the exact
//!   data-space math (Fibonacci levels, position sizing with documented
//!   rounding, ranges, pattern ratios); [`study`] the indicator references
//!   of AVWAP, volume profiles and the regression trend.
//! - [`Document`]: objects with stable [`ObjectId`]s, selection,
//!   [`Command`]s and undo/redo, serialized as the contract's versioned
//!   `DrawingCollection`; drawings are schema 2, whose [`Intervals`] limit
//!   the chart intervals a drawing shows on ([`Document::set_timeframe`]).
//! - [`migration`] and [`import`]: every stored Joseph tool id (37
//!   first-party, 86 `reference.*`) mapped to a Rust tool or kept as an
//!   [`OpaqueObject`] with a [`Compat`] status, and workspace import/export
//!   that writes unchanged objects back byte for byte.
//!
//! `docs/migration/DRAWINGS.md` describes the mapping table and statuses.

#![deny(missing_docs)]

pub mod anchor;
mod document;
pub mod drawing;
pub mod geom;
pub mod geometry;
pub mod import;
pub mod intervals;
mod json;
pub mod measure;
pub mod migration;
pub mod snap;
pub mod study;
pub mod style;
pub mod tool;
pub mod transform;

pub use anchor::Anchor;
pub use document::{
    COLLECTION_SCHEMA_VERSION, Command, CommandError, DEFAULT_HISTORY_LIMIT, Document, LoadError,
    Outcome,
};
pub use drawing::{Compat, DRAWING_SCHEMA_VERSION, Drawing, Object, ObjectId, OpaqueObject};
pub use geom::{Point, Rect};
pub use geometry::{Context, Handle, HandleKind, Hit, Primitive, Tolerance};
pub use import::{FileFormat, ImportError, ImportReport, ImportedCollection, ImportedFile};
pub use intervals::{IntervalRange, IntervalUnit, Intervals};
pub use snap::{Magnet, snap};
pub use style::{Color, Fork, Level, LineStyle, Settings, Sizing, Style};
pub use tool::{Placement, Tool, ToolGroup};
pub use transform::{PriceAxis, PriceRounding, PriceScaleMode, TimeAxis, TransformError, Viewport};
