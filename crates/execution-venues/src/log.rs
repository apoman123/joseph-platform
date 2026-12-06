// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Warning and info lines of the adapters.
//!
//! The adapters never put secrets, signatures or signed URLs in messages;
//! the composition root may still route lines through its own redacting
//! logger with [`set_logger`].

use std::sync::OnceLock;

/// A sink of `(level, message)` lines.
pub type LogFn = fn(&str, &str);

/// The installed sink.
static LOGGER: OnceLock<LogFn> = OnceLock::new();

/// Installs `sink` for every later line; only the first call wins.
pub fn set_logger(sink: LogFn) {
    let _ = LOGGER.set(sink);
}

/// Writes `message` at `level` (`INFO`, `WARNING`) to the installed sink,
/// or to standard error.
pub fn log(level: &str, message: &str) {
    match LOGGER.get() {
        Some(sink) => sink(level, message),
        None => eprintln!("{level} joseph_execution_venues: {message}"),
    }
}

/// Writes `message` at `WARNING`.
pub fn warn(message: &str) {
    log("WARNING", message);
}

/// Writes `message` at `INFO`.
pub fn info(message: &str) {
    log("INFO", message);
}
