// SPDX-License-Identifier: AGPL-3.0-only
//! Built-in technical indicators computed bar by bar.
//!
//! Each built-in pairs a declarative [`Spec`] (inputs, plots, levels and
//! fills) with a factory for a streaming [`Study`]. The same study serves
//! batch, incremental and provisional evaluation: callers feed closed bars in
//! order and take a [`Study::checkpoint`] before applying a still-forming bar,
//! so that bar can be recomputed from the checkpoint as it updates.
//!
//! Values follow the conventions of widely used charting platforms: `f64`
//! analysis values, `NaN` for a missing value, and window functions that stay
//! missing until their window is full. Registry IDs and default inputs match
//! the pinned OpenTern v0.3.15 registry, which the migration uses as its
//! acceptance list.

mod bar;
mod families;
mod params;
pub mod spec;
mod study;
pub mod ta;

pub use bar::{Bar, PriceSource};
pub use params::{IndicatorError, Params, Value};
pub use spec::{
    Category, FillSpec, Format, InputKind, InputSpec, LevelSpec, LineStyle, Placement, PlotOffset,
    PlotSpec, PlotStyle, Rgba, Spec, palette,
};
pub use study::{
    Builtin, Context, Drawing, Output, ProfileRow, Step, Study, align, run_batch, run_batch_aligned,
};

use std::sync::OnceLock;

/// Returns every built-in indicator, sorted by display name.
pub fn registry() -> &'static [Builtin] {
    static REGISTRY: OnceLock<Vec<Builtin>> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let mut builtins = families::all();
        builtins.sort_by_key(|builtin| builtin.spec.name.to_lowercase());
        builtins
    })
}

/// Returns the built-in registered under `id`, if any.
pub fn by_id(id: &str) -> Option<&'static Builtin> {
    registry().iter().find(|builtin| builtin.spec.id == id)
}
