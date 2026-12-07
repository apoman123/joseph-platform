# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Versioned schema migrations, shared with the Rust services.

The Market and Execution databases are each shared by a Python and a Rust
service, so both runtimes apply the same ordered SQL files and keep the same
ledger. This module is the Python twin of the Rust crate
``crates/schema-migrations``; the Market and Execution packages carry
byte-identical copies of it (a Rust test checks that), and each package
keeps its migration files next to it as package data, one directory per
dialect (``migrations/sqlite/`` and ``migrations/postgresql/``), named
``NNNN_name.sql``. The rules are those of the crate:

* The ledger is the table ``joseph_schema_migrations``: one row per applied
  version with the file's SHA-256 checksum, the runtime that applied it
  and whether it was applied or stamped.
* Version 1 is the baseline: the schema before versioning, every statement
  guarded with ``IF NOT EXISTS``. A database without a ledger whose known
  tables have the baseline's columns is adopted: the baseline fills in
  missing tables and the version is recorded as ``stamped``. Existing
  tables are never dropped or recreated.
* A database at a version newer than the newest file, or whose applied
  migration has another checksum than the file, is refused.
* Each migration runs in its own transaction, which first takes the
  migration lock: ``BEGIN IMMEDIATE`` on SQLite, a transaction-scoped
  advisory lock (``LOCK_CLASS`` and the current schema) on PostgreSQL.
  Two services starting together therefore apply each migration once.

Statements in a file end at a line whose last non-blank character is
``;``; lines starting with ``--`` are comments.
"""

from __future__ import annotations

import contextlib
import dataclasses
import hashlib
import importlib.resources
import json
import re
import sqlite3
import time
from collections.abc import Iterator
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any

import sqlalchemy as sa

LEDGER_TABLE = "joseph_schema_migrations"
"""Name of the ledger table."""

LOCK_CLASS = 1_246_712_653
"""First key of the PostgreSQL migration lock (``"JOSM"`` in ASCII)."""

DIALECTS = ("sqlite", "postgresql")
"""Supported SQLAlchemy dialect names, also the migration directories."""

LEDGER_DDL = """CREATE TABLE IF NOT EXISTS joseph_schema_migrations (
\tcomponent VARCHAR(32) NOT NULL,
\tversion INTEGER NOT NULL,
\tname VARCHAR(128) NOT NULL,
\tchecksum VARCHAR(64) NOT NULL,
\tkind VARCHAR(16) NOT NULL,
\tapplied_at_ms BIGINT NOT NULL,
\tapplied_by VARCHAR(160) NOT NULL,
\tPRIMARY KEY (component, version)
)"""
"""DDL of the ledger, shared word for word with the Rust services."""

_LOCK_SQL = (
    "SELECT count(*) FROM (SELECT pg_advisory_xact_lock(1246712653, "
    "hashtext(coalesce(current_schema(), '')))) AS taken"
)
LEDGER_SQL = (
    "SELECT component, CAST(version AS BIGINT), name, checksum "
    "FROM joseph_schema_migrations ORDER BY component, version"
)
"""Reads ``(component, version, name, checksum)`` in version order."""
_INSERT_SQL = (
    "INSERT INTO joseph_schema_migrations "
    "(component, version, name, checksum, kind, applied_at_ms, applied_by) "
    "VALUES (:component, :version, :name, :checksum, :kind, "
    ":applied_at_ms, :applied_by)"
)
_TABLES_SQL = {
    "sqlite": "SELECT name FROM sqlite_master WHERE type = 'table'",
    "postgresql": (
        "SELECT CAST(table_name AS TEXT) FROM information_schema.tables "
        "WHERE table_schema = current_schema() "
        "AND table_type = 'BASE TABLE'"
    ),
}
_COLUMNS_SQL = {
    "sqlite": "SELECT name FROM pragma_table_info(:table) ORDER BY cid",
    "postgresql": (
        "SELECT CAST(column_name AS TEXT) FROM information_schema.columns "
        "WHERE table_schema = current_schema() AND table_name = :table "
        "ORDER BY ordinal_position"
    ),
}
_FILE_NAME = re.compile(r"^(\d{4})_([a-z0-9_]+)\.sql$")
_CONSTRAINT_WORDS = frozenset(
    {"PRIMARY", "UNIQUE", "CONSTRAINT", "FOREIGN", "CHECK"}
)
_GUIDE = 'docs/OPERATIONS.md, "Database migrations"'


class SchemaMigrationError(RuntimeError):
    """The database cannot be brought to this release's schema."""


class NewerSchemaError(SchemaMigrationError):
    """The database was migrated by a newer release."""


class ChecksumMismatchError(SchemaMigrationError):
    """An applied migration differs from this release's file."""


class NotBaselineError(SchemaMigrationError):
    """An unversioned database whose tables differ from the baseline."""


class WrongDatabaseError(SchemaMigrationError):
    """The ledger belongs to another database."""


class LedgerGapError(SchemaMigrationError):
    """The ledger skips a version."""


class MigrationFailedError(SchemaMigrationError):
    """A migration statement failed; the migration was rolled back."""


class InvalidMigrationError(SchemaMigrationError):
    """A migration file or catalog breaks the rules."""


@dataclasses.dataclass(frozen=True)
class Migration:
    """One migration: its version, name and SQL per dialect.

    Attributes:
        version: Version number; versions run from 1 without gaps.
        name: Name from the file name (``0002_add_column.sql`` is
            ``add_column``).
        sql: File text by dialect (``sqlite``, ``postgresql``).
    """

    version: int
    name: str
    sql: Mapping[str, str]

    @property
    def file_name(self) -> str:
        """The file name of the migration (``NNNN_name.sql``)."""
        return f"{self.version:04d}_{self.name}.sql"


@dataclasses.dataclass(frozen=True)
class Catalog:
    """The ordered migrations of one database.

    Attributes:
        component: Database the migrations belong to (``market`` or
            ``execution``), stored in every ledger row.
        migrations: Migrations, version 1 (the baseline) first.
    """

    component: str
    migrations: tuple[Migration, ...]

    @classmethod
    def from_package(cls, component: str, package: str) -> Catalog:
        """Reads the migration files that ship with a package.

        Args:
            component: Database name stored in the ledger.
            package: Package whose ``migrations`` directory holds one
                directory per dialect.

        Returns:
            The catalog, checked with ``validate``.

        Raises:
            InvalidMigrationError: When the dialect directories list
                different files or a file name breaks the pattern.
        """
        root = importlib.resources.files(package) / "migrations"
        found: dict[str, dict[str, str]] = {}
        for dialect in DIALECTS:
            files = {}
            for entry in (root / dialect).iterdir():
                if entry.name.endswith(".sql"):
                    files[entry.name] = entry.read_bytes().decode("utf-8")
            found[dialect] = files
        names = sorted(found[DIALECTS[0]])
        if any(sorted(found[d]) != names for d in DIALECTS):
            raise InvalidMigrationError(
                f"the {component} dialect directories list different files"
            )
        migrations = []
        for name in names:
            match = _FILE_NAME.match(name)
            if match is None:
                raise InvalidMigrationError(
                    f"migration file {name} is not named NNNN_name.sql"
                )
            migrations.append(
                Migration(
                    version=int(match.group(1)),
                    name=match.group(2),
                    sql={d: found[d][name] for d in DIALECTS},
                )
            )
        catalog = cls(component, tuple(migrations))
        catalog.validate()
        return catalog

    @property
    def latest(self) -> int:
        """The newest version of the catalog (0 when empty)."""
        return self.migrations[-1].version if self.migrations else 0

    def get(self, version: int) -> Migration | None:
        """Returns the migration with a version.

        Args:
            version: Version number.

        Returns:
            The migration, or ``None`` when the catalog lacks it.
        """
        for migration in self.migrations:
            if migration.version == version:
                return migration
        return None

    def up_to(self, version: int) -> Catalog:
        """Returns the catalog limited to versions up to ``version``.

        Tests use it to build a database at an older version.

        Args:
            version: Last version to keep.

        Returns:
            The shorter catalog.
        """
        kept = tuple(m for m in self.migrations if m.version <= version)
        return Catalog(self.component, kept)

    def validate(self) -> None:
        """Checks versions, names and that every file splits.

        Raises:
            InvalidMigrationError: Naming the first problem.
        """
        if not self.migrations:
            raise InvalidMigrationError(
                f"the {self.component} catalog has no baseline"
            )
        for index, migration in enumerate(self.migrations, start=1):
            if migration.version != index:
                raise InvalidMigrationError(
                    f"{self.component} migration {migration.version} "
                    f"should be version {index}"
                )
            if not re.fullmatch(r"[a-z0-9_]+", migration.name):
                raise InvalidMigrationError(
                    f"migration name {migration.name!r} is not lowercase "
                    "words joined by _"
                )
            for dialect in DIALECTS:
                try:
                    split_statements(migration.sql[dialect])
                except ValueError as err:
                    raise InvalidMigrationError(
                        f"{dialect}/{migration.file_name}: {err}"
                    ) from err


@dataclasses.dataclass(frozen=True)
class Outcome:
    """What ``migrate`` did.

    Attributes:
        from_version: Version before the run (0 without a ledger).
        to_version: Version after the run.
        stamped: True when an existing unversioned database was adopted
            as the baseline instead of created.
    """

    from_version: int
    to_version: int
    stamped: bool


def checksum(sql: str) -> str:
    """Returns the SHA-256 checksum of a migration file's text.

    Line endings are normalized to LF first, so a checkout with
    Windows line endings has the same checksum.

    Args:
        sql: File text.

    Returns:
        64 lowercase hex digits.
    """
    return hashlib.sha256(sql.replace("\r\n", "\n").encode()).hexdigest()


def split_statements(sql: str) -> list[str]:
    """Splits a migration file's text into statements.

    Lines whose first non-blank characters are ``--`` are dropped. A
    statement ends at a line whose last non-blank character is ``;``; a
    semicolon inside a line (a trigger or function body) does not end it.

    Args:
        sql: File text.

    Returns:
        The statements without their trailing semicolons.

    Raises:
        ValueError: When text follows the last statement without a
            semicolon.
    """
    statements: list[str] = []
    current: list[str] = []
    for line in sql.replace("\r\n", "\n").split("\n"):
        if line.lstrip().startswith("--"):
            continue
        end = line.rstrip()
        if end.endswith(";"):
            current.append(end[:-1])
            statement = "\n".join(current).strip()
            if statement:
                statements.append(statement)
            current = []
        else:
            current.append(line)
    if "\n".join(current).strip():
        raise ValueError(
            "the last statement does not end with a semicolon at the end of "
            "a line"
        )
    return statements


def baseline_tables(sql: str) -> list[tuple[str, list[str]]]:
    """Lists each ``CREATE TABLE`` of a baseline file with its columns.

    The baseline writes one column or table constraint per line; lines
    starting with ``PRIMARY``, ``UNIQUE``, ``CONSTRAINT``, ``FOREIGN`` or
    ``CHECK`` are constraints.

    Args:
        sql: Baseline file text.

    Returns:
        ``(table, columns)`` pairs in file order.

    Raises:
        ValueError: When a table has no name.
    """
    tables = []
    for statement in split_statements(sql):
        lines = statement.split("\n")
        header = lines[0].strip()
        if not header.upper().startswith("CREATE TABLE "):
            continue
        rest = header[len("CREATE TABLE ") :].lstrip()
        if rest.upper().startswith("IF NOT EXISTS "):
            rest = rest[len("IF NOT EXISTS ") :]
        name = re.split(r"[\s(]", rest.lstrip(), maxsplit=1)[0]
        if not name:
            raise ValueError(f"a CREATE TABLE has no table name: {header}")
        columns = []
        for raw in lines[1:]:
            line = raw.strip().rstrip(",")
            if line.startswith(")"):
                break
            words = line.split()
            if not words or words[0].upper() in _CONSTRAINT_WORDS:
                continue
            columns.append(words[0])
        tables.append((name, columns))
    return tables


class _Session:
    """Runs the migrator's statements on one connection.

    Attributes:
        dialect: ``sqlite`` or ``postgresql``.
    """

    dialect = ""

    def rows(
        self, sql: str, params: Mapping[str, object] | None = None
    ) -> list[tuple[Any, ...]]:
        """Runs a query.

        Args:
            sql: Query with ``:name`` parameters.
            params: Parameter values.

        Returns:
            The result rows.

        Raises:
            NotImplementedError: Always; subclasses implement it.
        """
        raise NotImplementedError

    def write(self, sql: str, params: Mapping[str, object]) -> None:
        """Runs a statement with parameters.

        Args:
            sql: Statement with ``:name`` parameters.
            params: Parameter values.

        Raises:
            NotImplementedError: Always; subclasses implement it.
        """
        raise NotImplementedError

    def run(self, statement: str) -> None:
        """Runs one migration statement as written.

        Args:
            statement: SQL without parameters.

        Raises:
            NotImplementedError: Always; subclasses implement it.
        """
        raise NotImplementedError

    def begin_locked(self) -> None:
        """Starts a transaction that holds the migration lock.

        Raises:
            NotImplementedError: Always; subclasses implement it.
        """
        raise NotImplementedError

    def commit(self) -> None:
        """Commits the open transaction.

        Raises:
            NotImplementedError: Always; subclasses implement it.
        """
        raise NotImplementedError

    def rollback(self) -> None:
        """Rolls back the open transaction, if any.

        Raises:
            NotImplementedError: Always; subclasses implement it.
        """
        raise NotImplementedError


class _SqliteSession(_Session):
    """Session on a raw ``sqlite3`` connection in autocommit mode.

    Transactions are explicit (``BEGIN IMMEDIATE``): the driver's own
    transaction handling would commit before every DDL statement.

    Attributes:
        dialect: ``sqlite``.
    """

    dialect = "sqlite"

    def __init__(self, lite: sqlite3.Connection) -> None:
        """Initializes the session.

        Args:
            lite: Connection with ``isolation_level`` set to ``None``.
        """
        self._lite = lite

    def rows(
        self, sql: str, params: Mapping[str, object] | None = None
    ) -> list[tuple[Any, ...]]:
        """Runs a query.

        Args:
            sql: Query with ``:name`` parameters.
            params: Parameter values.

        Returns:
            The result rows.
        """
        cursor = self._lite.execute(sql, dict(params or {}))
        return [tuple(row) for row in cursor.fetchall()]

    def write(self, sql: str, params: Mapping[str, object]) -> None:
        """Runs a statement with parameters.

        Args:
            sql: Statement with ``:name`` parameters.
            params: Parameter values.
        """
        self._lite.execute(sql, dict(params))

    def run(self, statement: str) -> None:
        """Runs one migration statement as written.

        Args:
            statement: SQL without parameters.
        """
        self._lite.execute(statement)

    def begin_locked(self) -> None:
        """Starts a transaction that holds SQLite's write lock."""
        # IMMEDIATE takes the single write lock at once, so another
        # migrator waits (busy timeout) before it reads the ledger.
        self._lite.execute("BEGIN IMMEDIATE")

    def commit(self) -> None:
        """Commits the open transaction."""
        self._lite.execute("COMMIT")

    def rollback(self) -> None:
        """Rolls back the open transaction, if any."""
        if self._lite.in_transaction:
            self._lite.execute("ROLLBACK")


class _PostgresSession(_Session):
    """Session on a SQLAlchemy PostgreSQL connection.

    Attributes:
        dialect: ``postgresql``.
    """

    dialect = "postgresql"

    def __init__(self, conn: sa.Connection) -> None:
        """Initializes the session.

        Args:
            conn: Connection used for the whole run.
        """
        self._conn = conn
        self._tx: sa.RootTransaction | None = None

    def rows(
        self, sql: str, params: Mapping[str, object] | None = None
    ) -> list[tuple[Any, ...]]:
        """Runs a query.

        Args:
            sql: Query with ``:name`` parameters.
            params: Parameter values.

        Returns:
            The result rows.
        """
        result = self._conn.execute(sa.text(sql), dict(params or {}))
        return [tuple(row) for row in result.fetchall()]

    def write(self, sql: str, params: Mapping[str, object]) -> None:
        """Runs a statement with parameters.

        Args:
            sql: Statement with ``:name`` parameters.
            params: Parameter values.
        """
        self._conn.execute(sa.text(sql), dict(params))

    def run(self, statement: str) -> None:
        """Runs one migration statement as written.

        Args:
            statement: SQL without parameters.
        """
        self._conn.exec_driver_sql(statement)

    def begin_locked(self) -> None:
        """Starts a transaction holding the schema's advisory lock."""
        if self._conn.in_transaction():
            self._conn.rollback()
        self._tx = self._conn.begin()
        self._conn.exec_driver_sql(_LOCK_SQL).fetchall()

    def commit(self) -> None:
        """Commits the open transaction."""
        if self._tx is not None:
            self._tx.commit()
            self._tx = None

    def rollback(self) -> None:
        """Rolls back the open transaction, if any."""
        if self._tx is not None:
            self._tx.rollback()
            self._tx = None
        elif self._conn.in_transaction():
            self._conn.rollback()


@contextlib.contextmanager
def _open(engine: sa.Engine) -> Iterator[_Session]:
    """Opens a session on one pooled connection of ``engine``.

    Args:
        engine: SQLite or PostgreSQL engine.

    Yields:
        The session; any open transaction is rolled back afterwards and
        the connection returns to the pool.

    Raises:
        InvalidMigrationError: For another database or driver.
    """
    dialect = engine.dialect.name
    if dialect == "postgresql":
        with engine.connect() as conn:
            session: _Session = _PostgresSession(conn)
            try:
                yield session
            finally:
                session.rollback()
        return
    if dialect != "sqlite":
        raise InvalidMigrationError(
            f"schema migrations support SQLite and PostgreSQL, not {dialect}"
        )
    raw = engine.raw_connection()
    try:
        lite = raw.driver_connection
        if not isinstance(lite, sqlite3.Connection):
            raise InvalidMigrationError("the SQLite driver is not sqlite3")
        # A transaction still open here belongs to another user of a shared
        # in-memory connection; it is never committed on its behalf (BEGIN
        # IMMEDIATE then fails instead).
        previous = lite.isolation_level
        lite.isolation_level = None
        session = _SqliteSession(lite)
        try:
            yield session
        finally:
            session.rollback()
            lite.isolation_level = previous
    finally:
        raw.close()


def migrate(
    engine: sa.Engine,
    catalog: Catalog,
    applied_by: str,
    now_ms: int | None = None,
) -> Outcome:
    """Brings the database of ``engine`` to the newest catalog version.

    Without work to do it only reads and checks the ledger. Otherwise each
    pending migration runs in its own transaction that takes the migration
    lock, re-reads the ledger, applies the statements and records the
    version. A database without a ledger that already holds baseline
    tables is adopted: the baseline's ``IF NOT EXISTS`` statements add what
    is missing and version 1 is recorded as ``stamped``.

    Args:
        engine: SQLite or PostgreSQL engine.
        catalog: The database's migrations.
        applied_by: Runtime recorded in the ledger.
        now_ms: Time recorded in the ledger (now when omitted).

    Returns:
        What was done.
    """
    catalog.validate()
    applied_at_ms = int(time.time() * 1000) if now_ms is None else now_ms
    with _open(engine) as session:
        return _migrate(session, catalog, applied_by, applied_at_ms)


def apply_all(
    conn: sa.Connection,
    catalog: Catalog,
    applied_by: str,
    now_ms: int | None = None,
) -> None:
    """Builds the newest schema on an empty PostgreSQL or SQLite schema.

    Unlike ``migrate`` it runs inside the caller's open transaction and
    takes no lock: it is for tools that build and fill a database in one
    transaction (the SQLite to PostgreSQL copy) while holding their own
    lock.

    Args:
        conn: Connection inside the caller's transaction.
        catalog: The database's migrations.
        applied_by: Runtime recorded in the ledger.
        now_ms: Time recorded in the ledger (now when omitted).
    """
    catalog.validate()
    dialect = conn.dialect.name
    applied_at_ms = int(time.time() * 1000) if now_ms is None else now_ms
    conn.exec_driver_sql(LEDGER_DDL)
    for migration in catalog.migrations:
        sql = migration.sql[dialect]
        for statement in split_statements(sql):
            conn.exec_driver_sql(statement)
        conn.execute(
            sa.text(_INSERT_SQL),
            {
                "component": catalog.component,
                "version": migration.version,
                "name": migration.name,
                "checksum": checksum(sql),
                "kind": "applied",
                "applied_at_ms": applied_at_ms,
                "applied_by": applied_by,
            },
        )


def _migrate(
    session: _Session, catalog: Catalog, applied_by: str, applied_at_ms: int
) -> Outcome:
    """Runs ``migrate`` on an open session.

    Args:
        session: Session on one connection.
        catalog: The database's migrations.
        applied_by: Runtime recorded in the ledger.
        applied_at_ms: Time recorded in the ledger.

    Returns:
        What was done.

    Raises:
        MigrationFailedError: When a statement of a migration fails.
    """
    dialect = session.dialect
    if LEDGER_TABLE in _table_names(session):
        current = check_ledger(session.rows(LEDGER_SQL), dialect, catalog)
        if current == catalog.latest:
            return Outcome(current, current, stamped=False)
    start: int | None = None
    stamped = False
    while True:
        session.begin_locked()
        session.run(LEDGER_DDL)
        current = check_ledger(session.rows(LEDGER_SQL), dialect, catalog)
        start = current if start is None else start
        upcoming = catalog.get(current + 1)
        if upcoming is None:
            session.commit()
            return Outcome(start, current, stamped)
        kind = "applied"
        if current == 0 and _adopt(session, catalog):
            stamped = True
            kind = "stamped"
        sql = upcoming.sql[dialect]
        try:
            for statement in split_statements(sql):
                session.run(statement)
        except (sqlite3.Error, sa.exc.DBAPIError) as err:
            cause = err.orig if isinstance(err, sa.exc.DBAPIError) else err
            raise MigrationFailedError(
                f"{catalog.component} migration {upcoming.version} "
                f"({upcoming.name}) failed and was rolled back: {cause}"
            ) from err
        session.write(
            _INSERT_SQL,
            {
                "component": catalog.component,
                "version": upcoming.version,
                "name": upcoming.name,
                "checksum": checksum(sql),
                "kind": kind,
                "applied_at_ms": applied_at_ms,
                "applied_by": applied_by,
            },
        )
        session.commit()


def check_ledger(
    rows: Sequence[tuple[Any, ...]], dialect: str, catalog: Catalog
) -> int:
    """Checks ledger rows against the catalog, as ``migrate`` does.

    Tools that read a database without migrating it (the SQLite to
    PostgreSQL copy) use it with the rows of ``LEDGER_SQL``.

    Args:
        rows: ``(component, version, name, checksum)`` in version order.
        dialect: ``sqlite`` or ``postgresql``.
        catalog: The database's migrations.

    Returns:
        The current version (0 for an empty ledger).

    Raises:
        WrongDatabaseError: When a row belongs to another database.
        LedgerGapError: When a version is missing.
        NewerSchemaError: When the database is newer than the catalog.
        ChecksumMismatchError: When an applied file changed.
    """
    component = catalog.component
    for row in rows:
        if row[0] != component:
            raise WrongDatabaseError(
                f"this database holds the {row[0]} schema, not the "
                f"{component} schema; check the database URL"
            )
    current = 0
    for row in rows:
        if int(row[1]) != current + 1:
            raise LedgerGapError(
                f"the {component} schema ledger is incomplete: version "
                f"{current + 1} is missing"
            )
        current += 1
    if current > catalog.latest:
        raise NewerSchemaError(
            f"the {component} database is at schema version {current}, "
            f"newer than version {catalog.latest}, the newest this release "
            "knows; start the release that migrated it, or restore the "
            f"backup taken before that upgrade ({_GUIDE})"
        )
    for row in rows:
        migration = catalog.get(int(row[1]))
        if migration is None:
            continue
        expected = checksum(migration.sql[dialect])
        if row[3] != expected:
            raise ChecksumMismatchError(
                f"{component} migration {migration.version} ({row[2]}) was "
                f"applied with checksum {row[3]}, but this release's file "
                f"has checksum {expected}; applied migrations must never "
                "change (docs/DATABASE_MIGRATIONS.md)"
            )
    return current


def _table_names(session: _Session) -> set[str]:
    """Lists the tables of the session's database.

    Args:
        session: Open session.

    Returns:
        Table names.
    """
    return {str(row[0]) for row in session.rows(_TABLES_SQL[session.dialect])}


def _adopt(session: _Session, catalog: Catalog) -> bool:
    """Checks an unversioned database's baseline tables.

    Args:
        session: Session inside the locked transaction.
        catalog: The database's migrations.

    Returns:
        True when baseline tables exist (all with the baseline's columns),
        False for a database without any of them.

    Raises:
        NotBaselineError: When an existing baseline table has other
            columns.
    """
    baseline = catalog.migrations[0]
    present = _table_names(session)
    adopted = False
    for table, columns in baseline_tables(baseline.sql[session.dialect]):
        if table not in present:
            continue
        adopted = True
        found = [
            str(row[0])
            for row in session.rows(
                _COLUMNS_SQL[session.dialect], {"table": table}
            )
        ]
        missing = [c for c in columns if c not in found]
        unexpected = [c for c in found if c not in columns]
        if missing or unexpected:
            raise NotBaselineError(
                f"the {catalog.component} database has no schema version "
                f"and its table {table} does not match the baseline "
                f"(missing columns {json.dumps(missing)}, unexpected columns "
                f"{json.dumps(unexpected)}); it was not created by a release "
                "this one can adopt"
            )
    return adopted
