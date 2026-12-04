// SPDX-License-Identifier: AGPL-3.0-only
//! Python bindings that expose the Rust built-in indicators to joseph_script.
//!
//! The `joseph_indicators` extension module lists the
//! [`joseph_indicators::registry`] with plain-dict specs, validates inputs,
//! runs [`joseph_indicators::run_batch`] over plain sequences of bars, and
//! wraps a [`joseph_indicators::Study`] in a streaming handle whose
//! checkpoints serve provisional bars.
//!
//! The conversions in [`describe`] and [`convert`] are plain Rust and are
//! tested without Python. The PyO3 glue is behind the `python` feature, which
//! maturin enables together with `extension-module`, so `cargo test
//! --workspace` needs neither an interpreter nor libpython.

pub mod convert;
pub mod describe;
#[cfg(feature = "python")]
mod python;
