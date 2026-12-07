# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

r"""Copies a Market or Execution SQLite database into PostgreSQL.

PostgreSQL is the database of the default deployment; this moves an
existing SQLite deployment there. Run it with the service's own
environment, which provides the schema, SQLAlchemy and psycopg, while no
service runs on either database::

    uv run --project joseph-execution-engine \
        python tools/sqlite_to_postgres.py execution --source var/execution.db \
        --target postgresql+psycopg://joseph_execution:PASSWORD@HOST/joseph_execution
    uv run --project joseph-market-engine python tools/sqlite_to_postgres.py \
        market --source var/market.db --target postgresql+psycopg://...

In Compose the Python engine images carry the same environment, and
``--target`` defaults to the container's ``JOSEPH_DATABASE_URL``
(docs/OPERATIONS.md#move-from-sqlite-to-postgresql).

What it does, in one PostgreSQL transaction that commits only after the
verification passed:

* Locks: refuses while an Execution engine holds the source's writer lock
  (the ``flock`` on ``<database>.writer-lock``) or the target's (the
  PostgreSQL advisory lock of the schema), holds both for the whole run,
  and refuses while other sessions are connected to the target database.
* Schema: the source must be at this release's schema version (its
  ``joseph_schema_migrations`` ledger, checked as the services check it;
  a source from before versioning counts as version 1); otherwise start
  this release on the SQLite database once to migrate it first. The
  target schema is built exactly as this release of the service builds
  it: every PostgreSQL migration of the service (the tables of both
  runtimes and, on Execution, the append-only ``audit_events`` triggers)
  and a ledger with the PostgreSQL files' checksums. Source tables no
  migration creates are created from their own SQLite DDL. Every source
  column must exist in the target schema and every other target column
  must be nullable or have a default, so no column is dropped; a source
  with a SQLite ``user_version`` is refused.
* Copy: every row of every table but the ledger with ``COPY``, values
  unchanged (SQLite
  booleans become PostgreSQL booleans), in a consistent snapshot of the
  source; serial sequences continue after the copied keys.
* Verify: row counts, and a content hash per table (SHA-256 of each row's
  canonical JSON, summed modulo 2**256, so it does not depend on row
  order), equal on both sides. Execution also checks every tenant's audit
  hash chain on both sides, that the append-only triggers are in place,
  and that every vault envelope is byte-identical and well formed; with
  ``--vault-key-env`` naming the variable that holds the master key it
  opens every envelope in the target. The run is refused when the source
  changed while it was copied.

Safe to rerun: a failed run leaves the target as it was, and a target that
already holds rows of the service's tables is refused unless ``--replace``
(drop those tables and copy again) is given. ``--verify-only`` compares an
existing copy with the source without writing. The report (JSON) goes to
standard output and, with ``--report``, to a file; the exit code is 0 only
when every check passed.
"""

from __future__ import annotations

import argparse
import base64
import binascii
import contextlib
import dataclasses
import decimal
import fcntl
import hashlib
import importlib
import importlib.metadata
import json
import os
import pathlib
import sqlite3
import sys
import time
from collections.abc import Iterable
from collections.abc import Iterator
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any

import sqlalchemy as sa

EXECUTION_LOCK_CLASS = 1_246_712_645
"""First key of the Execution writer lock (``"JOSE"``), shared by both
services' ``writer_lock`` modules."""
_EXECUTION_TARGET_LOCK = (
    "SELECT pg_try_advisory_lock(1246712645, "
    "hashtext(coalesce(current_schema(), '')))"
)
_MARKET_TARGET_LOCK = (
    "SELECT pg_try_advisory_lock(1246712645, "
    "hashtext('sqlite_to_postgres:' || coalesce(current_schema(), '')))"
)
_DIGEST_MODULUS = 2**256
_AUDIT_TRIGGERS = ("audit_no_update", "audit_no_delete", "audit_no_truncate")
_ENVELOPE_FIELDS = frozenset(
    {
        "v",
        "alg",
        "key_id",
        "wrapped_key",
        "wrap_nonce",
        "nonce",
        "ciphertext",
    }
)
_INTEGER_TYPES = frozenset({"smallint", "integer", "bigint"})


class MigrationError(RuntimeError):
    """The migration was refused or failed; nothing was committed."""


@dataclasses.dataclass(frozen=True)
class Service:
    """What the tool needs to know about one service.

    Attributes:
        name: ``market`` or ``execution``.
        project: The service's project directory, for messages.
        package: Distribution name of the service.
        catalog_module: Module whose ``migrations()`` returns the catalog.
        runner_module: The service's copy of ``schema_migrations``.
        marker_tables: Tables only this service's databases contain.
        target_lock: SQL taking the target's advisory lock.
    """

    name: str
    project: str
    package: str
    catalog_module: str
    runner_module: str
    marker_tables: frozenset[str]
    target_lock: str


SERVICES = {
    "execution": Service(
        name="execution",
        project="joseph-execution-engine",
        package="joseph-execution-engine",
        catalog_module="joseph_execution.adapters.persistence.sql",
        runner_module=(
            "joseph_execution.adapters.persistence.schema_migrations"
        ),
        marker_tables=frozenset({"audit_events", "order_intents"}),
        target_lock=_EXECUTION_TARGET_LOCK,
    ),
    "market": Service(
        name="market",
        project="joseph-market-engine",
        package="joseph-market-engine",
        catalog_module="joseph.platform.db",
        runner_module="joseph.platform.schema_migrations",
        marker_tables=frozenset({"alert_outbox", "python_script_jobs"}),
        target_lock=_MARKET_TARGET_LOCK,
    ),
}
"""The two services, by command-line name."""

LEDGER_TABLE = "joseph_schema_migrations"
"""Ledger of the versioned migrations; rebuilt in the target, not copied."""


@dataclasses.dataclass(frozen=True)
class Schema:
    """The service's versioned migrations, loaded from its package.

    Attributes:
        runner: The service's ``schema_migrations`` module.
        catalog: Its migration catalog.
        tables: Every table the migrations create.
    """

    runner: Any
    catalog: Any
    tables: frozenset[str]


# --- Helpers -----------------------------------------------------------------


def quote(name: str) -> str:
    """Quotes an SQL identifier.

    Args:
        name: Table or column name.

    Returns:
        The double-quoted identifier.
    """
    return '"' + name.replace('"', '""') + '"'


def select_all(table: str, columns: Sequence[str]) -> str:
    """Builds the query reading every row of a table.

    Args:
        table: Table name.
        columns: Column names.

    Returns:
        The ``SELECT`` statement.
    """
    names = ", ".join(quote(c) for c in columns)
    return f"SELECT {names} FROM {quote(table)}"  # noqa: S608 - quoted schema identifiers.


def postgres_url(url: str) -> str:
    """Normalizes a PostgreSQL URL to the psycopg SQLAlchemy driver.

    Args:
        url: ``postgres://``, ``postgresql://`` or
            ``postgresql+psycopg://`` URL.

    Returns:
        The ``postgresql+psycopg://`` URL.

    Raises:
        MigrationError: When the URL is not a PostgreSQL URL.
    """
    for prefix in ("postgresql+psycopg://", "postgresql://", "postgres://"):
        if url.startswith(prefix):
            return "postgresql+psycopg://" + url.removeprefix(prefix)
    raise MigrationError("--target must be a postgresql:// URL")


def load_schema(service: Service) -> Schema:
    """Imports the service's migrations.

    Args:
        service: The service.

    Returns:
        Its runner, catalog and tables.

    Raises:
        MigrationError: When the service's package is not importable.
    """
    try:
        runner = importlib.import_module(service.runner_module)
        catalog = importlib.import_module(service.catalog_module).migrations()
    except ImportError as err:
        raise MigrationError(
            f"cannot import the {service.name} schema ({err}); run with "
            f"uv run --project {service.project} or the service's image"
        ) from err
    tables = {
        name
        for migration in catalog.migrations
        for name, _ in runner.baseline_tables(migration.sql["postgresql"])
    }
    return Schema(runner, catalog, frozenset(tables))


def source_version(conn: sqlite3.Connection, schema: Schema) -> int:
    """Reads and checks the source's schema version.

    Args:
        conn: Source connection.
        schema: The service's migrations.

    Returns:
        The version; 1 for a database from before versioning.

    Raises:
        MigrationError: When the ledger belongs to another service, is
            edited or incomplete, or is not at this release's version.
    """
    exists = conn.execute(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?",
        (LEDGER_TABLE,),
    ).fetchone()
    version = 1
    if exists is not None:
        rows = conn.execute(schema.runner.LEDGER_SQL).fetchall()
        try:
            version = int(
                schema.runner.check_ledger(rows, "sqlite", schema.catalog)
            )
        except schema.runner.SchemaMigrationError as err:
            raise MigrationError(f"source: {err}") from err
    if version != schema.catalog.latest:
        raise MigrationError(
            f"the source is at schema version {version} and this release at "
            f"{schema.catalog.latest}; start this release on the SQLite "
            "database once to migrate it, or use the release that wrote it"
        )
    return version


def service_version(service: Service) -> str:
    """Returns the installed version of the service, or ``unknown``.

    Args:
        service: The service.

    Returns:
        Version string.
    """
    try:
        return importlib.metadata.version(service.package)
    except importlib.metadata.PackageNotFoundError:
        return "unknown"


def coerce(value: object, data_type: str) -> object:
    """Converts a SQLite value to what the PostgreSQL column stores.

    Booleans arrive from SQLite as 0 and 1, and integral floats can arrive
    in integer columns; everything else is passed through unchanged, so a
    mismatch shows up in the content hash.

    Args:
        value: SQLite value.
        data_type: ``information_schema`` data type of the target column.

    Returns:
        The value to copy and hash.
    """
    if value is None:
        return None
    if data_type == "boolean" and isinstance(value, int):
        return bool(value)
    if (
        data_type in _INTEGER_TYPES
        and isinstance(value, float)
        and value.is_integer()
    ):
        return int(value)
    return value


def canonical(value: object) -> object:
    """Returns a JSON-encodable form of a column value for hashing.

    Args:
        value: Value read from either database.

    Returns:
        The value, with bytes as hex and decimals as text.
    """
    if isinstance(value, (bytes, bytearray, memoryview)):
        return {"hex": bytes(value).hex()}
    if isinstance(value, decimal.Decimal):
        return {"decimal": str(value)}
    return value


class Digest:
    """Order-independent content hash of a table."""

    def __init__(self) -> None:
        """Starts an empty digest."""
        self.rows = 0
        self._sum = 0

    def add(self, row: Sequence[object]) -> None:
        """Adds one row (values in the agreed column order).

        Args:
            row: Column values.
        """
        body = json.dumps(
            [canonical(v) for v in row],
            ensure_ascii=False,
            separators=(",", ":"),
        ).encode("utf-8")
        self._sum = (
            self._sum + int.from_bytes(hashlib.sha256(body).digest(), "big")
        ) % _DIGEST_MODULUS
        self.rows += 1

    @property
    def hex(self) -> str:
        """The digest as 64 hex digits."""
        return f"{self._sum:064x}"


# --- Source ------------------------------------------------------------------


@dataclasses.dataclass(frozen=True)
class SourceTable:
    """A table of the SQLite source.

    Attributes:
        name: Table name.
        sql: Its ``CREATE TABLE`` statement.
        columns: Column names in table order.
        indexes: ``CREATE INDEX`` statements of its explicit indexes.
    """

    name: str
    sql: str
    columns: tuple[str, ...]
    indexes: tuple[str, ...]


def open_source(path: pathlib.Path) -> sqlite3.Connection:
    """Opens the SQLite source read-only.

    Args:
        path: Database file.

    Returns:
        Connection in autocommit mode (transactions are explicit).

    Raises:
        MigrationError: When the file is missing or not a SQLite database.
    """
    if not path.is_file():
        raise MigrationError(f"source database {path} does not exist")
    conn = sqlite3.connect(
        f"file:{path}?mode=ro", uri=True, isolation_level=None
    )
    try:
        conn.execute("SELECT count(*) FROM sqlite_master").fetchone()
    except sqlite3.DatabaseError as err:
        conn.close()
        raise MigrationError(f"{path} is not a SQLite database: {err}") from err
    return conn


def source_tables(conn: sqlite3.Connection) -> dict[str, SourceTable]:
    """Lists the source's tables.

    Args:
        conn: Source connection.

    Returns:
        Tables by name.
    """
    indexes: dict[str, list[str]] = {}
    for table, sql in conn.execute(
        "SELECT tbl_name, sql FROM sqlite_master "
        "WHERE type = 'index' AND sql IS NOT NULL"
    ):
        indexes.setdefault(table, []).append(sql)
    tables = {}
    for name, sql in conn.execute(
        "SELECT name, sql FROM sqlite_master WHERE type = 'table' "
        "AND name NOT LIKE 'sqlite_%' ORDER BY name"
    ):
        columns = tuple(
            row[1] for row in conn.execute(f"PRAGMA table_info({quote(name)})")
        )
        tables[name] = SourceTable(
            name, sql, columns, tuple(indexes.get(name, ()))
        )
    return tables


@contextlib.contextmanager
def source_writer_lock(path: pathlib.Path) -> Iterator[None]:
    """Holds the Execution writer lock of a SQLite database.

    The lock is the engines' exclusive ``flock`` on ``<realpath of the
    database>.writer-lock``; holding it keeps any Execution engine, Python
    or Rust, from starting on the source during the copy.

    Args:
        path: Source database.

    Yields:
        Nothing; the lock is held until the block exits.

    Raises:
        MigrationError: When an Execution engine holds the lock.
    """
    lock = pathlib.Path(os.path.realpath(path) + ".writer-lock")
    try:
        fd = os.open(lock, os.O_RDWR | os.O_CREAT, 0o644)
    except OSError:
        if not lock.exists():
            # A read-only directory: no engine could create its lock here.
            yield
            return
        fd = os.open(lock, os.O_RDONLY)
    try:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as err:
            holder = lock.read_text(errors="replace").strip() or "unknown"
            raise MigrationError(
                "an Execution engine is the writer of the source database "
                f"(holder {holder}); stop it before migrating"
            ) from err
        yield
    finally:
        os.close(fd)


def read_rows(
    conn: sqlite3.Connection,
    table: str,
    columns: Sequence[str],
    types: Sequence[str],
) -> Iterator[tuple[object, ...]]:
    """Reads a source table with values coerced to the target types.

    Args:
        conn: Source connection, inside the snapshot transaction.
        table: Table name.
        columns: Columns to read.
        types: Target data type of each column.

    Yields:
        Rows.
    """
    cursor = conn.execute(select_all(table, columns))
    while batch := cursor.fetchmany(5000):
        for row in batch:
            yield tuple(coerce(v, t) for v, t in zip(row, types, strict=True))


# --- Target ------------------------------------------------------------------


def target_columns(
    conn: sa.Connection, table: str
) -> dict[str, tuple[str, bool, bool]]:
    """Describes a target table's columns.

    Args:
        conn: Target connection.
        table: Table name in the current schema.

    Returns:
        ``{column: (data_type, nullable, has_default)}``.
    """
    rows = conn.execute(
        sa.text(
            "SELECT column_name, data_type, is_nullable, column_default "
            "FROM information_schema.columns WHERE table_schema = "
            "current_schema() AND table_name = :table"
        ),
        {"table": table},
    )
    return {
        str(name): (str(data_type), nullable == "YES", default is not None)
        for name, data_type, nullable, default in rows
    }


def existing_tables(conn: sa.Connection) -> set[str]:
    """Lists the tables of the target's current schema.

    Args:
        conn: Target connection.

    Returns:
        Table names.
    """
    return set(
        conn.execute(
            sa.text(
                "SELECT table_name FROM information_schema.tables "
                "WHERE table_schema = current_schema() "
                "AND table_type = 'BASE TABLE'"
            )
        ).scalars()
    )


def has_rows(conn: sa.Connection, table: str) -> bool:
    """Tells whether a target table holds a row.

    Args:
        conn: Target connection.
        table: Table name.

    Returns:
        True when it holds at least one row.
    """
    return bool(
        conn.execute(
            sa.text(f"SELECT EXISTS (SELECT 1 FROM {quote(table)})")  # noqa: S608 - a quoted schema identifier.
        ).scalar_one()
    )


def if_not_exists(sql: str) -> str:
    """Makes a SQLite ``CREATE TABLE`` or ``CREATE INDEX`` idempotent.

    Args:
        sql: Statement as SQLite stored it (without ``IF NOT EXISTS``).

    Returns:
        The statement with ``IF NOT EXISTS``.
    """
    for head in ("CREATE TABLE ", "CREATE UNIQUE INDEX ", "CREATE INDEX "):
        if sql.upper().startswith(head) and "IF NOT EXISTS" not in sql.upper():
            return head + "IF NOT EXISTS " + sql[len(head) :]
    return sql


def copy_rows(
    conn: sa.Connection,
    table: str,
    columns: Sequence[str],
    rows: Iterable[Sequence[object]],
) -> int:
    """Copies rows into a target table with ``COPY``.

    Args:
        conn: Target connection (psycopg).
        table: Table name.
        columns: Column names, in row order.
        rows: Rows to copy.

    Returns:
        Number of rows copied.
    """
    raw: Any = conn.connection.dbapi_connection
    count = 0
    statement = (
        f"COPY {quote(table)} ({', '.join(quote(c) for c in columns)}) "
        "FROM STDIN"
    )
    with raw.cursor() as cursor, cursor.copy(statement) as copy:
        for row in rows:
            copy.write_row(row)
            count += 1
    return count


def continue_sequences(conn: sa.Connection, table: str) -> list[str]:
    """Moves the serial sequences of a table past its copied keys.

    Args:
        conn: Target connection.
        table: Table name.

    Returns:
        Sequences that were set.
    """
    moved = []
    for (column,) in conn.execute(
        sa.text(
            "SELECT column_name FROM information_schema.columns "
            "WHERE table_schema = current_schema() AND table_name = :table"
        ),
        {"table": table},
    ):
        sequence: str | None = conn.execute(
            sa.text("SELECT pg_get_serial_sequence(:table, :column)"),
            {"table": quote(table), "column": column},
        ).scalar_one()
        if sequence is None:
            continue
        conn.execute(
            sa.text(
                f"SELECT setval(:sequence, COALESCE((SELECT max("  # noqa: S608 - quoted schema identifiers.
                f"{quote(str(column))}) FROM {quote(table)}), 0) + 1, false)"
            ),
            {"sequence": sequence},
        )
        moved.append(sequence)
    return moved


def target_digest(
    conn: sa.Connection, table: str, columns: Sequence[str]
) -> Digest:
    """Hashes a target table.

    Args:
        conn: Target connection.
        table: Table name.
        columns: Columns, in the agreed order.

    Returns:
        Its digest.
    """
    raw: Any = conn.connection.dbapi_connection
    digest = Digest()
    with raw.cursor(name=f"digest_{os.getpid()}") as cursor:
        cursor.itersize = 5000
        cursor.execute(select_all(table, columns))
        for row in cursor:
            digest.add(row)
    return digest


# --- Service checks ----------------------------------------------------------


def audit_chains(
    rows: Iterable[Mapping[str, object]],
) -> dict[str, bool]:
    """Verifies every tenant's audit chain with the service's own rule.

    Args:
        rows: ``audit_events`` rows in ``seq`` order.

    Returns:
        ``{tenant_id: chain_valid}``.
    """
    audit = importlib.import_module("joseph_execution.domain.audit")
    chains: dict[str, list[Any]] = {}
    for row in rows:
        payload = row["payload"]
        chains.setdefault(str(row["tenant_id"]), []).append(
            audit.AuditEvent(
                event_id=row["event_id"],
                tenant_id=row["tenant_id"],
                actor=row["actor"],
                action=row["action"],
                entity_type=row["entity_type"],
                entity_id=row["entity_id"],
                trace_id=row["trace_id"],
                ts_ms=row["ts_ms"],
                payload=json.loads(str(payload)),
                prev_hash=row["prev_hash"],
                hash=row["hash"],
                account_id=row["account_id"],
            )
        )
    return {
        tenant: bool(audit.verify_chain(events))
        for tenant, events in sorted(chains.items())
    }


def _source_dicts(
    conn: sqlite3.Connection, sql: str
) -> Iterator[dict[str, object]]:
    """Runs a source query and yields rows as dicts.

    Args:
        conn: Source connection.
        sql: Query.

    Yields:
        Rows.
    """
    cursor = conn.execute(sql)
    names = [d[0] for d in cursor.description]
    for row in cursor:
        yield dict(zip(names, row, strict=True))


def _target_dicts(conn: sa.Connection, sql: str) -> Iterator[dict[str, object]]:
    """Runs a target query and yields rows as dicts.

    Args:
        conn: Target connection.
        sql: Query.

    Yields:
        Rows.
    """
    for row in conn.execute(sa.text(sql)).mappings():
        yield dict(row)


def check_execution(
    source: sqlite3.Connection,
    target: sa.Connection,
    vault_key: bytes | None,
) -> dict[str, Any]:
    """Checks the Execution audit chains, triggers and vault envelopes.

    Args:
        source: Source connection, inside the snapshot.
        target: Target connection, inside the migration transaction.
        vault_key: Master key to open every envelope with, if given.

    Returns:
        Check results; ``passed`` is False when one failed.
    """
    query = "SELECT * FROM audit_events ORDER BY seq"
    source_chains = audit_chains(_source_dicts(source, query))
    target_chains = audit_chains(_target_dicts(target, query))
    triggers: set[str] = set(
        target.execute(
            sa.text(
                "SELECT tgname FROM pg_trigger WHERE NOT tgisinternal AND "
                "tgrelid = to_regclass(quote_ident(current_schema()) || "
                "'.audit_events')"
            )
        ).scalars()
    )
    credentials = "SELECT credential_id, envelope FROM credentials"
    source_envelopes = {
        str(r["credential_id"]): str(r["envelope"])
        for r in _source_dicts(source, credentials)
    }
    target_envelopes = {
        str(r["credential_id"]): str(r["envelope"])
        for r in _target_dicts(target, credentials)
    }
    malformed = sorted(
        cid for cid, text in target_envelopes.items() if not _well_formed(text)
    )
    opened: int | None = None
    unopened: list[str] = []
    if vault_key is not None:
        vault_module = importlib.import_module(
            "joseph_execution.adapters.vault"
        )
        vault = vault_module.AesGcmVault(vault_key)
        opened = 0
        for cid, text in sorted(target_envelopes.items()):
            try:
                vault.open(json.loads(text))
            except Exception:  # noqa: BLE001 - every failure is reported by id.
                unopened.append(cid)
            else:
                opened += 1
    chains = {
        "tenants": len(target_chains),
        "source_valid": all(source_chains.values()),
        "target_valid": all(target_chains.values()),
        "invalid_tenants": sorted(
            t for t, ok in target_chains.items() if not ok
        ),
        "equal_to_source": source_chains == target_chains,
    }
    result: dict[str, Any] = {
        "audit_chains": chains,
        "audit_triggers": sorted(triggers & set(_AUDIT_TRIGGERS)),
        "vault_envelopes": {
            "count": len(target_envelopes),
            "identical": source_envelopes == target_envelopes,
            "malformed": malformed,
            "opened": opened,
            "failed_to_open": unopened,
        },
    }
    result["passed"] = bool(
        chains["equal_to_source"]
        and (chains["target_valid"] or not chains["source_valid"])
        and set(_AUDIT_TRIGGERS) <= triggers
        and source_envelopes == target_envelopes
        and not malformed
        and not unopened
    )
    return result


def _well_formed(text: str) -> bool:
    """Tells whether a stored envelope has the vault's fields.

    Args:
        text: Stored JSON.

    Returns:
        True for a JSON object with every envelope field as a string.
    """
    try:
        envelope = json.loads(text)
    except ValueError:
        return False
    return (
        isinstance(envelope, dict)
        and set(envelope) >= _ENVELOPE_FIELDS
        and all(isinstance(envelope[f], str) for f in _ENVELOPE_FIELDS)
    )


# --- Migration ---------------------------------------------------------------


@dataclasses.dataclass
class Options:
    """Command-line options.

    Attributes:
        service: The service.
        source: SQLite database.
        target: PostgreSQL URL.
        replace: Drop non-empty service tables in the target first.
        verify_only: Compare without writing.
        allow_other_sessions: Do not refuse other target sessions.
        vault_key: Master key to open the envelopes with, if any.
    """

    service: Service
    source: pathlib.Path
    target: str
    replace: bool = False
    verify_only: bool = False
    allow_other_sessions: bool = False
    vault_key: bytes | None = None


def _refuse_other_sessions(conn: sa.Connection) -> None:
    """Refuses while other client sessions use the target database.

    Args:
        conn: Target connection.

    Raises:
        MigrationError: When another session is connected.
    """
    others: int = conn.execute(
        sa.text(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = "
            "current_database() AND pid <> pg_backend_pid() "
            "AND backend_type = 'client backend'"
        )
    ).scalar_one()
    if others:
        raise MigrationError(
            f"{others} other sessions are connected to the target database; "
            "stop the services (or pass --allow-other-sessions)"
        )


def _plan_schema(
    tables: Mapping[str, SourceTable], schema: Schema, service: Service
) -> tuple[set[str], list[str]]:
    """Splits the source tables into service-defined and extra ones.

    Args:
        tables: Source tables (without the ledger).
        schema: The service's migrations.
        service: The service.

    Returns:
        The source tables the migrations create, and the source tables
        they do not create.

    Raises:
        MigrationError: When the source is not a database of the service.
    """
    if not service.marker_tables & set(tables):
        other = next(s for s in SERVICES.values() if s is not service)
        hint = (
            f" (it looks like a {other.name} database)"
            if other.marker_tables & set(tables)
            else ""
        )
        raise MigrationError(
            f"the source has none of the {service.name} tables "
            f"{sorted(service.marker_tables)}{hint}"
        )
    extra = sorted(set(tables) - schema.tables)
    return set(tables) & schema.tables, extra


def _check_columns(
    conn: sa.Connection, tables: Mapping[str, SourceTable]
) -> dict[str, list[str]]:
    """Checks that the target schema can hold every source column.

    Args:
        conn: Target connection.
        tables: Source tables.

    Returns:
        Target column types per table, in source column order.

    Raises:
        MigrationError: When a source column has no target column, or a
            target column cannot be left empty.
    """
    types: dict[str, list[str]] = {}
    problems = []
    for name, table in tables.items():
        columns = target_columns(conn, name)
        missing = [c for c in table.columns if c not in columns]
        if missing:
            problems.append(f"{name}: no target column for {missing}")
        required = [
            c
            for c, (_, nullable, default) in columns.items()
            if c not in table.columns and not nullable and not default
        ]
        if required:
            problems.append(f"{name}: source lacks required {required}")
        types[name] = [
            columns.get(c, ("text", True, False))[0] for c in table.columns
        ]
    if problems:
        raise MigrationError(
            "the source schema is not the schema of this release: "
            + "; ".join(problems)
            + " (start this release on the SQLite database once, or use "
            "the release that wrote it)"
        )
    return types


def _create_schema(
    conn: sa.Connection,
    options: Options,
    tables: Mapping[str, SourceTable],
    schema: Schema,
    extra: Sequence[str],
) -> dict[str, Any]:
    """Creates the target schema, refusing or replacing existing rows.

    Args:
        conn: Target connection, inside the migration transaction.
        options: Options.
        tables: Source tables.
        schema: The service's migrations.
        extra: Source tables the migrations do not create.

    Returns:
        What was created or dropped.

    Raises:
        MigrationError: When the target holds rows and ``replace`` is off.
    """
    present = existing_tables(conn)
    managed = set(tables) | schema.tables
    filled = sorted(t for t in present & managed if has_rows(conn, t))
    dropped: list[str] = []
    if filled and not options.replace:
        raise MigrationError(
            f"the target already holds rows in {filled}; pass --replace to "
            "drop the service's tables there and copy again"
        )
    # Empty tables a service already created there are rebuilt too, so the
    # target is exactly the migrations' schema with a fresh ledger.
    for table in sorted(present & (managed | {LEDGER_TABLE})):
        conn.execute(sa.text(f"DROP TABLE {quote(table)} CASCADE"))
        if table in filled:
            dropped.append(table)
    schema.runner.apply_all(
        conn,
        schema.catalog,
        f"sqlite_to_postgres {options.service.package} "
        f"{service_version(options.service)}",
    )
    for name in extra:
        conn.exec_driver_sql(if_not_exists(tables[name].sql))
        for index in tables[name].indexes:
            conn.exec_driver_sql(if_not_exists(index))
    return {"dropped": dropped, "from_source_ddl": list(extra)}


def migrate(options: Options) -> dict[str, Any]:
    """Copies (or with ``verify_only`` compares) the source into the target.

    Args:
        options: Options.

    Returns:
        The report; ``passed`` tells whether every check passed.

    Raises:
        MigrationError: When the migration is refused; nothing was written.
    """
    service = options.service
    started = time.monotonic()
    url = postgres_url(options.target)
    source = open_source(options.source)
    engine = sa.create_engine(url, poolclass=sa.pool.NullPool)
    lock = (
        source_writer_lock(options.source)
        if service.name == "execution"
        else contextlib.nullcontext()
    )
    try:
        schema = load_schema(service)
        with lock, engine.connect() as conn:
            _take_target(conn, options)
            report = _run(conn, source, options, schema)
    finally:
        with contextlib.suppress(sqlite3.Error):
            source.close()
        engine.dispose()
    report["seconds"] = round(time.monotonic() - started, 3)
    return report


def _take_target(conn: sa.Connection, options: Options) -> None:
    """Takes the target's advisory lock and checks for other sessions.

    The lock is a session lock, so it is held until the connection closes;
    the transaction these checks ran in is ended so the migration can
    start its own.

    Args:
        conn: Target connection.
        options: Options.

    Raises:
        MigrationError: When the lock is held or other sessions are
            connected.
    """
    if not conn.execute(sa.text(options.service.target_lock)).scalar_one():
        raise MigrationError(
            "another process holds the target's writer lock (an "
            "Execution engine or another migration); stop it first"
        )
    if not options.allow_other_sessions:
        _refuse_other_sessions(conn)
    conn.commit()


def _run(
    conn: sa.Connection,
    source: sqlite3.Connection,
    options: Options,
    schema: Schema,
) -> dict[str, Any]:
    """Copies and verifies inside one target transaction.

    Args:
        conn: Target connection, holding the advisory lock.
        source: Source connection.
        options: Options.
        schema: The service's migrations.

    Returns:
        The report.

    Raises:
        MigrationError: When the migration is refused.
    """
    service = options.service
    user_version = source.execute("PRAGMA user_version").fetchone()[0]
    if user_version:
        raise MigrationError(
            f"the source has SQLite user_version {user_version}; the "
            "services keep none, so this is not a database this release knows"
        )
    version_before = source.execute("PRAGMA data_version").fetchone()[0]
    source.execute("BEGIN")
    tables = source_tables(source)
    tables.pop(LEDGER_TABLE, None)
    known, extra = _plan_schema(tables, schema, service)
    version = source_version(source, schema)
    with conn.begin() as transaction:
        created: dict[str, Any] = {"dropped": [], "from_source_ddl": []}
        if not options.verify_only:
            created = _create_schema(conn, options, tables, schema, extra)
        types = _check_columns(conn, tables)
        report = _copy_and_verify(conn, source, options, tables, types)
        target_version = _target_version(conn, schema)
        report["checks"]["schema_version"] = {
            "source": version,
            "target": target_version,
            "passed": target_version == version,
        }
        report["passed"] = bool(report["passed"] and target_version == version)
        source.execute("COMMIT")
        if source.execute("PRAGMA data_version").fetchone()[0] != (
            version_before
        ):
            raise MigrationError(
                "the source changed during the copy; stop every service "
                "using it and run again"
            )
        if not report["passed"] or options.verify_only:
            transaction.rollback()
    report.update(
        {
            "service": service.name,
            "mode": "verify" if options.verify_only else "copy",
            "committed": bool(report["passed"] and not options.verify_only),
            "source": str(options.source),
            "schema": {
                **created,
                "sqlite_user_version": user_version,
                "version": version,
                "created_by": f"{service.package} {service_version(service)}",
                "service_tables": sorted(known),
            },
        }
    )
    return report


def _target_version(conn: sa.Connection, schema: Schema) -> int | None:
    """Reads and checks the target's schema version.

    Args:
        conn: Target connection, inside the migration transaction.
        schema: The service's migrations.

    Returns:
        The version, or ``None`` when the target has no valid ledger.
    """
    if LEDGER_TABLE not in existing_tables(conn):
        return None
    rows = [tuple(r) for r in conn.execute(sa.text(schema.runner.LEDGER_SQL))]
    try:
        return int(
            schema.runner.check_ledger(rows, "postgresql", schema.catalog)
        )
    except schema.runner.SchemaMigrationError:
        return None


def _copy_and_verify(
    conn: sa.Connection,
    source: sqlite3.Connection,
    options: Options,
    tables: Mapping[str, SourceTable],
    types: Mapping[str, Sequence[str]],
) -> dict[str, Any]:
    """Copies every table (unless verifying only), then compares both sides.

    Args:
        conn: Target connection, inside the migration transaction.
        source: Source connection, inside the snapshot.
        options: Options.
        tables: Source tables.
        types: Target column types per table.

    Returns:
        Per-table results, service checks and ``passed``.
    """
    results: dict[str, Any] = {}
    for name, table in tables.items():
        sequences: list[str] = []
        expected = Digest()
        rows = read_rows(source, name, table.columns, types[name])
        if options.verify_only:
            for row in rows:
                expected.add(row)
        else:
            copy_rows(conn, name, table.columns, _hashed(rows, expected))
            sequences = continue_sequences(conn, name)
        actual = target_digest(conn, name, table.columns)
        results[name] = {
            "source_rows": expected.rows,
            "target_rows": actual.rows,
            "source_sha256": expected.hex,
            "target_sha256": actual.hex,
            "equal": expected.rows == actual.rows
            and expected.hex == actual.hex,
            "sequences": sequences,
        }
    checks: dict[str, Any] = {}
    if options.service.name == "execution":
        checks["execution"] = check_execution(source, conn, options.vault_key)
    passed = all(r["equal"] for r in results.values()) and all(
        c["passed"] for c in checks.values()
    )
    return {"tables": results, "checks": checks, "passed": passed}


def _hashed(
    rows: Iterable[tuple[object, ...]], digest: Digest
) -> Iterator[tuple[object, ...]]:
    """Adds every row to a digest on its way to the target.

    Args:
        rows: Source rows.
        digest: Digest of the source table.

    Yields:
        The same rows.
    """
    for row in rows:
        digest.add(row)
        yield row


# --- Command line ------------------------------------------------------------


def _vault_key(name: str | None) -> bytes | None:
    """Reads the vault master key from an environment variable.

    Args:
        name: Variable name, or ``None``.

    Returns:
        The 32-byte key, or ``None``.

    Raises:
        MigrationError: When the variable is unset or not a base64 key.
    """
    if name is None:
        return None
    raw = os.environ.get(name, "")
    try:
        key = base64.b64decode(raw, validate=True)
    except binascii.Error as err:
        raise MigrationError(f"{name} is not base64") from err
    if len(key) != 32:
        raise MigrationError(f"{name} must hold base64 of exactly 32 bytes")
    return key


def parse_args(
    argv: Sequence[str] | None = None,
) -> tuple[Options, pathlib.Path | None]:
    """Parses the command line.

    Args:
        argv: Arguments without the program name; ``None`` reads sys.argv.

    Returns:
        Options, and the report file if one was asked for.

    Raises:
        MigrationError: When there is no target or no valid vault key.
    """
    parser = argparse.ArgumentParser(
        description=(__doc__ or "").splitlines()[0],
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument("service", choices=sorted(SERVICES))
    parser.add_argument("--source", required=True, type=pathlib.Path)
    parser.add_argument(
        "--target",
        default=os.environ.get("JOSEPH_DATABASE_URL"),
        help="PostgreSQL URL (default: JOSEPH_DATABASE_URL, as the "
        "service's container sets it); "
        "?options=-c%%20search_path%%3D<schema> selects a schema",
    )
    parser.add_argument(
        "--replace",
        action="store_true",
        help="drop the service's tables in the target and copy again",
    )
    parser.add_argument(
        "--verify-only",
        action="store_true",
        help="compare an existing copy with the source, write nothing",
    )
    parser.add_argument("--allow-other-sessions", action="store_true")
    parser.add_argument(
        "--vault-key-env",
        metavar="NAME",
        help="execution: variable holding JOSEPH_VAULT_MASTER_KEY; every "
        "envelope must open with it",
    )
    parser.add_argument("--report", type=pathlib.Path)
    args = parser.parse_args(argv)
    if not args.target:
        raise MigrationError("give --target or set JOSEPH_DATABASE_URL")
    return Options(
        service=SERVICES[args.service],
        source=args.source,
        target=args.target,
        replace=args.replace,
        verify_only=args.verify_only,
        allow_other_sessions=args.allow_other_sessions,
        vault_key=_vault_key(args.vault_key_env),
    ), args.report


def main(argv: Sequence[str] | None = None) -> int:
    """Runs the migration.

    Args:
        argv: Arguments without the program name.

    Returns:
        0 when every check passed, 1 when one failed, 2 when refused.
    """
    try:
        options, report_path = parse_args(argv)
        report = migrate(options)
    except MigrationError as err:
        sys.stderr.write(f"sqlite_to_postgres: refused: {err}\n")
        return 2
    text = json.dumps(report, indent=1, sort_keys=True) + "\n"
    if report_path is not None:
        report_path.write_text(text, encoding="utf-8")
    sys.stdout.write(text)
    if not report["passed"]:
        sys.stderr.write(
            "sqlite_to_postgres: verification failed; rolled back\n"
        )
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
