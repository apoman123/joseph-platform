// SPDX-License-Identifier: AGPL-3.0-only
//! `joseph-desktop`: the Joseph Terminal desktop app (feature `gui`).

// Release builds on Windows are GUI programs without a console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

/// Starts the desktop app and exits nonzero when it cannot start.
fn main() -> std::process::ExitCode {
    match joseph_terminal_desktop::app::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("joseph-desktop: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
