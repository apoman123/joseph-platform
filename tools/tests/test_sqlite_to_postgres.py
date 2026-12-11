# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Tests of tools/sqlite_to_postgres.py on a real PostgreSQL server.

They need ``JOSEPH_TEST_POSTGRES_URL`` (a ``postgres://`` URL) and run in a
service's environment: the Execution cases with
``uv run --project joseph-execution-engine``, the Market cases with
``uv run --project joseph-market-engine``; the other service's cases are
skipped. Sources are the committed databases written by the Python
services (``crates/execution-engine/tests/fixtures/python-execution.sql``
and ``crates/market-store/fixtures/python-market.sql``). Each test gets a
fresh PostgreSQL schema, dropped afterwards.
"""

# ruff: noqa: S101
# (pytest asserts; the services' configurations exempt only their own tests/.)

from __future__ import annotations

import base64
import fcntl
import importlib.util
import os
import pathlib
import sqlite3
import sys
import uuid
from collections.abc import Iterator
from typing import Any

import pytest
import sqlalchemy as sa
from sqlalchemy import pool as sa_pool

REPO = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools"))

import sqlite_to_postgres as tool  # noqa: E402 - needs the path above.

SERVER = os.environ.get("JOSEPH_TEST_POSTGRES_URL", "")
EXECUTION_SQL = (
    REPO / "crates/execution-engine/tests/fixtures/python-execution.sql"
)
MARKET_SQL = REPO / "crates/market-store/fixtures/python-market.sql"
LEDGER = "joseph_schema_migrations"
"""Ledger table of the versioned migrations."""
VAULT_KEY = b"k" * 32
"""Vault master key of the Python test harness that sealed the fixture."""
# A table of the Rust Market service as releases before versioned
# migrations created it in a SQLite database the Python service had made.
RUST_CANDLE_CACHE = """CREATE TABLE IF NOT EXISTS candle_cache_coverage (
\tinstrument_id VARCHAR(96) NOT NULL,
\tprovider VARCHAR(32) NOT NULL,
\ttimeframe VARCHAR(8) NOT NULL,
\tprice_adjustment VARCHAR(8) NOT NULL,
\tbasis_epoch_ms BIGINT NOT NULL,
\tfrom_ms BIGINT NOT NULL,
\tto_ms BIGINT NOT NULL,
\tPRIMARY KEY (instrument_id, provider, timeframe, price_adjustment,
\t\tbasis_epoch_ms, from_ms)
)"""
# A table no migration creates.
UNKNOWN_TABLE = "CREATE TABLE operator_notes (note TEXT NOT NULL)"

pytestmark = pytest.mark.skipif(
    not SERVER, reason="JOSEPH_TEST_POSTGRES_URL is unset"
)
needs_execution = pytest.mark.skipif(
    importlib.util.find_spec("joseph_execution") is None,
    reason="run in the Execution service's environment",
)
needs_market = pytest.mark.skipif(
    importlib.util.find_spec("joseph") is None,
    reason="run in the Market service's environment",
)


@pytest.fixture
def target() -> Iterator[str]:
    """Creates a fresh schema and yields a URL selecting it.

    Yields:
        ``postgresql+psycopg://`` URL with that ``search_path``.
    """
    admin_url = tool.postgres_url(SERVER)
    schema = f"mig_{uuid.uuid4().hex[:12]}"
    admin = sa.create_engine(admin_url, poolclass=sa_pool.NullPool)
    with admin.begin() as conn:
        conn.execute(sa.text(f"CREATE SCHEMA {schema}"))
    separator = "&" if "?" in admin_url else "?"
    yield f"{admin_url}{separator}options=-c%20search_path%3D{schema}"
    with admin.begin() as conn:
        conn.execute(sa.text(f"DROP SCHEMA {schema} CASCADE"))
    admin.dispose()


def _sqlite(path: pathlib.Path, script: pathlib.Path) -> pathlib.Path:
    """Builds a SQLite database from a dump, in WAL mode like the services.

    Args:
        path: Database file to create.
        script: SQL dump.

    Returns:
        The database file.
    """
    conn = sqlite3.connect(path)
    conn.execute("PRAGMA journal_mode=WAL")
    conn.executescript(script.read_text(encoding="utf-8"))
    conn.close()
    return path


def _options(
    service: str, source: pathlib.Path, url: str, **changes: Any
) -> tool.Options:
    """Returns migration options for a test.

    Args:
        service: ``execution`` or ``market``.
        source: SQLite database.
        url: Target URL.
        **changes: Option overrides.

    Returns:
        Options.
    """
    options = tool.Options(
        service=tool.SERVICES[service],
        source=source,
        target=url,
        allow_other_sessions=True,
    )
    for name, value in changes.items():
        setattr(options, name, value)
    return options


def _count(url: str, table: str) -> int:
    """Counts a target table's rows.

    Args:
        url: Target URL.
        table: Table name.

    Returns:
        Row count.
    """
    engine = sa.create_engine(url, poolclass=sa_pool.NullPool)
    with engine.connect() as conn:
        count = conn.execute(sa.text(f"SELECT count(*) FROM {table}"))  # noqa: S608 - test table names.
        result = int(count.scalar_one())
    engine.dispose()
    return result


def _tables(url: str) -> set[str]:
    """Lists the tables of a target schema.

    Args:
        url: Target URL.

    Returns:
        Table names.
    """
    engine = sa.create_engine(url, poolclass=sa_pool.NullPool)
    with engine.connect() as conn:
        names = tool.existing_tables(conn)
    engine.dispose()
    return names


def _schema(url: str) -> dict[str, Any]:
    """Describes the tables, indexes and triggers of a target schema.

    Args:
        url: Target URL.

    Returns:
        Columns per table, index definitions and trigger names.
    """
    engine = sa.create_engine(url, poolclass=sa_pool.NullPool)
    with engine.connect() as conn:
        columns = conn.execute(
            sa.text(
                "SELECT table_name, column_name, data_type, "
                "character_maximum_length, is_nullable, "
                "column_default IS NOT NULL FROM information_schema.columns "
                "WHERE table_schema = current_schema() ORDER BY 1, 2"
            )
        ).all()
        indexes = conn.execute(
            sa.text(
                "SELECT indexname, regexp_replace(indexdef, ' ON \\S+\\.', "
                "' ON ') FROM pg_indexes WHERE schemaname = current_schema() "
                "ORDER BY 1"
            )
        ).all()
        triggers = conn.execute(
            sa.text(
                "SELECT tgname FROM pg_trigger t JOIN pg_class c ON "
                "c.oid = t.tgrelid JOIN pg_namespace n ON n.oid = "
                "c.relnamespace WHERE NOT tgisinternal AND n.nspname = "
                "current_schema() ORDER BY 1"
            )
        ).all()
    engine.dispose()
    return {
        "columns": [tuple(r) for r in columns],
        "indexes": [tuple(r) for r in indexes],
        "triggers": [tuple(r) for r in triggers],
    }


@needs_execution
def test_execution_copy_keeps_chains_envelopes_and_schema(
    tmp_path: pathlib.Path, target: str
) -> None:
    """Every row, chain and envelope arrives in the service's own schema.

    Starting the service on the copy then changes nothing.
    """
    source = _sqlite(tmp_path / "execution.db", EXECUTION_SQL)
    report = tool.migrate(
        _options("execution", source, target, vault_key=VAULT_KEY)
    )

    assert report["passed"] and report["committed"]
    assert report["tables"]["audit_events"]["target_rows"] == 51
    assert report["tables"]["orders"]["target_rows"] == 13
    assert all(t["equal"] for t in report["tables"].values())
    assert report["tables"]["audit_events"]["sequences"]
    checks = report["checks"]["execution"]
    assert checks["audit_chains"]["target_valid"]
    assert checks["audit_chains"]["equal_to_source"]
    assert checks["audit_triggers"] == sorted(tool._AUDIT_TRIGGERS)
    assert checks["vault_envelopes"] == {
        "count": 1,
        "identical": True,
        "malformed": [],
        "opened": 1,
        "failed_to_open": [],
    }
    assert report["schema"]["sqlite_user_version"] == 0
    assert report["schema"]["version"] == 1
    assert report["checks"]["schema_version"] == {
        "source": 1,
        "target": 1,
        "passed": True,
    }

    # The service creates exactly this schema on an empty database, and
    # starting it on the copy changes nothing.
    sql = pytest.importorskip("joseph_execution.adapters.persistence.sql")
    copied = _schema(target)
    fresh_url = target.replace("search_path%3Dmig_", "search_path%3Dfresh_")
    fresh_schema = fresh_url.rsplit("%3D", 1)[1]
    admin = sa.create_engine(tool.postgres_url(SERVER))
    with admin.begin() as conn:
        conn.execute(sa.text(f"CREATE SCHEMA {fresh_schema}"))
    try:
        sql.create_engine(fresh_url).dispose()
        assert _schema(fresh_url) == copied
        sql.create_engine(target).dispose()
        assert _schema(target) == copied
    finally:
        with admin.begin() as conn:
            conn.execute(sa.text(f"DROP SCHEMA {fresh_schema} CASCADE"))
        admin.dispose()

    # The audit table stays append-only, and new rows continue the keys.
    engine = sa.create_engine(target, poolclass=sa_pool.NullPool)
    with engine.connect() as conn, pytest.raises(sa.exc.DBAPIError):
        conn.execute(sa.text("UPDATE audit_events SET actor = 'x'"))
    with engine.begin() as conn:
        next_seq: int = conn.execute(
            sa.text(
                "SELECT nextval(pg_get_serial_sequence('audit_events', 'seq'))"
            )
        ).scalar_one()
    engine.dispose()
    assert next_seq == 52


@needs_execution
def test_rerun_is_refused_until_replace(
    tmp_path: pathlib.Path, target: str
) -> None:
    """A second run refuses the filled target; --replace copies again."""
    source = _sqlite(tmp_path / "execution.db", EXECUTION_SQL)
    assert tool.migrate(_options("execution", source, target))["passed"]

    with pytest.raises(tool.MigrationError, match="already holds rows"):
        tool.migrate(_options("execution", source, target))

    verified = tool.migrate(
        _options("execution", source, target, verify_only=True)
    )
    assert verified["passed"]
    assert not verified["committed"]

    replaced = tool.migrate(_options("execution", source, target, replace=True))
    assert replaced["passed"]
    assert "audit_events" in replaced["schema"]["dropped"]
    assert _count(target, "audit_events") == 51


@needs_execution
def test_writer_locks_and_other_sessions_refuse(
    tmp_path: pathlib.Path, target: str
) -> None:
    """A running engine on either side, or another session, stops the run."""
    source = _sqlite(tmp_path / "execution.db", EXECUTION_SQL)
    lock_path = pathlib.Path(os.path.realpath(source) + ".writer-lock")
    fd = os.open(lock_path, os.O_RDWR | os.O_CREAT)
    os.write(fd, b"4242 rust")
    fcntl.flock(fd, fcntl.LOCK_EX)
    try:
        with pytest.raises(tool.MigrationError, match="4242 rust"):
            tool.migrate(_options("execution", source, target))
    finally:
        os.close(fd)

    engine = sa.create_engine(target, poolclass=sa_pool.NullPool)
    with engine.connect() as holder:
        holder.execute(sa.text(tool._EXECUTION_TARGET_LOCK))
        with pytest.raises(tool.MigrationError, match="writer lock"):
            tool.migrate(_options("execution", source, target))
        holder.rollback()
        holder.execute(sa.text("SELECT pg_advisory_unlock_all()"))
        with pytest.raises(tool.MigrationError, match="other sessions"):
            tool.migrate(
                _options(
                    "execution", source, target, allow_other_sessions=False
                )
            )
    engine.dispose()
    assert tool.migrate(_options("execution", source, target))["passed"]


@needs_execution
def test_failed_verification_and_changed_source_roll_back(
    tmp_path: pathlib.Path, target: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A copy that differs, or a source written meanwhile, leaves nothing."""
    source = _sqlite(tmp_path / "execution.db", EXECUTION_SQL)
    copy_rows = tool.copy_rows

    def lossy(conn: Any, table: str, columns: Any, rows: Any) -> int:
        rows = list(rows)
        return copy_rows(conn, table, columns, rows[:-1] if rows else rows)

    monkeypatch.setattr(tool, "copy_rows", lossy)
    report = tool.migrate(_options("execution", source, target))
    assert not report["passed"]
    assert not report["committed"]
    assert not report["tables"]["orders"]["equal"]
    monkeypatch.setattr(tool, "copy_rows", copy_rows)
    assert not _tables(target)

    sequences = tool.continue_sequences

    def writer(conn: Any, table: str) -> list[str]:
        if table == "accounts":
            other = sqlite3.connect(source)
            other.execute("UPDATE risk_limits SET updated_at_ms = 1")
            other.commit()
            other.close()
        return sequences(conn, table)

    monkeypatch.setattr(tool, "continue_sequences", writer)
    with pytest.raises(tool.MigrationError, match="source changed"):
        tool.migrate(_options("execution", source, target))
    assert not _tables(target)


@needs_execution
def test_execution_tool_refuses_a_market_database(
    tmp_path: pathlib.Path, target: str
) -> None:
    """The service argument must match the database."""
    source = _sqlite(tmp_path / "market.db", MARKET_SQL)
    with pytest.raises(tool.MigrationError, match="market database"):
        tool.migrate(_options("execution", source, target))


@needs_market
def test_market_copy_includes_rust_tables(
    tmp_path: pathlib.Path, target: str
) -> None:
    """Both runtimes' tables come from the migrations, others from DDL."""
    source = _sqlite(tmp_path / "market.db", MARKET_SQL)
    conn = sqlite3.connect(source)
    conn.execute(RUST_CANDLE_CACHE)
    conn.execute(
        "INSERT INTO candle_cache_coverage VALUES "
        "('binance:perp:BTCUSDT', 'binance', '1m', 'NONE', 0, 1, 2)"
    )
    conn.execute(UNKNOWN_TABLE)
    conn.execute("INSERT INTO operator_notes VALUES ('kept')")
    conn.commit()
    conn.close()
    # Sources are copied at this release's version: the service migrates
    # the old database (adopting its tables) before the copy.
    db = pytest.importorskip("joseph.platform.db")
    engine = sa.create_engine(f"sqlite:///{source}")
    assert db.migrate(engine).stamped
    engine.dispose()

    report = tool.migrate(_options("market", source, target))

    assert report["passed"] and report["committed"]
    assert report["schema"]["from_source_ddl"] == ["operator_notes"]
    assert report["tables"]["sparse_bars"]["target_rows"] == 2
    assert report["tables"]["candle_cache_coverage"]["target_rows"] == 1
    assert report["tables"]["operator_notes"]["target_rows"] == 1
    assert all(t["equal"] for t in report["tables"].values())
    assert "outbox" in report["schema"]["service_tables"]
    assert "candle_cache_coverage" in report["schema"]["service_tables"]
    # The Market service's other tables exist too, empty, and the ledger
    # carries the PostgreSQL checksums, so the service starts on the copy.
    assert _count(target, "strategy_activations") == 0
    assert _count(target, "instrument_catalog") == 0
    engine = sa.create_engine(target, poolclass=sa_pool.NullPool)
    assert db.migrate(engine).from_version == db.migrations().latest
    engine.dispose()


@needs_market
def test_versioned_sources_must_be_at_this_release(
    tmp_path: pathlib.Path, target: str
) -> None:
    """A migrated source copies; a newer or edited one is refused."""
    db = pytest.importorskip("joseph.platform.db")
    latest = db.migrations().latest
    source = _sqlite(tmp_path / "market.db", MARKET_SQL)
    engine = sa.create_engine(f"sqlite:///{source}")
    assert db.migrate(engine).stamped
    engine.dispose()

    report = tool.migrate(_options("market", source, target))
    assert report["passed"] and report["committed"]
    assert LEDGER not in report["tables"]
    assert report["checks"]["schema_version"]["target"] == latest
    assert _count(target, LEDGER) == latest

    conn = sqlite3.connect(source)
    conn.execute("UPDATE joseph_schema_migrations SET checksum = 'edited'")
    conn.commit()
    with pytest.raises(tool.MigrationError, match="must never change"):
        tool.migrate(_options("market", source, target, replace=True))
    conn.execute("DELETE FROM joseph_schema_migrations")
    # A complete ledger one version past this release.
    conn.executemany(
        "INSERT INTO joseph_schema_migrations VALUES "
        "('market', ?, ?, 'x', 'applied', 1, 't')",
        [(version, f"v{version}") for version in range(1, latest + 2)],
    )
    conn.commit()
    conn.close()
    with pytest.raises(
        tool.MigrationError, match=f"newer than version {latest}"
    ):
        tool.migrate(_options("market", source, target, replace=True))


def test_main_reports_a_refusal(
    tmp_path: pathlib.Path, capsys: pytest.CaptureFixture[str]
) -> None:
    """The command line exits 2 with the reason on a refusal."""
    code = tool.main(
        [
            "execution",
            "--source",
            str(tmp_path / "missing.db"),
            "--target",
            "postgresql://u@127.0.0.1:1/db",
        ]
    )
    assert code == 2
    assert "does not exist" in capsys.readouterr().err


def test_vault_key_must_be_32_bytes(monkeypatch: pytest.MonkeyPatch) -> None:
    """--vault-key-env names base64 of exactly 32 bytes."""
    monkeypatch.setenv("KEY", base64.b64encode(b"short").decode())
    with pytest.raises(tool.MigrationError, match="32 bytes"):
        tool.parse_args(
            [
                "execution",
                "--source",
                "x.db",
                "--target",
                "postgres://h/db",
                "--vault-key-env",
                "KEY",
            ]
        )
