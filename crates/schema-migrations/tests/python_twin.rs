// SPDX-License-Identifier: MIT
//! Keeps the Python twins of this crate in step with it: both Python
//! packages carry the same `schema_migrations.py`, and it uses this
//! crate's ledger DDL, lock keys and messages.

use std::path::{Path, PathBuf};

use joseph_schema_migrations::{LEDGER_TABLE, LOCK_CLASS, MigrationError, checksum};

/// Returns the repository root.
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Reads the repository file `relative`.
fn read(relative: &str) -> String {
    std::fs::read_to_string(root().join(relative)).unwrap()
}

/// Market copy of the Python runner.
const MARKET: &str = "joseph-market-engine/src/joseph/platform/schema_migrations.py";
/// Execution copy of the Python runner.
const EXECUTION: &str =
    "joseph-execution-engine/src/joseph_execution/adapters/persistence/schema_migrations.py";

/// Checks that the two Python copies are byte-identical.
#[test]
fn python_copies_are_identical() {
    assert_eq!(
        checksum(&read(MARKET)),
        checksum(&read(EXECUTION)),
        "copy {MARKET} to {EXECUTION} after changing it"
    );
}

/// Checks that the Python runner shares the ledger, lock and statements.
#[test]
fn python_runner_shares_the_constants() {
    let python = read(MARKET);
    // The Python source writes the tabs of the DDL as `\t`.
    let ledger = include_str!("../src/runner.rs")
        .split("pub(crate) const LEDGER_DDL: &str = \"")
        .nth(1)
        .and_then(|rest| rest.split("\";").next())
        .unwrap()
        .replace('\t', "\\t");
    assert!(python.contains(&ledger), "ledger DDL differs");
    assert!(python.contains(&format!("LEDGER_TABLE = \"{LEDGER_TABLE}\"")));
    let lock = LOCK_CLASS.to_string();
    let grouped = format!("{}_{}_{}", &lock[..1], &lock[1..4], &lock[4..7]);
    assert!(python.contains(&format!("LOCK_CLASS = {grouped}_{}", &lock[7..])));
    assert!(python.contains(&format!("pg_advisory_xact_lock({lock}, ")));
    for sql in [
        "SELECT component, CAST(version AS BIGINT), name, checksum ",
        "FROM joseph_schema_migrations ORDER BY component, version",
        "SELECT name FROM sqlite_master WHERE type = 'table'",
        "SELECT name FROM pragma_table_info(:table) ORDER BY cid",
    ] {
        assert!(python.contains(sql), "{sql}");
    }
}

/// Checks that the Python messages match the Rust ones word for word.
#[test]
fn python_messages_match() {
    let python: String = read(MARKET)
        .lines()
        .map(str::trim)
        .map(|line| line.trim_start_matches("f\"").trim_start_matches('"'))
        .map(|line| line.trim_end_matches('"'))
        .collect();
    let newer = MigrationError::NewerSchema {
        component: "{component}".into(),
        found: 0,
        supported: 0,
    }
    .to_string()
    .replace("version 0", "version {current}")
    .replace("than version {current}", "than version {catalog.latest}")
    .replace(
        "(docs/OPERATIONS.md, \"Database migrations\")",
        "({_GUIDE})",
    );
    let wrong = MigrationError::WrongDatabase {
        component: "{component}".into(),
        found: "{row[0]}".into(),
    }
    .to_string();
    let gap = MigrationError::Gap {
        component: "{component}".into(),
        missing: 0,
    }
    .to_string()
    .replace("version 0", "version {current + 1}");
    for message in [newer, wrong, gap] {
        assert!(python.contains(&message), "{message}\n");
    }
}
