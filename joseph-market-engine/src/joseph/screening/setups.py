# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Saved screener setups of each tenant's users (``screener_setups``).

Each row holds one contract ``ScreenerSetup`` as JSON. Every change raises
the setup's ``revision`` by one, and a write only succeeds on the revision
it read, so two writers (two browser tabs, or the Python and the Rust
Market service on one database) never silently overwrite each other. The
Rust service (``crates/market-store/src/screener_setups.rs``) reads and
writes the same rows.
"""

from __future__ import annotations

import json
import secrets
from collections.abc import Callable

import sqlalchemy as sa

from joseph.domain import errors
from joseph.domain import identity
from joseph.platform import db
from joseph.screening import models

METADATA = sa.MetaData()

SETUPS = sa.Table(
    "screener_setups",
    METADATA,
    sa.Column("tenant_id", sa.String(128), primary_key=True),
    sa.Column("user_id", sa.String(128), primary_key=True),
    sa.Column("setup_id", sa.String(32), primary_key=True),
    sa.Column("revision", sa.Integer, nullable=False),
    sa.Column("created_at_ms", sa.BigInteger, nullable=False),
    sa.Column("updated_at_ms", sa.BigInteger, nullable=False),
    sa.Column("body_json", sa.Text, nullable=False),
)


def body_json(setup: models.ScreenerSetup) -> str:
    """Serializes a setup the way both services store it.

    Args:
        setup: Setup.

    Returns:
        Compact JSON text, non-ASCII characters kept.
    """
    return json.dumps(
        setup.model_dump(mode="json"),
        separators=(",", ":"),
        ensure_ascii=False,
    )


def new_setup_id() -> str:
    """Draws a new setup id.

    Returns:
        ``ss_`` and 16 random lowercase hexadecimal digits.
    """
    return f"ss_{secrets.token_hex(8)}"


def _owned(
    principal: identity.Principal, setup_id: str | None = None
) -> sa.ColumnElement[bool]:
    """Selects the caller's rows, or one of them.

    Args:
        principal: Caller.
        setup_id: One setup, or None for all.

    Returns:
        SQL predicate.
    """
    clauses = [
        SETUPS.c.tenant_id == principal.tenant_id,
        SETUPS.c.user_id == principal.user_id,
    ]
    if setup_id is not None:
        clauses.append(SETUPS.c.setup_id == setup_id)
    return sa.and_(*clauses)


def _unknown(setup_id: str) -> errors.NotFoundError:
    """Builds the error for a setup the caller does not have.

    Args:
        setup_id: Requested id.

    Returns:
        A 404 ``NOT_FOUND`` error.
    """
    return errors.NotFoundError(f"unknown screener setup {setup_id}")


class SetupService:
    """Reads and changes the caller's screener setups."""

    def __init__(
        self,
        engine: sa.Engine,
        now_ms: Callable[[], int],
        new_id: Callable[[], str] | None = None,
    ) -> None:
        """Connects the service and migrates the database if needed.

        Args:
            engine: Application SQL engine.
            now_ms: Service clock in UTC epoch milliseconds.
            new_id: Setup id generator, or None for ``new_setup_id``
                (looked up on each call, so a recorder can pin it).
        """
        self._engine = engine
        self._now_ms = now_ms
        self._new_id = new_id
        db.migrate(engine)

    def list_owned(
        self, principal: identity.Principal
    ) -> models.ScreenerSetupList:
        """Lists the caller's setups.

        Args:
            principal: Caller.

        Returns:
            Setups, oldest first (ties by id).
        """
        with self._engine.connect() as connection:
            rows: list[str] = list(
                connection.execute(
                    sa.select(SETUPS.c.body_json)
                    .where(_owned(principal))
                    .order_by(SETUPS.c.created_at_ms, SETUPS.c.setup_id)
                ).scalars()
            )
        return models.ScreenerSetupList(
            setups=[
                models.ScreenerSetup.model_validate_json(row) for row in rows
            ]
        )

    def get(
        self, principal: identity.Principal, setup_id: str
    ) -> models.ScreenerSetup:
        """Reads one of the caller's setups.

        Args:
            principal: Caller.
            setup_id: Setup id.

        Returns:
            The setup.

        Raises:
            errors.NotFoundError: If the caller has no such setup.
        """
        with self._engine.connect() as connection:
            body = connection.execute(
                sa.select(SETUPS.c.body_json).where(_owned(principal, setup_id))
            ).scalar_one_or_none()
        if body is None:
            raise _unknown(setup_id)
        return models.ScreenerSetup.model_validate_json(body)

    def create(
        self, principal: identity.Principal, request: models.ScreenerSetupInput
    ) -> models.ScreenerSetup:
        """Saves a new setup.

        Args:
            principal: Owner.
            request: Name, screen and view; ``revision`` is ignored.

        Returns:
            The setup at revision 1.

        Raises:
            errors.ConflictError: If the caller already keeps the most
                setups.
        """
        name = models.check_setup(request)
        now = self._now_ms()
        setup = models.ScreenerSetup(
            setup_id=(self._new_id or new_setup_id)(),
            name=name,
            screen=request.screen,
            view=request.view,
            revision=1,
            created_at_ms=now,
            updated_at_ms=now,
        )
        with self._engine.begin() as connection:
            count = connection.execute(
                sa.select(sa.func.count()).where(_owned(principal))
            ).scalar_one()
            if count >= models.MAX_SETUPS:
                raise errors.ConflictError(
                    f"a user keeps at most {models.MAX_SETUPS} screener setups"
                )
            connection.execute(
                SETUPS.insert().values(
                    tenant_id=principal.tenant_id,
                    user_id=principal.user_id,
                    setup_id=setup.setup_id,
                    revision=1,
                    created_at_ms=now,
                    updated_at_ms=now,
                    body_json=body_json(setup),
                )
            )
        return setup

    def replace(
        self,
        principal: identity.Principal,
        setup_id: str,
        request: models.ScreenerSetupInput,
    ) -> models.ScreenerSetup:
        """Replaces a setup's name, screen and view.

        Args:
            principal: Owner.
            setup_id: Setup id.
            request: New name, screen and view, and the revision the
                change was made from (None skips the check).

        Returns:
            The setup at the next revision.

        Raises:
            errors.ConflictError: If ``revision`` is not the stored one, or
                the setup changed meanwhile.
        """
        current = self.get(principal, setup_id)
        if (
            request.revision is not None
            and request.revision != current.revision
        ):
            raise errors.ConflictError(
                f"screener setup {setup_id} is at revision "
                f"{current.revision}, not {request.revision}"
            )
        name = models.check_setup(request)
        changed = current.model_copy(
            update={
                "name": name,
                "screen": request.screen,
                "view": request.view,
                "revision": current.revision + 1,
                "updated_at_ms": self._now_ms(),
            }
        )
        with self._engine.begin() as connection:
            stored = connection.execute(
                SETUPS.update()
                .where(
                    _owned(principal, setup_id),
                    SETUPS.c.revision == current.revision,
                )
                .values(
                    revision=changed.revision,
                    updated_at_ms=changed.updated_at_ms,
                    body_json=body_json(changed),
                )
            ).rowcount
        if stored != 1:
            self.get(principal, setup_id)
            raise errors.ConflictError(
                f"screener setup {setup_id} changed meanwhile; reload it"
            )
        return changed

    def delete(self, principal: identity.Principal, setup_id: str) -> None:
        """Deletes a setup.

        Args:
            principal: Owner.
            setup_id: Setup id.

        Raises:
            errors.NotFoundError: If the caller has no such setup.
        """
        with self._engine.begin() as connection:
            deleted = connection.execute(
                SETUPS.delete().where(_owned(principal, setup_id))
            ).rowcount
        if deleted != 1:
            raise _unknown(setup_id)
