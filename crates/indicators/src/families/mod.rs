// SPDX-License-Identifier: AGPL-3.0-only
//! Built-in families, grouped as in the OpenTern v0.3.15 registry.
//!
//! Each family module exposes `builtins()`. A module owns its specs, its
//! study types and any helper that only it uses; shared primitives belong in
//! [`crate::ta`].

mod bands;
mod charted;
mod cross;
mod drawn;
mod ma;
mod osc;
mod trend;
mod volume;
mod wave2;

#[cfg(test)]
pub(crate) mod testing;

use crate::study::Builtin;

/// Returns the built-ins of every family, unsorted.
pub(crate) fn all() -> Vec<Builtin> {
    [
        ma::builtins(),
        bands::builtins(),
        trend::builtins(),
        osc::builtins(),
        volume::builtins(),
        wave2::builtins(),
        drawn::builtins(),
        charted::builtins(),
        cross::builtins(),
    ]
    .into_iter()
    .flatten()
    .collect()
}
