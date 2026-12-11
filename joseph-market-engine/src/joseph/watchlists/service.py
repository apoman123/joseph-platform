# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Saved watchlists of each tenant's users (``watchlists`` table).

Each row holds one contract ``Watchlist`` as JSON. Every change raises the
list's ``revision`` by one, and a write only succeeds on the revision it
read, so two writers (two browser tabs, or the Python and the Rust Market
service on one database) never silently overwrite each other. The Rust
service (``crates/market-store/src/watchlists.rs``) reads and writes the
same rows.
"""

from __future__ import annotations

import json
import secrets
from collections.abc import Callable

import sqlalchemy as sa

from joseph.domain import errors
from joseph.domain import identity
from joseph.platform import db
from joseph.watchlists import models

METADATA = sa.MetaData()

WATCHLISTS = sa.Table(
    "watchlists",
    METADATA,
    sa.Column("tenant_id", sa.String(128), primary_key=True),
    sa.Column("user_id", sa.String(128), primary_key=True),
    sa.Column("watchlist_id", sa.String(32), primary_key=True),
    sa.Column("revision", sa.Integer, nullable=False),
    sa.Column("created_at_ms", sa.BigInteger, nullable=False),
    sa.Column("updated_at_ms", sa.BigInteger, nullable=False),
    sa.Column("body_json", sa.Text, nullable=False),
)


def body_json(watchlist: models.Watchlist) -> str:
    """Serializes a watchlist the way both services store it.

    Args:
        watchlist: Watchlist.

    Returns:
        Compact JSON text, non-ASCII characters kept.
    """
    return json.dumps(
        watchlist.model_dump(), separators=(",", ":"), ensure_ascii=False
    )


def new_watchlist_id() -> str:
    """Draws a new watchlist id.

    Returns:
        ``wl_`` and 16 random lowercase hexadecimal digits.
    """
    return f"wl_{secrets.token_hex(8)}"


def _owned(
    principal: identity.Principal, watchlist_id: str | None = None
) -> sa.ColumnElement[bool]:
    """Selects the caller's rows, or one of them.

    Args:
        principal: Caller.
        watchlist_id: One list, or None for all.

    Returns:
        SQL predicate.
    """
    clauses = [
        WATCHLISTS.c.tenant_id == principal.tenant_id,
        WATCHLISTS.c.user_id == principal.user_id,
    ]
    if watchlist_id is not None:
        clauses.append(WATCHLISTS.c.watchlist_id == watchlist_id)
    return sa.and_(*clauses)


def _unknown(watchlist_id: str) -> errors.NotFoundError:
    """Builds the error for a list the caller does not have.

    Args:
        watchlist_id: Requested id.

    Returns:
        A 404 ``NOT_FOUND`` error.
    """
    return errors.NotFoundError(f"unknown watchlist {watchlist_id}")


class WatchlistService:
    """Reads and changes the caller's watchlists."""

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
            new_id: Watchlist id generator, or None for
                ``new_watchlist_id`` (looked up on each call, so a recorder
                can pin it).
        """
        self._engine = engine
        self._now_ms = now_ms
        self._new_id = new_id
        db.migrate(engine)

    def list_owned(self, principal: identity.Principal) -> models.WatchlistList:
        """Lists the caller's watchlists.

        Args:
            principal: Caller.

        Returns:
            Lists, oldest first (ties by id).
        """
        with self._engine.connect() as connection:
            rows: list[str] = list(
                connection.execute(
                    sa.select(WATCHLISTS.c.body_json)
                    .where(_owned(principal))
                    .order_by(
                        WATCHLISTS.c.created_at_ms, WATCHLISTS.c.watchlist_id
                    )
                ).scalars()
            )
            found = [models.Watchlist.model_validate_json(row) for row in rows]
        return models.WatchlistList(watchlists=found, as_of_ms=self._now_ms())

    def get(
        self, principal: identity.Principal, watchlist_id: str
    ) -> models.Watchlist:
        """Reads one of the caller's watchlists.

        Args:
            principal: Caller.
            watchlist_id: List id.

        Returns:
            The list.

        Raises:
            errors.NotFoundError: If the caller has no such list.
        """
        with self._engine.connect() as connection:
            body = connection.execute(
                sa.select(WATCHLISTS.c.body_json).where(
                    _owned(principal, watchlist_id)
                )
            ).scalar_one_or_none()
        if body is None:
            raise _unknown(watchlist_id)
        return models.Watchlist.model_validate_json(body)

    def create(
        self, principal: identity.Principal, request: models.WatchlistInput
    ) -> models.Watchlist:
        """Creates a watchlist.

        Args:
            principal: Owner.
            request: Name and optional sections; ``revision`` is ignored.

        Returns:
            The new list at revision 1.

        Raises:
            errors.ValidationFailedError: If the name or sections break a
                rule.
            errors.ConflictError: If the caller already has the most lists.
        """
        name = models.normalize_name(request.name)
        sections = models.normalize_sections(
            [models.WatchlistSectionInput()]
            if request.sections is None
            else request.sections
        )
        now = self._now_ms()
        watchlist = models.Watchlist(
            watchlist_id=(self._new_id or new_watchlist_id)(),
            name=name,
            sections=sections,
            revision=1,
            created_at_ms=now,
            updated_at_ms=now,
        )
        with self._engine.begin() as connection:
            count = connection.execute(
                sa.select(sa.func.count()).where(_owned(principal))
            ).scalar_one()
            if count >= models.MAX_WATCHLISTS:
                raise errors.ConflictError(
                    f"a user keeps at most {models.MAX_WATCHLISTS} watchlists"
                )
            connection.execute(
                WATCHLISTS.insert().values(
                    tenant_id=principal.tenant_id,
                    user_id=principal.user_id,
                    watchlist_id=watchlist.watchlist_id,
                    revision=1,
                    created_at_ms=now,
                    updated_at_ms=now,
                    body_json=body_json(watchlist),
                )
            )
        return watchlist

    def _store(
        self,
        principal: identity.Principal,
        previous: models.Watchlist,
        name: str,
        sections: list[models.WatchlistSection],
    ) -> models.Watchlist:
        """Saves a change made from a read revision.

        Args:
            principal: Owner.
            previous: The list as read.
            name: New name.
            sections: New sections.

        Returns:
            The list at the next revision.

        Raises:
            errors.ConflictError: If the list changed meanwhile.
            errors.NotFoundError: If it was deleted meanwhile.
        """
        changed = previous.model_copy(
            update={
                "name": name,
                "sections": sections,
                "revision": previous.revision + 1,
                "updated_at_ms": self._now_ms(),
            }
        )
        with self._engine.begin() as connection:
            stored = connection.execute(
                WATCHLISTS.update()
                .where(
                    _owned(principal, previous.watchlist_id),
                    WATCHLISTS.c.revision == previous.revision,
                )
                .values(
                    revision=changed.revision,
                    updated_at_ms=changed.updated_at_ms,
                    body_json=body_json(changed),
                )
            ).rowcount
        if stored != 1:
            self.get(principal, previous.watchlist_id)
            raise errors.ConflictError(
                f"watchlist {previous.watchlist_id} changed meanwhile; "
                "reload it"
            )
        return changed

    def replace(
        self,
        principal: identity.Principal,
        watchlist_id: str,
        request: models.WatchlistInput,
    ) -> models.Watchlist:
        """Renames a watchlist or replaces its sections.

        Args:
            principal: Owner.
            watchlist_id: List id.
            request: New name, sections (None keeps them) and the revision
                the change was made from (None skips the check).

        Returns:
            The list at the next revision.

        Raises:
            errors.NotFoundError: If the caller has no such list.
            errors.ValidationFailedError: If the name or sections break a
                rule.
            errors.ConflictError: If ``revision`` is not the stored one.
        """
        current = self.get(principal, watchlist_id)
        if (
            request.revision is not None
            and request.revision != current.revision
        ):
            raise errors.ConflictError(
                f"watchlist {watchlist_id} is at revision {current.revision}, "
                f"not {request.revision}"
            )
        name = models.normalize_name(request.name)
        sections = (
            current.sections
            if request.sections is None
            else models.normalize_sections(request.sections)
        )
        return self._store(principal, current, name, sections)

    def delete(self, principal: identity.Principal, watchlist_id: str) -> None:
        """Deletes a watchlist.

        Args:
            principal: Owner.
            watchlist_id: List id.

        Raises:
            errors.NotFoundError: If the caller has no such list.
        """
        with self._engine.begin() as connection:
            deleted = connection.execute(
                WATCHLISTS.delete().where(_owned(principal, watchlist_id))
            ).rowcount
        if deleted != 1:
            raise _unknown(watchlist_id)

    def add_item(
        self,
        principal: identity.Principal,
        watchlist_id: str,
        request: models.WatchlistItemInput,
    ) -> models.Watchlist:
        """Appends an instrument to a section of a watchlist.

        Args:
            principal: Owner.
            watchlist_id: List id.
            request: Instrument and optional section (default the last).

        Returns:
            The list; unchanged when it already holds the instrument.

        Raises:
            errors.ValidationFailedError: On a malformed instrument id or a
                full list.
            errors.NotFoundError: If the list or the section is unknown.
        """
        if not models.valid_instrument_id(request.instrument_id):
            raise errors.ValidationFailedError(
                f"instrument_id is not {models.INSTRUMENT_EXAMPLE}"
            )
        current = self.get(principal, watchlist_id)
        sections = [
            section.model_copy(deep=True) for section in current.sections
        ]
        target = sections[-1]
        if request.section_id is not None:
            matching = [
                section
                for section in sections
                if section.section_id == request.section_id
            ]
            if not matching:
                raise errors.NotFoundError(
                    f"watchlist {watchlist_id} has no section "
                    f"{request.section_id}"
                )
            target = matching[0]
        held = current.instrument_ids()
        if request.instrument_id in held:
            return current
        if len(held) >= models.MAX_INSTRUMENTS:
            raise errors.ValidationFailedError(
                f"a watchlist holds at most {models.MAX_INSTRUMENTS} "
                "instruments"
            )
        target.instrument_ids.append(request.instrument_id)
        return self._store(principal, current, current.name, sections)

    def remove_item(
        self,
        principal: identity.Principal,
        watchlist_id: str,
        instrument_id: str,
    ) -> models.Watchlist:
        """Removes an instrument from a watchlist.

        Args:
            principal: Owner.
            watchlist_id: List id.
            instrument_id: Instrument to remove.

        Returns:
            The list; unchanged when it does not hold the instrument.
        """
        current = self.get(principal, watchlist_id)
        if instrument_id not in current.instrument_ids():
            return current
        sections = [
            section.model_copy(
                update={
                    "instrument_ids": [
                        item
                        for item in section.instrument_ids
                        if item != instrument_id
                    ]
                }
            )
            for section in current.sections
        ]
        return self._store(principal, current, current.name, sections)
