// SPDX-License-Identifier: MIT
//! The versioned migrations of the Execution database.
//!
//! The SQL files are shared with the Python Execution service, which reads
//! them as package data from
//! `joseph-execution-engine/src/joseph_execution/adapters/persistence/migrations/<dialect>/`;
//! this crate embeds the same files, so both runtimes apply the same
//! versions, statements and checksums. Version 1 is the schema both
//! services created before versioning, including the triggers that keep
//! `audit_events` append-only. To add a migration, add the two files and
//! one entry below (docs/DATABASE_MIGRATIONS.md).

use joseph_schema_migrations::{Catalog, Migration};

/// Every Execution migration, oldest first.
const MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    name: "baseline",
    sqlite: include_str!(
        "../../../../joseph-execution-engine/src/joseph_execution/adapters/persistence/migrations/sqlite/0001_baseline.sql"
    ),
    postgres: include_str!(
        "../../../../joseph-execution-engine/src/joseph_execution/adapters/persistence/migrations/postgresql/0001_baseline.sql"
    ),
}];

/// The Execution database's migration catalog.
pub const CATALOG: Catalog = Catalog {
    component: "execution",
    migrations: MIGRATIONS,
};

#[cfg(test)]
mod tests {
    use super::*;
    use joseph_schema_migrations::{Dialect, baseline_tables};

    /// Checks that the catalog lists exactly the files of both dialect
    /// directories, so a new file cannot be forgotten here.
    #[test]
    fn lists_every_migration_file() {
        CATALOG.validate().unwrap();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(
            "../../joseph-execution-engine/src/joseph_execution/adapters/persistence/migrations",
        );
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

    /// Checks that the baseline creates exactly the tables the repositories
    /// use, on both dialects.
    #[test]
    fn baseline_creates_every_table() {
        for dialect in [Dialect::Sqlite, Dialect::Postgres] {
            let mut tables: Vec<String> = baseline_tables(MIGRATIONS[0].sql(dialect))
                .unwrap()
                .into_iter()
                .map(|(name, _)| name)
                .collect();
            tables.sort();
            assert_eq!(tables, super::super::TABLES, "{}", dialect.directory());
        }
    }
}
