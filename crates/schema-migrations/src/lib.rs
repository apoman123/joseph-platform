// SPDX-License-Identifier: MIT
//! Versioned schema migrations of the Market and Execution databases.
//!
//! Both databases are shared by a Python and a Rust service, so both
//! runtimes apply the same ordered SQL files and keep the same ledger. The
//! files live in the Python packages
//! (`joseph-market-engine/src/joseph/platform/migrations/` and
//! `joseph-execution-engine/src/joseph_execution/adapters/persistence/migrations/`),
//! one directory per dialect, named `NNNN_name.sql`; the Rust crates embed
//! them with `include_str!` and the Python modules read them as package
//! data. `joseph.platform.schema_migrations` (and its copy in the Execution
//! package) is the Python twin of this crate and follows the same rules:
//!
//! * The ledger is the table `joseph_schema_migrations`: one row per
//!   applied version with the file's SHA-256 checksum, the runtime that
//!   applied it and whether it was applied or stamped.
//! * Version 1 is the baseline: the schema before versioning, every
//!   statement guarded with `IF NOT EXISTS`. A database without a ledger
//!   whose known tables have the baseline's columns is adopted: the
//!   baseline fills in missing tables and the version is recorded as
//!   `stamped`. Existing tables are never dropped or recreated.
//! * A database at a version newer than the newest file, or whose applied
//!   migration has another checksum than the file, is refused.
//! * Each migration runs in its own transaction, which first takes the
//!   migration lock: `BEGIN IMMEDIATE` on SQLite, a transaction-scoped
//!   advisory lock ([`LOCK_CLASS`] and the current schema) on PostgreSQL.
//!   Two services starting together therefore apply each migration once.
//!
//! [`schema_dump`] describes a schema in a runtime-neutral text form, so
//! tests can prove that databases migrated by either runtime are equal;
//! the `testing` feature adds the cross-runtime checks both services' test
//! suites run.

mod dump;
mod runner;
#[cfg(feature = "testing")]
pub mod testing;
mod text;

pub use dump::schema_dump;
pub use runner::{Outcome, migrate};
pub use text::{baseline_tables, checksum, split_statements};

/// Name of the ledger table.
pub const LEDGER_TABLE: &str = "joseph_schema_migrations";

/// First key of the PostgreSQL migration lock (`"JOSM"` in ASCII). The
/// Execution writer lock uses `"JOSE"`, so the two never collide.
pub const LOCK_CLASS: i32 = 1_246_712_653;

/// SQL dialect of a database.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Dialect {
    /// SQLite, in memory or in a file.
    Sqlite,
    /// A PostgreSQL server.
    Postgres,
}

impl Dialect {
    /// Returns the directory name of the dialect's migration files.
    pub fn directory(self) -> &'static str {
        match self {
            Self::Sqlite => "sqlite",
            Self::Postgres => "postgresql",
        }
    }
}

/// One migration: its version, name and SQL for each dialect.
#[derive(Clone, Copy, Debug)]
pub struct Migration {
    /// Version number; versions run from 1 without gaps.
    pub version: u32,
    /// Name from the file name (`0002_add_column.sql` is `add_column`).
    pub name: &'static str,
    /// SQL of `sqlite/NNNN_name.sql`.
    pub sqlite: &'static str,
    /// SQL of `postgresql/NNNN_name.sql`.
    pub postgres: &'static str,
}

impl Migration {
    /// Returns the SQL of the migration for `dialect`.
    pub fn sql(&self, dialect: Dialect) -> &'static str {
        match dialect {
            Dialect::Sqlite => self.sqlite,
            Dialect::Postgres => self.postgres,
        }
    }

    /// Returns the file name of the migration (`NNNN_name.sql`).
    pub fn file_name(&self) -> String {
        format!("{:04}_{}.sql", self.version, self.name)
    }
}

/// The ordered migrations of one database.
#[derive(Clone, Copy, Debug)]
pub struct Catalog {
    /// Database the migrations belong to (`market` or `execution`), stored
    /// in every ledger row.
    pub component: &'static str,
    /// Migrations, version 1 (the baseline) first.
    pub migrations: &'static [Migration],
}

impl Catalog {
    /// Returns the newest version of the catalog.
    pub fn latest(&self) -> u32 {
        self.migrations.last().map_or(0, |m| m.version)
    }

    /// Returns the migration with `version`, if the catalog has it.
    pub fn get(&self, version: u32) -> Option<&Migration> {
        self.migrations.iter().find(|m| m.version == version)
    }

    /// Returns the catalog limited to versions up to `version`, for tests
    /// that build a database at an older version.
    pub fn up_to(&self, version: u32) -> Self {
        let end = self
            .migrations
            .iter()
            .take_while(|m| m.version <= version)
            .count();
        Self {
            component: self.component,
            migrations: &self.migrations[..end],
        }
    }

    /// Checks that the versions run from 1 without gaps, that names are
    /// lowercase words joined by `_`, and that every file splits into
    /// statements.
    ///
    /// # Errors
    ///
    /// [`MigrationError::Invalid`] naming the first problem.
    pub fn validate(&self) -> Result<(), MigrationError> {
        for (index, migration) in self.migrations.iter().enumerate() {
            let expected = u32::try_from(index + 1).unwrap_or(u32::MAX);
            if migration.version != expected {
                return Err(MigrationError::Invalid(format!(
                    "{} migration {} should be version {expected}",
                    self.component, migration.version
                )));
            }
            let valid_name = !migration.name.is_empty()
                && migration
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
            if !valid_name {
                return Err(MigrationError::Invalid(format!(
                    "migration name {:?} is not lowercase words joined by _",
                    migration.name
                )));
            }
            for dialect in [Dialect::Sqlite, Dialect::Postgres] {
                split_statements(migration.sql(dialect)).map_err(|err| {
                    MigrationError::Invalid(format!(
                        "{}/{}: {err}",
                        dialect.directory(),
                        migration.file_name()
                    ))
                })?;
            }
        }
        if self.migrations.is_empty() {
            return Err(MigrationError::Invalid(format!(
                "the {} catalog has no baseline",
                self.component
            )));
        }
        Ok(())
    }
}

/// Failure to bring a database to the schema of this release.
///
/// The messages match the Python services' word for word.
#[derive(Debug, thiserror::Error)]
pub enum MigrationError {
    /// The database rejected a statement or the connection failed. The
    /// message never contains the URL or credentials.
    #[error("schema migration database error: {0}")]
    Database(String),
    /// The database was migrated by a newer release.
    #[error(
        "the {component} database is at schema version {found}, newer than version {supported}, \
         the newest this release knows; start the release that migrated it, or restore the \
         backup taken before that upgrade (docs/OPERATIONS.md, \"Database migrations\")"
    )]
    NewerSchema {
        /// Database (`market` or `execution`).
        component: String,
        /// Version recorded in the ledger.
        found: u32,
        /// Newest version of this release.
        supported: u32,
    },
    /// An applied migration differs from this release's file.
    #[error(
        "{component} migration {version} ({name}) was applied with checksum {stored}, but this \
         release's file has checksum {expected}; applied migrations must never change \
         (docs/DATABASE_MIGRATIONS.md)"
    )]
    ChecksumMismatch {
        /// Database (`market` or `execution`).
        component: String,
        /// Version of the migration.
        version: u32,
        /// Name of the migration.
        name: String,
        /// Checksum in the ledger.
        stored: String,
        /// Checksum of this release's file.
        expected: String,
    },
    /// A database without a ledger whose tables differ from the baseline.
    #[error(
        "the {component} database has no schema version and its table {table} does not match \
         the baseline (missing columns {missing:?}, unexpected columns {unexpected:?}); it was \
         not created by a release this one can adopt"
    )]
    NotBaseline {
        /// Database (`market` or `execution`).
        component: String,
        /// First table that differs.
        table: String,
        /// Baseline columns the table lacks.
        missing: Vec<String>,
        /// Columns the baseline does not have.
        unexpected: Vec<String>,
    },
    /// The ledger belongs to another database.
    #[error(
        "this database holds the {found} schema, not the {component} schema; check the database \
         URL"
    )]
    WrongDatabase {
        /// Database this service expected.
        component: String,
        /// Component found in the ledger.
        found: String,
    },
    /// The ledger skips a version.
    #[error("the {component} schema ledger is incomplete: version {missing} is missing")]
    Gap {
        /// Database (`market` or `execution`).
        component: String,
        /// First missing version.
        missing: u32,
    },
    /// A statement of a migration failed; the migration was rolled back.
    #[error("{component} migration {version} ({name}) failed and was rolled back: {message}")]
    Failed {
        /// Database (`market` or `execution`).
        component: String,
        /// Version of the migration.
        version: u32,
        /// Name of the migration.
        name: String,
        /// The database's message, without connection details.
        message: String,
    },
    /// A migration file or catalog breaks the rules.
    #[error("invalid schema migration: {0}")]
    Invalid(String),
}

impl From<sqlx::Error> for MigrationError {
    /// Wraps `err` without its connection details, which may hold secrets.
    fn from(err: sqlx::Error) -> Self {
        let class = match &err {
            sqlx::Error::Database(db) => {
                return Self::Database(format!(
                    "{} (code {})",
                    db.message(),
                    db.code().as_deref().unwrap_or("unknown")
                ));
            }
            sqlx::Error::Configuration(_) => "configuration",
            sqlx::Error::Io(_) => "I/O",
            sqlx::Error::Tls(_) => "TLS",
            sqlx::Error::Protocol(_) => "protocol",
            sqlx::Error::RowNotFound => "row not found",
            sqlx::Error::ColumnDecode { .. } | sqlx::Error::Decode(_) => "decode",
            sqlx::Error::PoolTimedOut => "pool timed out",
            sqlx::Error::PoolClosed => "pool closed",
            _ => "driver",
        };
        Self::Database(class.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Baseline SQL of the test catalog.
    const BASE: &str = "CREATE TABLE IF NOT EXISTS t (\n\tid INTEGER NOT NULL\n);\n";

    /// Two-migration catalog used by the checks below.
    const MIGRATIONS: &[Migration] = &[
        Migration {
            version: 1,
            name: "baseline",
            sqlite: BASE,
            postgres: BASE,
        },
        Migration {
            version: 2,
            name: "add_note",
            sqlite: "ALTER TABLE t ADD COLUMN note TEXT;",
            postgres: "ALTER TABLE t ADD COLUMN note TEXT;",
        },
    ];

    /// Checks the catalog accessors and validation.
    #[test]
    fn validates_and_limits_a_catalog() {
        let catalog = Catalog {
            component: "test",
            migrations: MIGRATIONS,
        };
        catalog.validate().unwrap();
        assert_eq!(catalog.latest(), 2);
        assert_eq!(catalog.up_to(1).latest(), 1);
        assert_eq!(catalog.up_to(0).latest(), 0);
        assert_eq!(catalog.get(2).unwrap().file_name(), "0002_add_note.sql");
        assert!(catalog.up_to(0).validate().is_err());
        let gap = Catalog {
            component: "test",
            migrations: &MIGRATIONS[1..],
        };
        assert!(matches!(gap.validate(), Err(MigrationError::Invalid(_))));
        assert_eq!(Dialect::Postgres.directory(), "postgresql");
    }
}
