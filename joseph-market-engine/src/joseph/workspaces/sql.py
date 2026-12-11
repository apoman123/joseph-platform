# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""SQLAlchemy Core store of the Terminal workspace sets.

The table comes from Market migration 2
(``platform/migrations/*/0003_terminal_workspaces.sql``); the Rust store
(``crates/market-store/src/workspaces.rs``) reads and writes the same rows.
"""

from __future__ import annotations

import sqlalchemy as sa
from sqlalchemy.dialects import postgresql
from sqlalchemy.dialects import sqlite

from joseph.workspaces import service

METADATA = sa.MetaData()
"""Schema of the workspaces context."""

WORKSPACE_SETS = sa.Table(
    "terminal_workspace_sets",
    METADATA,
    sa.Column("tenant_id", sa.String(128), primary_key=True),
    sa.Column("user_id", sa.String(128), primary_key=True),
    sa.Column("revision", sa.BigInteger, nullable=False),
    sa.Column("body", sa.Text, nullable=False),
    sa.Column("updated_at_ms", sa.BigInteger, nullable=False),
)
"""One row per user; the body is the whole set as JSON text."""


class SqlWorkspaceSetRepository:
    """Workspace sets in the Market database."""

    def __init__(self, engine: sa.Engine) -> None:
        """Initializes the repository.

        Args:
            engine: Migrated Market database.
        """
        self._engine = engine

    def load(
        self, tenant_id: str, user_id: str
    ) -> service.StoredWorkspaceSet | None:
        """Reads a user's set.

        Args:
            tenant_id: Owning tenant.
            user_id: Owning user within the tenant.

        Returns:
            The stored set, or ``None`` before the first save.
        """
        with self._engine.connect() as connection:
            row = connection.execute(
                sa.select(
                    WORKSPACE_SETS.c.revision,
                    WORKSPACE_SETS.c.body,
                    WORKSPACE_SETS.c.updated_at_ms,
                ).where(
                    WORKSPACE_SETS.c.tenant_id == tenant_id,
                    WORKSPACE_SETS.c.user_id == user_id,
                )
            ).first()
        if row is None:
            return None
        return service.StoredWorkspaceSet(
            revision=int(row.revision),
            body=str(row.body),
            updated_at_ms=int(row.updated_at_ms),
        )

    def save(self, tenant_id: str, user_id: str, body: str, now_ms: int) -> int:
        """Replaces a user's set and counts the save in one statement.

        Concurrent saves of one user each get their own revision.

        Args:
            tenant_id: Owning tenant.
            user_id: Owning user within the tenant.
            body: The set as JSON text.
            now_ms: Save time, UTC epoch milliseconds.

        Returns:
            The new revision: 1 for the first save, else the previous one
            plus 1.
        """
        values = {
            "tenant_id": tenant_id,
            "user_id": user_id,
            "revision": 1,
            "body": body,
            "updated_at_ms": now_ms,
        }
        with self._engine.begin() as connection:
            # The service runs on PostgreSQL and SQLite only.
            if connection.dialect.name == "postgresql":
                statement = _upsert(
                    postgresql.insert(WORKSPACE_SETS).values(**values)
                )
            else:
                statement = _upsert(
                    sqlite.insert(WORKSPACE_SETS).values(**values)
                )
            return int(connection.execute(statement).scalar_one())


def _upsert(
    insert: postgresql.Insert | sqlite.Insert,
) -> sa.Executable:
    """Turns an insert into the counting upsert of ``save``.

    Args:
        insert: Dialect insert of a first-save row.

    Returns:
        The statement, returning the stored revision.
    """
    excluded = insert.excluded
    return insert.on_conflict_do_update(
        index_elements=[WORKSPACE_SETS.c.tenant_id, WORKSPACE_SETS.c.user_id],
        set_={
            "revision": WORKSPACE_SETS.c.revision + 1,
            "body": excluded.body,
            "updated_at_ms": excluded.updated_at_ms,
        },
    ).returning(WORKSPACE_SETS.c.revision)
