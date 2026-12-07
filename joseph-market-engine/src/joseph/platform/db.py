# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""SQLAlchemy Core persistence primitives: engine, outbox and inbox.

The transactional outbox stores events in the same transaction as the state
change that produced them, for a relay to deliver at least once (``pending``,
then ``mark_delivered`` or ``mark_failed``); no relay runs in this engine
yet. The inbox records processed idempotency keys so consumers can ignore
redeliveries. SQLite is used for development and tests; PostgreSQL works
unchanged via ``JOSEPH_DATABASE_URL``.

The schema of the whole Market database (every adapter's tables and the
Rust service's) is created and changed only by the versioned migrations in
``migrations/`` (``migrate``), which the Rust Market service applies too.
"""

from __future__ import annotations

import dataclasses
import functools
import importlib.metadata
import json
import pathlib
import sqlite3
from collections.abc import Mapping
from collections.abc import Sequence

import sqlalchemy as sa
from sqlalchemy.dialects import postgresql
from sqlalchemy.dialects import sqlite

from joseph.domain import events
from joseph.platform import schema_migrations

METADATA = sa.MetaData()

OUTBOX = sa.Table(
    "outbox",
    METADATA,
    sa.Column("seq", sa.Integer, primary_key=True, autoincrement=True),
    sa.Column("event_id", sa.String(64), nullable=False, unique=True),
    sa.Column("aggregate_id", sa.String(200), nullable=False),
    sa.Column("event_key", sa.String(200), nullable=False),
    sa.Column("event_type", sa.String(100), nullable=False),
    sa.Column("schema_version", sa.Integer, nullable=False),
    sa.Column("payload", sa.Text, nullable=False),
    sa.Column("ts_ms", sa.BigInteger, nullable=False),
    sa.Column("correlation_id", sa.String(64)),
    sa.Column("state", sa.String(16), nullable=False, default="PENDING"),
    sa.Column("attempts", sa.Integer, nullable=False, default=0),
    sa.Column("last_error", sa.String(500)),
    sa.UniqueConstraint("aggregate_id", "event_key", name="uq_outbox_key"),
)

INBOX = sa.Table(
    "inbox",
    METADATA,
    sa.Column("consumer", sa.String(100), primary_key=True),
    sa.Column("idempotency_key", sa.String(200), primary_key=True),
    sa.Column("processed_at_ms", sa.BigInteger, nullable=False),
)


def insert_or_ignore(
    connection: sa.Connection, table: sa.Table, values: Mapping[str, object]
) -> bool:
    """Inserts a row unless a unique key already holds one.

    The statement runs in the caller's transaction and never aborts it: a
    duplicate is skipped with ``ON CONFLICT DO NOTHING`` on SQLite and
    PostgreSQL, and inside a savepoint on other databases.

    Args:
        connection: Connection whose open transaction the insert joins.
        table: Target table.
        values: Column values.

    Returns:
        True when the row was inserted, False for a duplicate.
    """
    name = connection.dialect.name
    key = next(iter(table.primary_key.columns))
    # RETURNING tells inserted rows apart: psycopg does not report a
    # skipped conflict's row count.
    if name == "postgresql":
        statement: sa.Executable = (
            postgresql.insert(table)
            .values(**values)
            .on_conflict_do_nothing()
            .returning(key)
        )
    elif name == "sqlite":
        statement = (
            sqlite.insert(table)
            .values(**values)
            .on_conflict_do_nothing()
            .returning(key)
        )
    else:
        try:
            with connection.begin_nested():
                connection.execute(table.insert().values(**values))
        except sa.exc.IntegrityError:
            return False
        return True
    return connection.execute(statement).first() is not None


_SQLITE_BUSY_TIMEOUT_MS = 10_000
"""How long a SQLite writer waits for another writer before failing."""


def _enable_sqlite_wal(engine: sa.Engine) -> None:
    """Configures every file-based SQLite connection for concurrent access.

    The default rollback journal lets one connection's read transaction block
    another connection's commit; because commits run on the event loop, that
    froze every request. WAL lets readers and the single writer proceed
    concurrently, and ``busy_timeout`` makes writers wait instead of failing.

    Args:
        engine: SQLite engine backed by a file.
    """

    @sa.event.listens_for(engine, "connect")
    def _on_connect(
        dbapi_connection: sqlite3.Connection, _record: object
    ) -> None:
        """Applies the pragmas to a new DB-API connection.

        Args:
            dbapi_connection: Raw sqlite3 connection.
            _record: Pool record (unused).
        """
        cursor = dbapi_connection.cursor()
        cursor.execute("PRAGMA journal_mode=WAL")
        cursor.execute("PRAGMA synchronous=NORMAL")
        cursor.execute(f"PRAGMA busy_timeout={_SQLITE_BUSY_TIMEOUT_MS}")
        cursor.close()


def create_engine(url: str) -> sa.Engine:
    """Creates an engine and migrates the Market schema.

    A database newer than this release, or one whose applied migration
    changed, raises ``schema_migrations.SchemaMigrationError``: the service
    must not start on it.

    For file-based SQLite URLs the parent directory is created.

    Args:
        url: SQLAlchemy URL such as ``sqlite:///./var/market.db``.

    Returns:
        Configured engine.
    """
    kwargs: dict[str, object] = {"future": True}
    if url.startswith("sqlite"):
        # Pooled connections are used from more than one thread.
        kwargs["connect_args"] = {"check_same_thread": False}
        if url in ("sqlite://", "sqlite:///:memory:"):
            # An in-memory database lives in one connection; share it.
            kwargs["poolclass"] = sa.pool.StaticPool
        else:
            path = url.split("///", 1)[-1]
            pathlib.Path(path).parent.mkdir(parents=True, exist_ok=True)
    engine = sa.create_engine(url, **kwargs)
    if url.startswith("sqlite") and kwargs.get("poolclass") is None:
        _enable_sqlite_wal(engine)
    migrate(engine)
    return engine


@functools.cache
def migrations() -> schema_migrations.Catalog:
    """Returns the Market database's migrations (shared with Rust).

    Returns:
        The catalog read from ``joseph/platform/migrations``.
    """
    return schema_migrations.Catalog.from_package("market", "joseph.platform")


def _applied_by() -> str:
    """Returns the runtime recorded in the migration ledger.

    Returns:
        ``python joseph-market-engine <version>``.
    """
    try:
        version = importlib.metadata.version("joseph-market-engine")
    except importlib.metadata.PackageNotFoundError:
        version = "unknown"
    return f"python joseph-market-engine {version}"


def migrate(engine: sa.Engine) -> schema_migrations.Outcome:
    """Brings a Market database to this release's schema version.

    Idempotent and cheap once the database is current, so every adapter
    that needs tables may call it. A database the services created before
    versioning is adopted as version 1, never recreated.

    Args:
        engine: SQLite or PostgreSQL engine.

    Returns:
        What was done.
    """
    return schema_migrations.migrate(engine, migrations(), _applied_by())


@dataclasses.dataclass(frozen=True, slots=True)
class OutboxRecord:
    """Stored outbox row.

    Attributes:
        seq: Monotonic row number.
        event: The stored event.
        aggregate_id: Owning aggregate.
        event_key: Logical key unique within the aggregate.
        state: ``PENDING``, ``DELIVERED`` or ``DEAD``.
        attempts: Delivery attempts so far.
    """

    seq: int
    event: events.DomainEvent
    aggregate_id: str
    event_key: str
    state: str
    attempts: int


class OutboxRepository:
    """Transactional outbox over SQLAlchemy Core.

    Rows move from ``PENDING`` to ``DELIVERED``, or to ``DEAD`` after
    ``max_attempts`` failed deliveries.
    """

    def __init__(self, engine: sa.Engine, max_attempts: int = 8) -> None:
        """Initializes the repository.

        Args:
            engine: Engine with platform tables.
            max_attempts: Attempts before an event is moved to ``DEAD``.
        """
        self._engine = engine
        self._max_attempts = max_attempts

    def append(
        self,
        connection: sa.Connection,
        aggregate_id: str,
        event_key: str,
        event: events.DomainEvent,
    ) -> bool:
        """Appends an event inside the caller's transaction.

        Nothing is committed here: the row is written when the caller's
        transaction commits.

        Args:
            connection: Open connection within the business transaction.
            aggregate_id: Aggregate that produced the event.
            event_key: Logical key; duplicates are ignored.
            event: Event to store.

        Returns:
            True when inserted, False when the key already existed.
        """
        exists = connection.execute(
            sa.select(OUTBOX.c.seq).where(
                OUTBOX.c.aggregate_id == aggregate_id,
                OUTBOX.c.event_key == event_key,
            )
        ).first()
        if exists is not None:
            return False
        connection.execute(
            OUTBOX.insert().values(
                event_id=event.event_id,
                aggregate_id=aggregate_id,
                event_key=event_key,
                event_type=event.event_type,
                schema_version=event.schema_version,
                payload=json.dumps(dict(event.payload), sort_keys=True),
                ts_ms=event.ts_ms,
                correlation_id=event.correlation_id,
                state="PENDING",
                attempts=0,
            )
        )
        return True

    def pending(self, limit: int = 100) -> list[OutboxRecord]:
        """Lists undelivered events in insertion order.

        Args:
            limit: Maximum rows.

        Returns:
            Pending records.
        """
        with self._engine.connect() as connection:
            rows = connection.execute(
                sa.select(OUTBOX)
                .where(OUTBOX.c.state == "PENDING")
                .order_by(OUTBOX.c.seq)
                .limit(limit)
            ).mappings()
            return [_to_record(row) for row in rows]

    def mark_delivered(self, seq: int) -> None:
        """Marks a record delivered.

        Args:
            seq: Row number.
        """
        with self._engine.begin() as connection:
            connection.execute(
                OUTBOX.update()
                .where(OUTBOX.c.seq == seq)
                .values(state="DELIVERED")
            )

    def mark_failed(self, seq: int, error: str) -> str:
        """Records a failed attempt, moving the row to DEAD when exhausted.

        Args:
            seq: Row number.
            error: Short failure description (never secrets); stored
                truncated to 500 characters.

        Returns:
            The new state, ``PENDING`` or ``DEAD``.
        """
        with self._engine.begin() as connection:
            row = connection.execute(
                sa.select(OUTBOX.c.attempts).where(OUTBOX.c.seq == seq)
            ).one()
            attempts = int(row.attempts) + 1
            state = "DEAD" if attempts >= self._max_attempts else "PENDING"
            connection.execute(
                OUTBOX.update()
                .where(OUTBOX.c.seq == seq)
                .values(attempts=attempts, state=state, last_error=error[:500])
            )
            return state


def _to_record(row: sa.RowMapping) -> OutboxRecord:
    """Maps an outbox row to an ``OutboxRecord``.

    The event's idempotency key is rebuilt as ``aggregate_id|event_key``.

    Args:
        row: Result row of ``OUTBOX``.

    Returns:
        The record.
    """
    event = events.DomainEvent(
        event_type=row["event_type"],
        payload=json.loads(row["payload"]),
        idempotency_key=f"{row['aggregate_id']}|{row['event_key']}",
        ts_ms=int(row["ts_ms"]),
        schema_version=int(row["schema_version"]),
        event_id=row["event_id"],
        correlation_id=row["correlation_id"],
    )
    return OutboxRecord(
        seq=int(row["seq"]),
        event=event,
        aggregate_id=row["aggregate_id"],
        event_key=row["event_key"],
        state=row["state"],
        attempts=int(row["attempts"]),
    )


class InboxRepository:
    """Idempotent-consumer inbox."""

    def __init__(self, engine: sa.Engine) -> None:
        """Initializes the repository.

        Args:
            engine: Engine with platform tables.
        """
        self._engine = engine

    def try_mark(
        self, consumer: str, idempotency_key: str, now_ms: int
    ) -> bool:
        """Records a key as processed unless already present.

        Args:
            consumer: Consumer name.
            idempotency_key: Event idempotency key.
            now_ms: Processing time, epoch milliseconds.

        Returns:
            True on first processing, False for a duplicate.
        """
        with self._engine.begin() as connection:
            exists = connection.execute(
                sa.select(INBOX.c.consumer).where(
                    INBOX.c.consumer == consumer,
                    INBOX.c.idempotency_key == idempotency_key,
                )
            ).first()
            if exists is not None:
                return False
            connection.execute(
                INBOX.insert().values(
                    consumer=consumer,
                    idempotency_key=idempotency_key,
                    processed_at_ms=now_ms,
                )
            )
            return True

    def processed(self, consumer: str) -> Sequence[str]:
        """Lists processed keys for a consumer.

        Args:
            consumer: Consumer name.

        Returns:
            Keys ordered by processing time.
        """
        with self._engine.connect() as connection:
            rows = connection.execute(
                sa.select(INBOX.c.idempotency_key)
                .where(INBOX.c.consumer == consumer)
                .order_by(INBOX.c.processed_at_ms)
            )
            return [row.idempotency_key for row in rows]
