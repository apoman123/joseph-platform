// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Python bindings that run Joseph's Pine Script engine in the Python
//! Market service.
//!
//! The `joseph_pine` extension module exposes `joseph-pine-host`, the code
//! the Rust Market service calls directly, so both services compile and run
//! Pine identically. Requests and replies are JSON text: the binding stays
//! thin and the Python side gets exactly the bytes the Rust service would.
//! `compile` and `run` release the GIL while the engine works, so a service
//! runs them on a thread pool.
//!
//! The functions in this module are plain Rust and are tested without
//! Python. The PyO3 glue is behind the `python` feature, which maturin
//! enables together with `extension-module`, so `cargo test --workspace`
//! needs neither an interpreter nor libpython.

#[cfg(feature = "python")]
mod python;

/// Compiles Pine source; see [`joseph_pine_host::compile`].
pub fn compile(request: &str) -> String {
    joseph_pine_host::compile_json(request)
}

/// Runs a Pine script on a bundle; see [`joseph_pine_host::run`].
pub fn run(request: &str) -> String {
    joseph_pine_host::run_json(request)
}

/// Returns the library paths a source imports, as a JSON array.
pub fn imports(source: &str) -> String {
    serde_json::Value::from(joseph_pine_host::imports(source)).to_string()
}

/// Returns the tenant script id of an unpinned import path.
pub fn library_script_id(path: &str) -> Option<String> {
    joseph_pine_host::library_script_id(path)
}

/// Tests the JSON entry points the Python module wraps.
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// Compiles, reports an error with its place, and lists imports.
    #[test]
    fn compiles_over_json() {
        let ok: Value = serde_json::from_str(&compile(
            r#"{"source": "//@version=6\nindicator(\"Close\")\nplot(close)\n", "kind": "indicator"}"#,
        ))
        .expect("json");
        assert_eq!(ok["valid"], true);
        assert_eq!(ok["declaration"]["kind"], "indicator");
        let bad: Value = serde_json::from_str(&compile(
            r#"{"source": "//@version=6\nindicator(\"x\")\nplot(close +)\n"}"#,
        ))
        .expect("json");
        assert_eq!(bad["valid"], false);
        assert_eq!(bad["diagnostics"][0]["line"], 3);
        assert_eq!(imports("import me/utils/2 as u\n"), r#"["me/utils/2"]"#);
        assert_eq!(library_script_id("me/My_Lib/1").as_deref(), Some("my-lib"));
    }
}
