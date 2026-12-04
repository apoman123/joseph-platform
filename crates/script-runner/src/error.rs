// SPDX-License-Identifier: AGPL-3.0-only
//! Typed, actionable failures of loading and running guest scripts.

use joseph_script_sdk::{ErrorKind, Role};
use std::time::Duration;

/// Why a guest module could not be loaded or a job could not finish.
///
/// Each message names the limit or rule involved and what to change; none
/// exposes host paths or internals beyond the guest's own messages.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    /// The job names a language this runner does not execute.
    #[error(
        "this runner executes Rust (Wasm) scripts; route `{language}` jobs to the {language} runner"
    )]
    UnsupportedLanguage {
        /// Language named by the job.
        language: &'static str,
    },
    /// The job or module uses an ABI version this runner does not speak.
    #[error(
        "{subject} uses script ABI {found}, but this runner speaks ABI {expected}; rebuild the script with a matching joseph-script-sdk"
    )]
    AbiMismatch {
        /// What carries the wrong version: "the job" or "the module".
        subject: &'static str,
        /// The supported ABI version.
        expected: u32,
        /// The version found.
        found: u32,
    },
    /// The job is pinned to a different SDK build than the module.
    #[error(
        "the job expects joseph-script-sdk {job}, but the module was built with {module}; run the version the job pins or create a new script version"
    )]
    SdkMismatch {
        /// SDK version recorded in the job.
        job: String,
        /// SDK version recorded in the module.
        module: String,
    },
    /// The job runs a different role than the module implements.
    #[error("the job runs a {job} but the module implements a {module}")]
    RoleMismatch {
        /// Role requested by the job.
        job: Role,
        /// Role exported by the module.
        module: Role,
    },
    /// The module bytes exceed the size limit.
    #[error(
        "the module is {size} bytes, above the {limit}-byte limit; build with --release and strip debug info"
    )]
    ModuleTooLarge {
        /// Module size in bytes.
        size: usize,
        /// Size limit in bytes.
        limit: usize,
    },
    /// The bytes are not a valid Wasm module.
    #[error("the module is not valid WebAssembly: {0}")]
    InvalidModule(String),
    /// The module imports a host function; guests get none.
    #[error(
        "the module imports `{module}::{name}`, but scripts get no host imports (no WASI, wasm-bindgen or JavaScript); remove the dependency that needs it"
    )]
    ForbiddenImport {
        /// Import module name.
        module: String,
        /// Imported item name.
        name: String,
    },
    /// The module lacks an export the ABI requires.
    #[error(
        "the module has no `{0}` export of the expected type; export the script with joseph_script_sdk::export_script!"
    )]
    MissingExport(&'static str),
    /// The serialized job exceeds the input limit.
    #[error("the job is {size} bytes, above the {limit}-byte input limit; request fewer bars")]
    InputTooLarge {
        /// Job size in bytes.
        size: usize,
        /// Input limit in bytes.
        limit: usize,
    },
    /// The guest used up its instruction budget.
    #[error(
        "the script used its CPU budget of {fuel} fuel units; look for unbounded loops or quadratic work per bar"
    )]
    FuelExhausted {
        /// The fuel budget.
        fuel: u64,
    },
    /// The guest ran past its wall-clock limit.
    #[error("the script exceeded its {:.1} s wall-clock limit", limit.as_secs_f64())]
    Timeout {
        /// The wall-clock limit.
        limit: Duration,
    },
    /// The guest tried to grow its memory past the limit.
    #[error(
        "the script exceeded its {limit}-byte memory limit; keep less history or state per bar"
    )]
    MemoryLimit {
        /// The memory limit in bytes.
        limit: usize,
    },
    /// The guest's reply exceeds the output limit.
    #[error(
        "the script produced {size} bytes of output, above the {limit}-byte limit; plot fewer series or drop old alerts"
    )]
    OutputLimit {
        /// Reply size in bytes.
        size: usize,
        /// Output limit in bytes.
        limit: usize,
    },
    /// The guest panicked.
    #[error("the script panicked: {0}")]
    GuestPanic(String),
    /// The guest trapped for another reason, such as a stack overflow.
    #[error("the script trapped: {0}")]
    GuestTrap(String),
    /// The guest reported a failure through the ABI.
    #[error("{message}")]
    Script {
        /// Failure category.
        kind: ErrorKind,
        /// Message for the script author.
        message: String,
    },
    /// The guest replied with something other than an ABI document.
    #[error("the script replied with a malformed document: {0}")]
    MalformedOutput(String),
    /// The Wasm engine failed outside the guest's control.
    #[error("the script engine failed: {0}")]
    Engine(String),
}

impl RunError {
    /// Returns whether the failure is a resource limit (CPU, time, memory,
    /// input or output size) rather than a script or setup problem.
    pub fn is_limit(&self) -> bool {
        matches!(
            self,
            Self::FuelExhausted { .. }
                | Self::Timeout { .. }
                | Self::MemoryLimit { .. }
                | Self::InputTooLarge { .. }
                | Self::OutputLimit { .. }
                | Self::ModuleTooLarge { .. }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that limit errors are classified and name the limit.
    #[test]
    fn limit_errors_are_classified_and_actionable() {
        let timeout = RunError::Timeout {
            limit: Duration::from_millis(1_500),
        };
        assert!(timeout.is_limit());
        assert_eq!(
            timeout.to_string(),
            "the script exceeded its 1.5 s wall-clock limit"
        );
        assert!(!RunError::GuestPanic("x".into()).is_limit());
        assert!(
            RunError::ForbiddenImport {
                module: "wasi_snapshot_preview1".into(),
                name: "fd_write".into(),
            }
            .to_string()
            .contains("no WASI")
        );
    }
}
