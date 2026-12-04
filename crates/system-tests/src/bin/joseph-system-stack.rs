// SPDX-License-Identifier: AGPL-3.0-only
//! Starts the system-test topology and keeps it running until stdin closes.
//!
//! `cargo run -p joseph-system-tests --bin joseph-system-stack -- [clocked]
//! [clocked-queue] [live]` starts the market and execution engines (and the
//! named extra execution engines) exactly as the test harness does, prints
//! `export` lines for the URL-mode variables and waits. Press Enter (or
//! close stdin) to stop everything; on Ctrl-C the per-engine watchdogs stop
//! the engines. Paste the printed lines into another shell to run the tests
//! against this stack without paying the startup cost on every run.

use std::io::{self, BufRead, Write};
use std::process::ExitCode;

use joseph_system_tests::config::{self, EXECUTION_URL, MARKET_URL, Target};
use joseph_system_tests::stack::{Extra, Stack};

/// Parses the extra engine names in `args`.
fn extras(args: impl Iterator<Item = String>) -> Result<Vec<Extra>, String> {
    args.map(|arg| match arg.as_str() {
        "clocked" => Ok(Extra::Clocked),
        "clocked-queue" => Ok(Extra::ClockedQueue),
        "live" => Ok(Extra::Live),
        other => Err(format!(
            "unknown extra engine {other:?} (expected clocked, clocked-queue or live)"
        )),
    })
    .collect()
}

/// Starts the stack, prints its URLs and waits for stdin to close.
fn main() -> ExitCode {
    let extras = match extras(std::env::args().skip(1)) {
        Ok(extras) => extras,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(2);
        }
    };
    let target = match config::target_from_env() {
        Ok(Target::Spawn(spawn)) => Target::Spawn(spawn),
        Ok(Target::External(_)) => {
            eprintln!("unset {MARKET_URL} and {EXECUTION_URL}: this binary starts its own stack");
            return ExitCode::from(2);
        }
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(2);
        }
    };
    let stack = match Stack::start(target) {
        Ok(stack) => stack,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };
    let mut lines = vec![
        format!("export {MARKET_URL}={}", stack.market_url()),
        format!("export {EXECUTION_URL}={}", stack.execution_url()),
    ];
    for extra in extras {
        match stack.extra(extra) {
            Ok(Some(url)) => lines.push(format!("export {}={url}", extra.url_variable())),
            Ok(None) => {}
            Err(err) => {
                eprintln!("{}: {err}", extra.name());
                return ExitCode::FAILURE;
            }
        }
    }
    let mut stdout = io::stdout().lock();
    for line in &lines {
        let _ = writeln!(stdout, "{line}");
    }
    for (name, log) in stack.logs() {
        let _ = writeln!(stdout, "# {name} log: {}", log.display());
    }
    let _ = writeln!(stdout, "# Press Enter to stop the stack.");
    let _ = stdout.flush();
    drop(stdout);
    let mut line = String::new();
    let _ = io::stdin().lock().read_line(&mut line);
    stack.shutdown();
    ExitCode::SUCCESS
}
