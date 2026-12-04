// SPDX-License-Identifier: AGPL-3.0-only
//! Writes the Terminal's keymap contract (see `default_keymap_json`).
//!
//! With no argument it prints the JSON; with a path it writes the file. From
//! the repository root, refresh the checked-in copy with
//! `cargo run -p joseph-terminal-keymap --bin export-keymap --
//! joseph-terminal/packages/contracts/keymap/default-keymap.json`.

use joseph_terminal_keymap::default_keymap_json;
use std::process::ExitCode;

/// Prints the contract, or writes it to the path given as the first argument.
fn main() -> ExitCode {
    let json = default_keymap_json();
    match std::env::args_os().nth(1) {
        None => {
            print!("{json}");
            ExitCode::SUCCESS
        }
        Some(path) => match std::fs::write(&path, json) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("cannot write {}: {error}", path.to_string_lossy());
                ExitCode::FAILURE
            }
        },
    }
}
