// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! PyO3 glue of the `joseph_backtest_analytics` extension module: the
//! metrics-bundle contract over JSON text. The computation detaches from the
//! interpreter while it works, so the Python service can run it on a thread
//! pool (crates/pine-py pattern).

use pyo3::prelude::*;

/// Computes the metrics bundle for a JSON request; returns the contract
/// JSON (or `{"error": …}` for a malformed request).
#[pyfunction]
fn metrics_bundle(py: Python<'_>, request: String) -> String {
    py.detach(move || crate::metrics_bundle(&request))
}

/// Returns the bindings' crate version.
#[pyfunction]
fn version() -> String {
    crate::version()
}

/// The `joseph_backtest_analytics` module.
#[pymodule]
#[pyo3(name = "joseph_backtest_analytics")]
fn joseph_backtest_analytics_module(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add("__version__", env!("CARGO_PKG_VERSION"))?;
    module.add_function(wrap_pyfunction!(metrics_bundle, module)?)?;
    module.add_function(wrap_pyfunction!(version, module)?)?;
    Ok(())
}
