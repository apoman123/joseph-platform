// SPDX-License-Identifier: MIT
//! The versioned migrations of the Market database.
//!
//! The SQL files are shared with the Python Market service, which reads
//! them as package data from
//! `joseph-market-engine/src/joseph/platform/migrations/<dialect>/`; this
//! crate embeds the same files, so both runtimes apply the same versions,
//! statements and checksums. Version 1 is the schema both services created
//! before versioning: the tables of the Python adapters plus the Rust
//! candle cache and instrument catalog. To add a migration, add the two
//! files and one entry below (docs/DATABASE_MIGRATIONS.md).

use joseph_schema_migrations::{Catalog, Migration};

/// Every Market migration, oldest first.
const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "baseline",
        sqlite: include_str!(
            "../../../joseph-market-engine/src/joseph/platform/migrations/sqlite/0001_baseline.sql"
        ),
        postgres: include_str!(
            "../../../joseph-market-engine/src/joseph/platform/migrations/postgresql/0001_baseline.sql"
        ),
    },
    Migration {
        version: 2,
        name: "alert_job_frequencies",
        sqlite: include_str!(
            "../../../joseph-market-engine/src/joseph/platform/migrations/sqlite/0002_alert_job_frequencies.sql"
        ),
        postgres: include_str!(
            "../../../joseph-market-engine/src/joseph/platform/migrations/postgresql/0002_alert_job_frequencies.sql"
        ),
    },
    Migration {
        version: 3,
        name: "terminal_workspaces",
        sqlite: include_str!(
            "../../../joseph-market-engine/src/joseph/platform/migrations/sqlite/0003_terminal_workspaces.sql"
        ),
        postgres: include_str!(
            "../../../joseph-market-engine/src/joseph/platform/migrations/postgresql/0003_terminal_workspaces.sql"
        ),
    },
    Migration {
        version: 4,
        name: "script_language",
        sqlite: include_str!(
            "../../../joseph-market-engine/src/joseph/platform/migrations/sqlite/0004_script_language.sql"
        ),
        postgres: include_str!(
            "../../../joseph-market-engine/src/joseph/platform/migrations/postgresql/0004_script_language.sql"
        ),
    },
    Migration {
        version: 5,
        name: "watchlists",
        sqlite: include_str!(
            "../../../joseph-market-engine/src/joseph/platform/migrations/sqlite/0005_watchlists.sql"
        ),
        postgres: include_str!(
            "../../../joseph-market-engine/src/joseph/platform/migrations/postgresql/0005_watchlists.sql"
        ),
    },
    Migration {
        version: 6,
        name: "screener_setups",
        sqlite: include_str!(
            "../../../joseph-market-engine/src/joseph/platform/migrations/sqlite/0006_screener_setups.sql"
        ),
        postgres: include_str!(
            "../../../joseph-market-engine/src/joseph/platform/migrations/postgresql/0006_screener_setups.sql"
        ),
    },
    Migration {
        version: 7,
        name: "backtest_runs",
        sqlite: include_str!(
            "../../../joseph-market-engine/src/joseph/platform/migrations/sqlite/0007_backtest_runs.sql"
        ),
        postgres: include_str!(
            "../../../joseph-market-engine/src/joseph/platform/migrations/postgresql/0007_backtest_runs.sql"
        ),
    },
    Migration {
        version: 8,
        name: "multi_backtest_runs",
        sqlite: include_str!(
            "../../../joseph-market-engine/src/joseph/platform/migrations/sqlite/0008_multi_backtest_runs.sql"
        ),
        postgres: include_str!(
            "../../../joseph-market-engine/src/joseph/platform/migrations/postgresql/0008_multi_backtest_runs.sql"
        ),
    },
    Migration {
        version: 9,
        name: "user_instrument_groups",
        sqlite: include_str!(
            "../../../joseph-market-engine/src/joseph/platform/migrations/sqlite/0009_user_instrument_groups.sql"
        ),
        postgres: include_str!(
            "../../../joseph-market-engine/src/joseph/platform/migrations/postgresql/0009_user_instrument_groups.sql"
        ),
    },
];

/// The Market database's migration catalog.
pub const CATALOG: Catalog = Catalog {
    component: "market",
    migrations: MIGRATIONS,
};

#[cfg(test)]
mod tests {
    use super::*;
    use joseph_schema_migrations::Dialect;

    /// Checks that the catalog lists exactly the files of both dialect
    /// directories, so a new file cannot be forgotten here.
    #[test]
    fn lists_every_migration_file() {
        CATALOG.validate().unwrap();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../joseph-market-engine/src/joseph/platform/migrations");
        let expected: Vec<String> = MIGRATIONS.iter().map(Migration::file_name).collect();
        for dialect in [Dialect::Sqlite, Dialect::Postgres] {
            let mut files: Vec<String> = std::fs::read_dir(root.join(dialect.directory()))
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            files.sort();
            assert_eq!(files, expected, "{}", dialect.directory());
        }
    }
}
