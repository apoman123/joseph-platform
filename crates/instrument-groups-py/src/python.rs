// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! PyO3 glue of the `joseph_instrument_groups_py` extension module: the
//! group-resolution contract over JSON text. The computation detaches from
//! the interpreter while it works, so the Python service can run it on a
//! thread pool (crates/pine-py pattern).

use pyo3::prelude::*;

/// Resolves one group request JSON; returns the resolution JSON (or
/// `{"error": …}` for a malformed request or missing runtime data).
#[pyfunction]
fn resolve_group(py: Python<'_>, json: String) -> String {
    py.detach(move || crate::resolve_group(&json))
}

/// Returns every preset group definition as one JSON array.
#[pyfunction]
fn presets(py: Python<'_>) -> String {
    py.detach(crate::presets)
}

/// Returns the bindings' crate version.
#[pyfunction]
fn version() -> String {
    crate::version()
}

/// The `joseph_instrument_groups_py` module.
#[pymodule]
#[pyo3(name = "joseph_instrument_groups_py")]
fn joseph_instrument_groups_py_module(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add("__version__", env!("CARGO_PKG_VERSION"))?;
    module.add_function(wrap_pyfunction!(resolve_group, module)?)?;
    module.add_function(wrap_pyfunction!(presets, module)?)?;
    module.add_function(wrap_pyfunction!(version, module)?)?;
    Ok(())
}
