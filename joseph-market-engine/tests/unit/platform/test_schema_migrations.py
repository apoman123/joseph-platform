# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Tests of the versioned schema migrations of the Market database.

The runner cases use a three-version catalog: the ladder from every
version, baseline adoption, the newer-schema, checksum, wrong-database and
gap guards, rollback of a failed migration and concurrent migrators. The
Market cases check the shipped catalog against the adapters' table
definitions. Every case runs on SQLite and, with
``JOSEPH_TEST_POSTGRES_URL``, on PostgreSQL. The Rust crate
``crates/schema-migrations`` runs the same cases, and its cross-runtime
tests compare both runtimes' databases.
"""

from __future__ import annotations

import importlib
import os
import pathlib
import threading
import uuid
from collections.abc import Iterator

import pytest
import sqlalchemy as sa
from sqlalchemy import pool as sa_pool

from joseph.platform import db
from joseph.platform import schema_migrations as sm
from joseph.scripts import models

_V1 = """-- test baseline
CREATE TABLE IF NOT EXISTS items (
\tid VARCHAR(16) NOT NULL,
\tqty INTEGER NOT NULL,
\tPRIMARY KEY (id)
);

CREATE INDEX IF NOT EXISTS ix_items_qty ON items (qty);

CREATE TABLE IF NOT EXISTS notes (
\tbody TEXT
);
"""
_V2 = "ALTER TABLE items ADD COLUMN label TEXT;\n"
_V3 = """CREATE TABLE extras (
\tid VARCHAR(16) NOT NULL
);

UPDATE items SET label = 'none' WHERE label IS NULL;
"""


def _migration(version: int, name: str, sql: str) -> sm.Migration:
    """Builds a migration with the same SQL on both dialects.

    Args:
        version: Version number.
        name: Migration name.
        sql: File text.

    Returns:
        The migration.
    """
    return sm.Migration(version, name, {"sqlite": sql, "postgresql": sql})


CATALOG = sm.Catalog(
    "test",
    (
        _migration(1, "baseline", _V1),
        _migration(2, "item_label", _V2),
        _migration(3, "extras", _V3),
    ),
)

_RUST_TABLES = {
    "backtest_runs",
    "candle_cache",
    "candle_cache_coverage",
    "instrument_catalog",
}
_SCHEMA_MODULES = (
    "joseph.platform.db",
    "joseph.mcp.auth",
    "joseph.scripts.repository",
    "joseph.scripts.jobs",
    "joseph.scripts.activations",
    "joseph.scripts.multi_runs",
    "joseph.market_data.adapters.bar_archive_sql",
    "joseph.market_data.adapters.trade_archive_sql",
    "joseph.signals.adapters.sql",
    "joseph.alerts.adapters.sql",
    "joseph.watchlists.service",
    "joseph.instrument_groups.store",
    "joseph.workspaces.sql",
    "joseph.screening.setups",
)


class _Databases:
    """Creates empty databases on one backend and removes them afterwards.

    Attributes:
        dialect: ``sqlite`` or ``postgresql``.
    """

    def __init__(
        self, dialect: str, tmp_path: pathlib.Path, admin: str | None
    ) -> None:
        """Initializes the factory.

        Args:
            dialect: ``sqlite`` or ``postgresql``.
            tmp_path: Directory of SQLite files.
            admin: PostgreSQL admin URL (PostgreSQL only).
        """
        self.dialect = dialect
        self._tmp = tmp_path
        self._admin = admin
        self._engines: list[sa.Engine] = []
        self._schemas: list[str] = []

    def new(self) -> sa.Engine:
        """Creates an empty database without migrating it.

        Returns:
            Its engine; SQLite waits up to 10 s for another writer.
        """
        name = f"joseph_pytest_{os.getpid()}_{uuid.uuid4().hex[:12]}"
        if self.dialect == "sqlite":
            engine = sa.create_engine(
                f"sqlite:///{self._tmp / name}.db",
                connect_args={"timeout": 10, "check_same_thread": False},
            )
        else:
            assert self._admin is not None
            admin = sa.create_engine(self._admin, poolclass=sa_pool.NullPool)
            with admin.begin() as conn:
                conn.execute(sa.text(f"CREATE SCHEMA {name}"))
            admin.dispose()
            self._schemas.append(name)
            separator = "&" if "?" in self._admin else "?"
            engine = sa.create_engine(
                f"{self._admin}{separator}options=-c%20search_path%3D{name}"
            )
        self._engines.append(engine)
        return engine

    def close(self) -> None:
        """Disposes every engine and drops every schema."""
        for engine in self._engines:
            engine.dispose()
        if self._admin and self._schemas:
            admin = sa.create_engine(self._admin, poolclass=sa_pool.NullPool)
            with admin.begin() as conn:
                for schema in self._schemas:
                    conn.execute(sa.text(f"DROP SCHEMA {schema} CASCADE"))
            admin.dispose()


@pytest.fixture(params=["sqlite", "postgresql"])
def databases(
    request: pytest.FixtureRequest,
    tmp_path: pathlib.Path,
    postgres_databases: str | None,
) -> Iterator[_Databases]:
    """Provides a database factory per backend.

    Args:
        request: Selects the backend.
        tmp_path: Directory of SQLite files.
        postgres_databases: PostgreSQL admin URL, or ``None``.

    Yields:
        The factory.
    """
    if request.param == "postgresql" and postgres_databases is None:
        pytest.skip("JOSEPH_TEST_POSTGRES_URL is unset")
    factory = _Databases(request.param, tmp_path, postgres_databases)
    try:
        yield factory
    finally:
        factory.close()


def _run(engine: sa.Engine, catalog: sm.Catalog = CATALOG) -> sm.Outcome:
    """Migrates with the test runtime name.

    Args:
        engine: Database.
        catalog: Migrations.

    Returns:
        The outcome.
    """
    return sm.migrate(engine, catalog, "python test", now_ms=1_000)


def _ledger(engine: sa.Engine) -> list[tuple[int, str]]:
    """Reads ``(version, kind)`` of every ledger row.

    Args:
        engine: Database.

    Returns:
        The rows in version order.
    """
    with engine.connect() as conn:
        rows = conn.execute(
            sa.text(
                "SELECT version, kind FROM joseph_schema_migrations "
                "ORDER BY version"
            )
        )
        return [(int(row[0]), str(row[1])) for row in rows]


def _shape(engine: sa.Engine) -> dict[str, object]:
    """Describes tables, columns and indexes for comparisons.

    Args:
        engine: Database.

    Returns:
        Table name to ``(columns, indexes)``.
    """
    inspector = sa.inspect(engine)
    return {
        table: (
            [
                (c["name"], str(c["type"]), c["nullable"])
                for c in inspector.get_columns(table)
            ],
            sorted(
                (i["name"] or "", tuple(i["column_names"]))
                for i in inspector.get_indexes(table)
            ),
        )
        for table in sorted(inspector.get_table_names())
    }


def test_splits_and_checksums_like_rust() -> None:
    """Statement splitting, checksums and baseline columns match Rust."""
    sql = (
        "-- header\nCREATE TABLE a (\n\tid INTEGER\n);\n\n"
        "CREATE TRIGGER t BEFORE UPDATE ON a\n    "
        "BEGIN SELECT RAISE(ABORT, 'no'); END;\r\n  -- note\n;\n"
    )
    assert sm.split_statements(sql) == [
        "CREATE TABLE a (\n\tid INTEGER\n)",
        "CREATE TRIGGER t BEFORE UPDATE ON a\n    "
        "BEGIN SELECT RAISE(ABORT, 'no'); END",
    ]
    with pytest.raises(ValueError, match="semicolon"):
        sm.split_statements("SELECT 1")
    assert sm.checksum("a;\r\nb;\n") == sm.checksum("a;\nb;\n")
    assert sm.checksum("") == (
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    )
    tables = sm.baseline_tables(
        "CREATE TABLE IF NOT EXISTS orders (\n\tid VARCHAR(64) NOT NULL,\n"
        "\tversion INTEGER NOT NULL,\n\tPRIMARY KEY (id),\n"
        "\tCONSTRAINT uq UNIQUE (version),\n\tUNIQUE (id)\n);\n"
        "CREATE INDEX IF NOT EXISTS ix ON orders (version);\n"
        "create table plain(\n\tx TEXT\n);\n"
    )
    assert tables == [("orders", ["id", "version"]), ("plain", ["x"])]


def test_validates_a_catalog() -> None:
    """Versions run from 1 without gaps and names are snake case."""
    CATALOG.validate()
    assert CATALOG.latest == 3
    assert CATALOG.up_to(1).latest == 1
    with pytest.raises(sm.InvalidMigrationError):
        CATALOG.up_to(0).validate()
    with pytest.raises(sm.InvalidMigrationError):
        sm.Catalog("test", CATALOG.migrations[1:]).validate()
    with pytest.raises(sm.InvalidMigrationError):
        sm.Catalog("test", (_migration(1, "Bad-Name", _V1),)).validate()


def test_creates_a_new_database_once(databases: _Databases) -> None:
    """A new database reaches the newest version; a rerun does nothing."""
    engine = databases.new()
    assert _run(engine) == sm.Outcome(0, 3, stamped=False)
    assert _run(engine) == sm.Outcome(3, 3, stamped=False)
    assert _ledger(engine) == [(1, "applied"), (2, "applied"), (3, "applied")]


def test_upgrades_from_every_version(databases: _Databases) -> None:
    """Every older version upgrades, keeps its rows, equals a new one."""
    reference = databases.new()
    _run(reference)
    expected = _shape(reference)
    for version in range(CATALOG.latest + 1):
        engine = databases.new()
        if version:
            _run(engine, CATALOG.up_to(version))
            with engine.begin() as conn:
                conn.execute(
                    sa.text("INSERT INTO items (id, qty) VALUES ('kept', 7)")
                )
        outcome = _run(engine)
        assert (outcome.from_version, outcome.to_version) == (version, 3)
        assert _shape(engine) == expected, version
        if version:
            with engine.connect() as conn:
                row = conn.execute(sa.text("SELECT id, label FROM items")).one()
            assert tuple(row) == ("kept", "none" if version < 3 else None)


def test_adopts_an_unversioned_baseline_database(
    databases: _Databases,
) -> None:
    """Existing baseline tables are stamped, kept and completed."""
    engine = databases.new()
    with engine.begin() as conn:
        conn.execute(
            sa.text(
                "CREATE TABLE items (id VARCHAR(16) NOT NULL, "
                "qty INTEGER NOT NULL, PRIMARY KEY (id))"
            )
        )
        conn.execute(sa.text("INSERT INTO items (id, qty) VALUES ('old', 1)"))
    assert _run(engine) == sm.Outcome(0, 3, stamped=True)
    assert _ledger(engine)[0] == (1, "stamped")
    assert {"items", "notes", "extras"} <= set(
        sa.inspect(engine).get_table_names()
    )
    with engine.connect() as conn:
        assert conn.execute(sa.text("SELECT label FROM items")).scalar() == (
            "none"
        )


def test_refuses_an_unversioned_database_that_differs(
    databases: _Databases,
) -> None:
    """A table with other columns is refused and nothing is written."""
    engine = databases.new()
    with engine.begin() as conn:
        conn.execute(
            sa.text(
                "CREATE TABLE items (id VARCHAR(16) NOT NULL, weight INTEGER)"
            )
        )
    with pytest.raises(sm.NotBaselineError) as caught:
        _run(engine)
    assert str(caught.value) == (
        "the test database has no schema version and its table items does "
        'not match the baseline (missing columns ["qty"], unexpected columns '
        '["weight"]); it was not created by a release this one can adopt'
    )
    assert "notes" not in sa.inspect(engine).get_table_names()


def test_refuses_a_newer_database(databases: _Databases) -> None:
    """An older release refuses a database a newer one migrated."""
    engine = databases.new()
    _run(engine)
    with pytest.raises(sm.NewerSchemaError) as caught:
        _run(engine, CATALOG.up_to(1))
    assert str(caught.value).startswith(
        "the test database is at schema version 3, newer than version 1, "
        "the newest this release knows"
    )


def test_refuses_an_edited_migration(databases: _Databases) -> None:
    """A changed applied file is refused before any work."""
    engine = databases.new()
    _run(engine, CATALOG.up_to(2))
    edited = sm.Catalog(
        "test",
        (
            CATALOG.migrations[0],
            _migration(
                2, "item_label", "ALTER TABLE items ADD COLUMN label TEXT;\n\n"
            ),
            CATALOG.migrations[2],
        ),
    )
    with pytest.raises(sm.ChecksumMismatchError, match="migration 2"):
        _run(engine, edited)
    assert len(_ledger(engine)) == 2


def test_refuses_another_database_and_a_gap(databases: _Databases) -> None:
    """Another component's ledger and a missing version are refused."""
    engine = databases.new()
    _run(engine)
    with pytest.raises(sm.WrongDatabaseError, match="holds the test schema"):
        _run(engine, sm.Catalog("other", CATALOG.migrations))
    with engine.begin() as conn:
        conn.execute(
            sa.text("DELETE FROM joseph_schema_migrations WHERE version = 2")
        )
    with pytest.raises(sm.LedgerGapError, match="version 2 is missing"):
        _run(engine)


def test_rolls_back_a_failed_migration(databases: _Databases) -> None:
    """A failing statement leaves neither its migration nor a ledger row."""
    engine = databases.new()
    broken = sm.Catalog(
        "test",
        (
            CATALOG.migrations[0],
            _migration(
                2,
                "broken",
                "CREATE TABLE half (id TEXT);\n"
                "INSERT INTO missing_table VALUES (1);\n",
            ),
        ),
    )
    with pytest.raises(
        sm.MigrationFailedError,
        match=r"^test migration 2 \(broken\) failed and was rolled back: ",
    ):
        _run(engine, broken)
    assert _ledger(engine) == [(1, "applied")]
    assert "half" not in sa.inspect(engine).get_table_names()


def test_concurrent_migrators_apply_each_version_once(
    databases: _Databases,
) -> None:
    """Services starting together migrate once under the lock."""
    engine = databases.new()
    outcomes: list[sm.Outcome] = []
    failures: list[BaseException] = []

    def migrate_one() -> None:
        """Migrates on its own engine and records the outcome."""
        other = sa.create_engine(
            engine.url,
            connect_args=(
                {"timeout": 10, "check_same_thread": False}
                if databases.dialect == "sqlite"
                else {}
            ),
            poolclass=sa_pool.NullPool,
        )
        try:
            outcomes.append(_run(other))
        except Exception as err:  # noqa: BLE001 - reported by the test.
            failures.append(err)
        finally:
            other.dispose()

    threads = [threading.Thread(target=migrate_one) for _ in range(6)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    assert not failures
    assert all(outcome.to_version == 3 for outcome in outcomes)
    assert len(_ledger(engine)) == 3


def test_market_catalog_matches_the_adapters(databases: _Databases) -> None:
    """The baseline creates every adapter table with its columns."""
    catalog = db.migrations()
    assert catalog.component == "market"
    assert catalog.migrations[0].file_name == "0001_baseline.sql"
    engine = databases.new()
    assert db.migrate(engine).to_version == catalog.latest
    inspector = sa.inspect(engine)
    tables = set(inspector.get_table_names())
    defined: dict[str, sa.Table] = {}
    for module in _SCHEMA_MODULES:
        defined.update(importlib.import_module(module).METADATA.tables)
    assert tables == set(defined) | _RUST_TABLES | {sm.LEDGER_TABLE}
    for name, table in defined.items():
        columns = [c["name"] for c in inspector.get_columns(name)]
        assert columns == [c.name for c in table.columns], name
        indexes = {i["name"] for i in inspector.get_indexes(name)}
        assert {i.name for i in table.indexes} <= indexes, name


def test_create_engine_refuses_a_newer_database(
    tmp_path: pathlib.Path,
) -> None:
    """The service does not start on a database from a newer release."""
    url = f"sqlite:///{tmp_path / 'market.db'}"
    engine = db.create_engine(url)
    with engine.begin() as conn:
        conn.execute(
            sa.text(
                "INSERT INTO joseph_schema_migrations VALUES ('market', "
                ":version, 'future', 'x', 'applied', 1, 'test')"
            ),
            {"version": db.migrations().latest + 1},
        )
    engine.dispose()
    with pytest.raises(sm.NewerSchemaError, match="newer than version"):
        db.create_engine(url)


def test_alert_jobs_gain_their_new_fields(databases: _Databases) -> None:
    """Version 2 appends the new alert job fields as pydantic writes them."""
    engine = databases.new()
    _run(engine, db.migrations().up_to(1))
    old = (
        '{"script_id":"builtin:channel","version":0,'
        '"instrument_id":"mock:perp:BTCUSD","tf":"1m",'
        '"inputs":{"lower":0},"subscription_ids":[],"enabled":true,'
        '"history_bars":20,"job_id":"j1","created_at_ms":1,'
        '"last_processed_ms":2,"last_error":null,"last_checked_ms":null,'
        '"emitted":3,"source_hash":"abc","title":"Channel"}'
    )
    scan = '{"job_id":"s1"}'
    with engine.begin() as conn:
        for job_id, kind, body in (("j1", "alert", old), ("s1", "scan", scan)):
            conn.execute(
                sa.text(
                    "INSERT INTO python_script_jobs VALUES "
                    "('t1', :job_id, :kind, :body)"
                ),
                {"job_id": job_id, "kind": kind, "body": body},
            )
    assert _run(engine, db.migrations().up_to(2)).to_version == 2
    with engine.connect() as conn:
        bodies = {
            str(row[0]): str(row[1])
            for row in conn.execute(
                sa.text("SELECT job_id, body_json FROM python_script_jobs")
            )
        }
    job = models.AlertJob.model_validate_json(bodies["j1"])
    assert bodies["j1"] == job.model_dump_json()
    assert bodies["s1"] == scan
    assert (job.condition, job.frequency, job.state) == (
        "script",
        "once_per_bar_close",
        "active",
    )
    assert (job.emitted, job.expires_ms, job.message) == (3, None, "")
