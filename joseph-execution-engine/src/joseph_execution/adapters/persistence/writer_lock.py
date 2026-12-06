# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Cross-process single-writer lock of an Execution database.

Shared with the Rust service (``crates/execution-engine/src/storage/
writer_lock.rs``), so two Execution processes, Python or Rust in any mix,
never both write one database:

* SQLite file: an exclusive ``flock(2)`` on ``<realpath of the
  database>.writer-lock``, which holds ``<pid> <engine>`` of the holder;
  released when the holder exits.
* PostgreSQL: the session advisory lock ``pg_try_advisory_lock(1246712645,
  hashtext(coalesce(current_schema(), '')))`` on a dedicated connection, so
  each schema of a database has its own writer; released when that
  connection closes.
* In-memory SQLite: no lock (private to the process).

Acquisition never waits: a held lock raises ``WriterLockHeldError``. On
PostgreSQL the lock lives on a server session that can be lost, so it is
fenced: every unit of work checks, inside its own transaction just before
it commits, that the lock session still holds the lock (``fence``), and a
monitor thread checks the session every ``MONITOR_INTERVAL_S`` and calls
``on_lost`` (the service exits) once it is gone.
"""

from __future__ import annotations

import dataclasses
import fcntl
import logging
import os
import pathlib
import threading
from collections.abc import Callable

import sqlalchemy as sa
from sqlalchemy import exc as sa_exc
from sqlalchemy import pool as sa_pool

_LOG = logging.getLogger(__name__)

ADVISORY_CLASS = 1_246_712_645
"""First key of the advisory lock (``"JOSE"`` in ASCII), shared with Rust."""

LOCK_FILE_SUFFIX = ".writer-lock"
"""Suffix of the SQLite lock file, shared with Rust."""

MONITOR_INTERVAL_S = 2.0
"""Interval of the PostgreSQL lock-session check in seconds."""

_TRY_LOCK_SQL = sa.text(
    "SELECT CASE WHEN pg_try_advisory_lock(1246712645, "
    "hashtext(coalesce(current_schema(), ''))) THEN 1 ELSE 0 END"
)
_KEYS_SQL = sa.text(
    "SELECT classid::bigint, objid::bigint, pg_backend_pid()::bigint "
    "FROM pg_locks WHERE locktype = 'advisory' AND granted "
    "AND objsubid = 2 AND classid::bigint = 1246712645 "
    "AND pid = pg_backend_pid()"
)
_FENCE_SQL = sa.text(
    "SELECT COUNT(*) FROM pg_locks WHERE locktype = 'advisory' AND granted "
    "AND objsubid = 2 AND classid::bigint = :cls AND objid::bigint = :obj "
    "AND pid::bigint = :pid "
    "AND database = (SELECT oid FROM pg_database "
    "WHERE datname = current_database())"
)
_HOLDER_SQL = sa.text(
    "SELECT string_agg(pid::text || ' ' || coalesce(application_name, ''), "
    "', ') FROM pg_stat_activity WHERE pid IN (SELECT pid FROM pg_locks "
    "WHERE locktype = 'advisory' AND granted AND objsubid = 2 "
    "AND classid::bigint = 1246712645 AND objid::bigint = "
    "(hashtext(coalesce(current_schema(), ''))::bigint & 4294967295))"
)


class WriterLockHeldError(RuntimeError):
    """Another Execution process is the writer of the database."""


class WriterLockLostError(RuntimeError):
    """The PostgreSQL writer lock was lost; nothing was committed."""


@dataclasses.dataclass(frozen=True, slots=True)
class Fence:
    """Keys and session of a held PostgreSQL advisory lock.

    Attributes:
        cls: ``pg_locks.classid``.
        obj: ``pg_locks.objid`` (hash of the schema).
        pid: Backend id of the lock session.
    """

    cls: int
    obj: int
    pid: int

    def check(self, conn: sa.Connection) -> None:
        """Checks in ``conn``'s transaction that the lock is still held.

        Args:
            conn: Connection of the unit of work about to commit.

        Raises:
            WriterLockLostError: When the lock session lost the lock.
        """
        if not self.held_by(conn):
            raise WriterLockLostError(
                "the execution writer lock was lost; nothing was committed"
            )

    def held_by(self, conn: sa.Connection) -> bool:
        """Checks whether the lock session still holds the lock.

        Args:
            conn: Any connection to the database.

        Returns:
            Whether the lock is held by the fenced session.
        """
        count: int = conn.execute(
            _FENCE_SQL, {"cls": self.cls, "obj": self.obj, "pid": self.pid}
        ).scalar_one()
        return int(count) == 1


class WriterLock:
    """A held writer lock; ``release`` (or process exit) releases it.

    Attributes:
        file: SQLite lock file, or ``None`` for other databases.
    """

    def __init__(
        self,
        file: pathlib.Path | None = None,
        fd: int | None = None,
        conn: sa.Connection | None = None,
        stop: threading.Event | None = None,
        guard: threading.Lock | None = None,
    ) -> None:
        """Initializes the lock from what holds it.

        Args:
            file: SQLite lock file, if any.
            fd: Its locked descriptor.
            conn: PostgreSQL lock session, if any.
            stop: Event that stops the session monitor.
            guard: Lock that serializes use of ``conn`` with the monitor.
        """
        self.file = file
        self._fd = fd
        self._conn = conn
        self._stop = stop
        self._guard = guard or threading.Lock()

    def release(self) -> None:
        """Releases the lock (idempotent)."""
        if self._stop is not None:
            self._stop.set()
            self._stop = None
        with self._guard:
            conn, self._conn = self._conn, None
        if conn is not None:
            # The session may be gone already; closing it releases the lock.
            try:
                conn.execute(sa.text("SELECT pg_advisory_unlock_all()"))
            except sa_exc.SQLAlchemyError:
                _LOG.warning("writer lock session was already gone")
            conn.close()
            conn.engine.dispose()
        if self._fd is not None:
            fd, self._fd = self._fd, None
            os.close(fd)


def lock_file_path(database: str) -> pathlib.Path:
    """Returns the lock file of a SQLite database file.

    Args:
        database: Database path, absolute or relative to the working
            directory.

    Returns:
        ``<realpath of the database>.writer-lock``.
    """
    return pathlib.Path(os.path.realpath(database) + LOCK_FILE_SUFFIX)


def _lock_file(database: str, engine_name: str) -> WriterLock:
    """Locks the lock file of a SQLite database.

    Args:
        database: Database path.
        engine_name: Name written for diagnostics (``python``).

    Returns:
        The held lock.

    Raises:
        WriterLockHeldError: When another process holds it.
    """
    path = lock_file_path(database)
    fd = os.open(path, os.O_RDWR | os.O_CREAT, 0o644)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError as err:
        holder = os.read(fd, 256).decode(errors="replace").strip()
        os.close(fd)
        where = f"pid {holder}, " if holder else ""
        raise WriterLockHeldError(
            "another Execution engine is the writer of this database "
            f"({where}lock file {path}); stop it before starting this one"
        ) from err
    # Diagnostics only: who holds the lock.
    os.ftruncate(fd, 0)
    os.pwrite(fd, f"{os.getpid()} {engine_name}\n".encode(), 0)
    return WriterLock(file=path, fd=fd)


def _monitor(
    conn: sa.Connection,
    fence: Fence,
    *,
    stop: threading.Event,
    guard: threading.Lock,
    interval_s: float,
    on_lost: Callable[[], None],
) -> None:
    """Checks the lock session until stopped or the lock is lost.

    Args:
        conn: Lock session.
        fence: Lock keys and session id.
        stop: Set when the lock is released.
        guard: Serializes use of ``conn`` with ``WriterLock.release``.
        interval_s: Check interval in seconds.
        on_lost: Called once when the lock is lost.
    """
    while not stop.wait(interval_s):
        with guard:
            if stop.is_set():
                return
            try:
                held = fence.held_by(conn)
            except sa_exc.SQLAlchemyError:
                held = False
        if not held:
            _LOG.critical("the execution writer lock was lost")
            on_lost()
            return


def acquire(
    engine: sa.Engine,
    engine_name: str = "python",
    on_lost: Callable[[], None] | None = None,
    interval_s: float = MONITOR_INTERVAL_S,
) -> tuple[WriterLock, Fence | None]:
    """Takes the cross-process writer lock of an engine's database.

    Args:
        engine: Engine from ``sql.create_engine``.
        engine_name: Name written for diagnostics.
        on_lost: Called once when a PostgreSQL lock is lost; by default the
            process exits at once (another engine may already write).
        interval_s: PostgreSQL lock-session check interval in seconds.

    Returns:
        The held lock and, on PostgreSQL, the fence every unit of work
        must check before it commits.

    Raises:
        WriterLockHeldError: When another process holds the lock.
    """
    url = engine.url
    if url.get_backend_name() == "sqlite":
        database = url.database
        if not database or database == ":memory:":
            return WriterLock(), None
        return _lock_file(database, engine_name), None
    # A dedicated session outside the pool: the lock lives as long as it.
    session = sa.create_engine(url, poolclass=sa_pool.NullPool)
    conn = session.connect().execution_options(isolation_level="AUTOCOMMIT")
    if conn.execute(_TRY_LOCK_SQL).scalar_one() != 1:
        holder: str = conn.execute(_HOLDER_SQL).scalar_one() or ""
        conn.close()
        session.dispose()
        raise WriterLockHeldError(
            "another Execution engine is the writer of this database "
            f"(PostgreSQL advisory lock, backend {holder}); stop it before "
            "starting this one"
        )
    row = conn.execute(_KEYS_SQL).one()
    fence = Fence(cls=int(row[0]), obj=int(row[1]), pid=int(row[2]))
    stop = threading.Event()
    guard = threading.Lock()
    threading.Thread(
        target=_monitor,
        args=(conn, fence),
        kwargs={
            "stop": stop,
            "guard": guard,
            "interval_s": interval_s,
            "on_lost": on_lost or _exit_now,
        },
        name="execution-writer-lock",
        daemon=True,
    ).start()
    return WriterLock(conn=conn, stop=stop, guard=guard), fence


def _exit_now() -> None:
    """Stops the process at once, without draining (default ``on_lost``)."""
    os._exit(1)
