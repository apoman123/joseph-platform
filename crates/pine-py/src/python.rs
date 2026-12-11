// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! PyO3 glue of the `joseph_pine` extension module: four functions over
//! JSON text. `compile` and `run` detach from the interpreter while the
//! engine works, so other Python threads keep running.

use pyo3::prelude::*;

/// Compiles Pine source from a JSON compile request and returns the JSON
/// report.
#[pyfunction]
fn compile(py: Python<'_>, request: String) -> String {
    py.detach(move || crate::compile(&request))
}

/// Runs a Pine script on a JSON run bundle and returns the JSON outcome.
#[pyfunction]
fn run(py: Python<'_>, request: String) -> String {
    py.detach(move || crate::run(&request))
}

/// Returns the JSON array of library paths a source imports.
#[pyfunction]
fn imports(source: &str) -> String {
    crate::imports(source)
}

/// Returns the tenant script id of an unpinned import path, or None.
#[pyfunction]
fn library_script_id(path: &str) -> Option<String> {
    crate::library_script_id(path)
}

/// The `joseph_pine` module.
#[pymodule]
#[pyo3(name = "joseph_pine")]
fn joseph_pine_module(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add("__version__", env!("CARGO_PKG_VERSION"))?;
    module.add_function(wrap_pyfunction!(compile, module)?)?;
    module.add_function(wrap_pyfunction!(run, module)?)?;
    module.add_function(wrap_pyfunction!(imports, module)?)?;
    module.add_function(wrap_pyfunction!(library_script_id, module)?)?;
    Ok(())
}
