// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Log sink of the broker adapters.
//!
//! The adapters log broker messages (with account numbers already masked)
//! through one replaceable sink: the Execution service installs its
//! redacting logger, tests install a recorder. Without a sink lines go to
//! standard error.

use std::sync::{Arc, RwLock};

/// A log sink: `(level, message)`.
pub type LogSink = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// The installed sink.
static SINK: RwLock<Option<LogSink>> = RwLock::new(None);

/// Installs `sink` for every later log line of the broker adapters.
pub fn set_sink(sink: LogSink) {
    let mut slot = SINK
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *slot = Some(sink);
}

/// Logs `message` at `level` (`INFO`, `WARNING`, ...).
pub fn log(level: &str, message: &str) {
    let sink = SINK
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    match sink {
        Some(sink) => sink(level, message),
        None => eprintln!("{level} joseph_execution_brokers: {message}"),
    }
}
