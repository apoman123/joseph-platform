// SPDX-License-Identifier: AGPL-3.0-only
//! Errors of the system-test harness.

use std::io;
use std::path::PathBuf;

/// Why the harness could not prepare, start or reach the stack.
#[derive(Debug, thiserror::Error)]
pub enum HarnessError {
    /// A file or process operation failed.
    #[error("{context}: {source}")]
    Io {
        /// What the harness was doing.
        context: String,
        /// Underlying error.
        #[source]
        source: io::Error,
    },
    /// An environment variable holds an unusable value.
    #[error("invalid configuration: {0}")]
    Config(String),
    /// An engine did not answer its health check in time, or exited.
    #[error(
        "server at {url} not healthy after {elapsed_s:.1}s (exit status {exit}, \
         last error {last_error}):\n{log_tail}"
    )]
    Unhealthy {
        /// Health endpoint.
        url: String,
        /// Seconds waited.
        elapsed_s: f64,
        /// Exit status of the process, or `running`.
        exit: String,
        /// Last connection error or HTTP status.
        last_error: String,
        /// End of the server log (empty for an external stack).
        log_tail: String,
    },
    /// A contract schema file is unreadable or invalid.
    #[error("contract schema {path}: {message}")]
    Schema {
        /// Schema file or reference.
        path: PathBuf,
        /// What is wrong with it.
        message: String,
    },
    /// The HTTP client could not be built.
    #[error("HTTP client: {0}")]
    Http(#[from] reqwest::Error),
}

impl HarnessError {
    /// Returns an [`HarnessError::Io`] that describes `context`.
    pub fn io(context: impl Into<String>, source: io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }
}
