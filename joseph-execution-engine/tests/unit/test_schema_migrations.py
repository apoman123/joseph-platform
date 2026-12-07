# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Tests of the Execution database's versioned migrations.

The shared runner (``adapters/persistence/schema_migrations.py``, a copy of
the Market package's module) is tested in the Market suite and the Rust
crate ``crates/schema-migrations``; these cases check the Execution
catalog: it creates exactly the tables the repositories use, keeps the
audit table append-only, adopts a database from before versioning, and
the service refuses a newer one. They run on SQLite and, with
``JOSEPH_TEST_POSTGRES_URL``, on PostgreSQL.
"""

from __future__ import annotations

import os
import pathlib
import uuid
from collections.abc import Iterator

import pytest
import sqlalchemy as sa
from sqlalchemy import pool as sa_pool

from joseph_execution.adapters.persistence import schema
from joseph_execution.adapters.persistence import schema_migrations as sm
from joseph_execution.adapters.persistence import sql

_AUDIT_ROW = (
    "INSERT INTO audit_events (event_id, tenant_id, account_id, actor, "
    "action, entity_type, entity_id, trace_id, ts_ms, payload, prev_hash, "
    "hash) VALUES ('e1', 't', NULL, 'a', 'x', 'y', 'z', 'tr', 1, '{}', "
    "'p', 'h')"
)

# The triggers the services created before versioning.
_LEGACY_TRIGGERS = {
    "sqlite": (
        """CREATE TRIGGER IF NOT EXISTS audit_no_update BEFORE UPDATE ON
    audit_events BEGIN SELECT RAISE(ABORT, 'audit log is append-only'); END""",
        """CREATE TRIGGER IF NOT EXISTS audit_no_delete BEFORE DELETE ON
    audit_events BEGIN SELECT RAISE(ABORT, 'audit log is append-only'); END""",
    ),
    "postgresql": (
        """CREATE OR REPLACE FUNCTION audit_append_only() RETURNS trigger
    LANGUAGE plpgsql AS $$ BEGIN
    RAISE EXCEPTION 'audit log is append-only'; END $$""",
        """CREATE OR REPLACE TRIGGER audit_no_update BEFORE UPDATE ON
    audit_events FOR EACH ROW EXECUTE FUNCTION audit_append_only()""",
        """CREATE OR REPLACE TRIGGER audit_no_delete BEFORE DELETE ON
    audit_events FOR EACH ROW EXECUTE FUNCTION audit_append_only()""",
        """CREATE OR REPLACE TRIGGER audit_no_truncate BEFORE TRUNCATE ON
    audit_events FOR EACH STATEMENT EXECUTE FUNCTION audit_append_only()""",
    ),
}


@pytest.fixture(params=["sqlite", "postgresql"])
def bare_engine(
    request: pytest.FixtureRequest,
    tmp_path: pathlib.Path,
    postgres_harness: str | None,
) -> Iterator[sa.Engine]:
    """Provides an empty, unmigrated database per backend.

    Args:
        request: Selects the backend.
        tmp_path: Directory of the SQLite file.
        postgres_harness: PostgreSQL admin URL, or ``None``.

    Yields:
        Its engine.
    """
    if request.param == "sqlite":
        engine = sa.create_engine(f"sqlite:///{tmp_path / 'execution.db'}")
        yield engine
        engine.dispose()
        return
    if postgres_harness is None:
        pytest.skip("JOSEPH_TEST_POSTGRES_URL is unset")
    name = f"joseph_pytest_{os.getpid()}_{uuid.uuid4().hex[:12]}"
    admin = sa.create_engine(postgres_harness, poolclass=sa_pool.NullPool)
    with admin.begin() as conn:
        conn.execute(sa.text(f"CREATE SCHEMA {name}"))
    separator = "&" if "?" in postgres_harness else "?"
    engine = sa.create_engine(
        f"{postgres_harness}{separator}options=-c%20search_path%3D{name}"
    )
    try:
        yield engine
    finally:
        engine.dispose()
        with admin.begin() as conn:
            conn.execute(sa.text(f"DROP SCHEMA {name} CASCADE"))
        admin.dispose()


def _assert_append_only(engine: sa.Engine) -> None:
    """Checks that audit rows can be added but never changed or removed.

    Args:
        engine: Migrated database.
    """
    with engine.begin() as conn:
        conn.execute(sa.text(_AUDIT_ROW))
    statements = [
        "UPDATE audit_events SET actor = 'b'",
        "DELETE FROM audit_events",
    ]
    if engine.dialect.name == "postgresql":
        statements.append("TRUNCATE audit_events")
    for statement in statements:
        with (
            pytest.raises(sa.exc.DBAPIError, match="append-only"),
            engine.begin() as conn,
        ):
            conn.execute(sa.text(statement))


def test_catalog_creates_the_repository_tables(bare_engine: sa.Engine) -> None:
    """The baseline creates every table the repositories use, as defined."""
    catalog = sql.migrations()
    assert catalog.component == "execution"
    outcome = sql.migrate(bare_engine)
    assert outcome == sm.Outcome(0, catalog.latest, stamped=False)
    inspector = sa.inspect(bare_engine)
    assert set(inspector.get_table_names()) == set(schema.METADATA.tables) | {
        sm.LEDGER_TABLE
    }
    for name, table in schema.METADATA.tables.items():
        columns = [c["name"] for c in inspector.get_columns(name)]
        assert columns == [c.name for c in table.columns], name
        indexes = {i["name"] for i in inspector.get_indexes(name)}
        assert {i.name for i in table.indexes} <= indexes, name
    _assert_append_only(bare_engine)


def test_adopts_a_database_from_before_versioning(
    bare_engine: sa.Engine,
) -> None:
    """Old tables and rows are kept, stamped, and still append-only."""
    schema.METADATA.create_all(bare_engine)
    with bare_engine.begin() as conn:
        for statement in _LEGACY_TRIGGERS[bare_engine.dialect.name]:
            conn.exec_driver_sql(statement)
        conn.execute(sa.text(_AUDIT_ROW.replace("'e1'", "'old'")))
    outcome = sql.migrate(bare_engine)
    assert outcome.stamped
    with bare_engine.connect() as conn:
        kind: str = conn.execute(
            sa.text("SELECT kind FROM joseph_schema_migrations")
        ).scalar_one()
        kept = conn.execute(sa.text("SELECT event_id FROM audit_events"))
        assert [row[0] for row in kept] == ["old"]
    assert kind == "stamped"
    _assert_append_only(bare_engine)


def test_create_engine_refuses_a_newer_database(
    tmp_path: pathlib.Path,
) -> None:
    """The service does not start on a database from a newer release."""
    url = f"sqlite:///{tmp_path / 'execution.db'}"
    engine = sql.create_engine(url)
    with engine.begin() as conn:
        conn.execute(
            sa.text(
                "INSERT INTO joseph_schema_migrations VALUES ('execution', "
                ":version, 'future', 'x', 'applied', 1, 'test')"
            ),
            {"version": sql.migrations().latest + 1},
        )
    engine.dispose()
    with pytest.raises(sm.NewerSchemaError, match="newer than version"):
        sql.create_engine(url)
