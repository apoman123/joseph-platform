# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""System test: the cross-process single-writer lock of the database.

Two real ``uvicorn`` processes on one SQLite file: the second refuses to
start while the first is the writer, and starts once the first is gone.
In-process checks cover the lock file, in-memory databases and the
PostgreSQL commit fence (a lost lock rolls the unit of work back). The
Rust service takes the same lock; the mixed Python/Rust interlock is
tested in ``crates/execution-engine/tests/writer_lock.rs``.
"""

from __future__ import annotations

import os
import pathlib
import socket
import subprocess
import sys
import time

import httpx
import pytest
import sqlalchemy as sa

from joseph_execution.adapters.persistence import sql
from joseph_execution.adapters.persistence import writer_lock

_PROJECT = pathlib.Path(__file__).resolve().parents[2]


def _free_port() -> int:
    """Finds a localhost TCP port that is free at the time of the call.

    Returns:
        Port number.
    """
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def _start(
    database: pathlib.Path, log: pathlib.Path
) -> tuple[subprocess.Popen[bytes], str]:
    """Starts the service on a SQLite database.

    Args:
        database: Database file.
        log: Server log file.

    Returns:
        The process and its base URL.
    """
    port = _free_port()
    env = {
        **os.environ,
        "JOSEPH_ENV": "development",
        "JOSEPH_DATABASE_URL": f"sqlite:///{database}",
    }
    process = subprocess.Popen(
        [
            sys.executable,
            "-m",
            "uvicorn",
            "joseph_execution.bootstrap:create_application",
            "--factory",
            "--host",
            "127.0.0.1",
            "--port",
            str(port),
            "--log-level",
            "warning",
        ],
        env=env,
        cwd=_PROJECT,
        stdout=log.open("wb"),
        stderr=subprocess.STDOUT,
    )
    return process, f"http://127.0.0.1:{port}"


def _healthy(process: subprocess.Popen[bytes], base: str) -> bool:
    """Waits until the service answers ``/health`` or exits.

    Args:
        process: Server process.
        base: Base URL.

    Returns:
        Whether it became healthy within 60 seconds.
    """
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline and process.poll() is None:
        try:
            if httpx.get(f"{base}/health", timeout=1).status_code == 200:
                return True
        except httpx.HTTPError:
            time.sleep(0.2)
    return False


def _stop(process: subprocess.Popen[bytes]) -> None:
    """Stops a server process.

    Args:
        process: Server process.
    """
    if process.poll() is None:
        process.terminate()
        process.wait(timeout=10)


def test_a_second_process_cannot_write_the_same_database(
    tmp_path: pathlib.Path,
) -> None:
    """Two processes never both serve one database."""
    database = tmp_path / "execution.db"
    first, first_url = _start(database, tmp_path / "first.log")
    second: subprocess.Popen[bytes] | None = None
    try:
        assert _healthy(first, first_url), (tmp_path / "first.log").read_text()
        holder = writer_lock.lock_file_path(str(database)).read_text()
        assert holder == f"{first.pid} python\n"
        second, second_url = _start(database, tmp_path / "second.log")
        assert not _healthy(second, second_url)
        assert second.wait(timeout=30) != 0
        log = (tmp_path / "second.log").read_text()
        assert "another Execution engine is the writer" in log, log
        assert f"pid {first.pid} python" in log, log
        _stop(first)
        third, third_url = _start(database, tmp_path / "third.log")
        try:
            assert _healthy(third, third_url), (
                tmp_path / "third.log"
            ).read_text()
        finally:
            _stop(third)
    finally:
        _stop(first)
        if second is not None:
            _stop(second)


def test_lock_file_and_memory_database(tmp_path: pathlib.Path) -> None:
    """A file database has one holder; an in-memory one needs no lock."""
    url = f"sqlite:///{tmp_path / 'execution.db'}"
    factory = sql.SqlUnitOfWorkFactory(sql.create_engine(url))
    other = sql.SqlUnitOfWorkFactory(sql.create_engine(url))
    lock = factory.acquire_writer_lock()
    assert lock.file == tmp_path / "execution.db.writer-lock"
    assert factory.fence is None
    with pytest.raises(writer_lock.WriterLockHeldError):
        other.acquire_writer_lock()
    lock.release()
    other.acquire_writer_lock().release()
    memory = sql.SqlUnitOfWorkFactory(sql.create_engine("sqlite://"))
    first = memory.acquire_writer_lock()
    second = memory.acquire_writer_lock()
    assert first.file is None and second.file is None


class _LostFence(writer_lock.Fence):
    """Fence whose lock session has lost the lock."""

    def held_by(self, conn: sa.Connection) -> bool:
        """Reports the lock as lost.

        Args:
            conn: Connection (unused).

        Returns:
            Always ``False``.
        """
        del conn  # Unused.
        return False


def test_a_lost_fence_commits_nothing() -> None:
    """A unit of work rolls back when the writer lock is gone."""
    factory = sql.SqlUnitOfWorkFactory(sql.create_engine("sqlite://"))
    factory.fence = _LostFence(cls=1, obj=2, pid=3)
    with pytest.raises(writer_lock.WriterLockLostError), factory() as uow:
        uow.connection.execute(
            sa.text(
                "INSERT INTO kill_switches (tenant_id, scope, target_key, "
                "engaged, cancel_open_orders, flatten_positions, reason, "
                "actor, changed_at_ms) VALUES ('t', 'GLOBAL', '', 1, 0, 0, "
                "'r', 'a', 1)"
            )
        )
    factory.fence = None
    with factory() as uow:
        count: int = uow.connection.execute(
            sa.text("SELECT COUNT(*) FROM kill_switches")
        ).scalar_one()
    assert count == 0


@pytest.mark.skipif(
    not os.environ.get("JOSEPH_TEST_POSTGRES_URL"),
    reason="JOSEPH_TEST_POSTGRES_URL is unset",
)
def test_postgres_lock_is_per_schema_and_fenced() -> None:
    """One writer per schema; a lost lock fences commits and calls back."""
    pytest.importorskip("psycopg")
    admin_url = os.environ["JOSEPH_TEST_POSTGRES_URL"].replace(
        "postgres://", "postgresql+psycopg://", 1
    )
    name = f"joseph_pylock_{os.getpid()}"
    admin = sa.create_engine(admin_url)
    with admin.begin() as conn:
        conn.execute(sa.text(f"DROP SCHEMA IF EXISTS {name} CASCADE"))
        conn.execute(sa.text(f"CREATE SCHEMA {name}"))
    separator = "&" if "?" in admin_url else "?"
    url = f"{admin_url}{separator}options=-c%20search_path%3D{name}"
    lost: list[bool] = []
    try:
        factory = sql.SqlUnitOfWorkFactory(sql.create_engine(url))
        lock, fence = writer_lock.acquire(
            sa.create_engine(url),
            on_lost=lambda: lost.append(True),
            interval_s=0.2,
        )
        factory.fence = fence
        with factory():
            pass
        other = sql.SqlUnitOfWorkFactory(sql.create_engine(url))
        with pytest.raises(writer_lock.WriterLockHeldError):
            other.acquire_writer_lock()
        assert fence is not None
        with admin.begin() as conn:
            conn.execute(
                sa.text("SELECT pg_terminate_backend(:pid)"),
                {"pid": fence.pid},
            )
        deadline = time.monotonic() + 10
        while not lost and time.monotonic() < deadline:
            time.sleep(0.05)
        assert lost == [True]
        with pytest.raises(writer_lock.WriterLockLostError), factory():
            pass
        other.acquire_writer_lock().release()
        lock.release()
    finally:
        with admin.begin() as conn:
            conn.execute(sa.text(f"DROP SCHEMA IF EXISTS {name} CASCADE"))
        admin.dispose()
