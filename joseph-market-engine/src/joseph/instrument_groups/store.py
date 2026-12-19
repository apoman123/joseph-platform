# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""User-defined instrument groups of each tenant's users.

Rows live in the ``user_instrument_groups`` table (version 9), one
contract ``UserGroup`` per row as JSON. The store mirrors the watchlist
contract (``joseph/watchlists/service.py``): rows belong to a tenant's
user, ids are ``ug_`` plus 16 hexadecimal digits, every change raises the
group's ``revision`` by one and a write only succeeds on the revision it
read, and every read parses the stored JSON anew so callers never mutate
stored state.
"""

from __future__ import annotations

import json
import secrets
from collections.abc import Callable

import sqlalchemy as sa

from joseph.domain import errors
from joseph.domain import identity
from joseph.instrument_groups import models
from joseph.platform import db

METADATA = sa.MetaData()

USER_GROUPS = sa.Table(
    "user_instrument_groups",
    METADATA,
    sa.Column("tenant_id", sa.String(128), primary_key=True),
    sa.Column("user_id", sa.String(128), primary_key=True),
    sa.Column("group_id", sa.String(32), primary_key=True),
    sa.Column("revision", sa.Integer, nullable=False),
    sa.Column("created_at_ms", sa.BigInteger, nullable=False),
    sa.Column("updated_at_ms", sa.BigInteger, nullable=False),
    sa.Column("body_json", sa.Text, nullable=False),
)


def _body_json(group: models.UserGroup) -> str:
    """Serializes a group the way the service stores it.

    Args:
        group: Group.

    Returns:
        Compact JSON text, non-ASCII characters kept.
    """
    return json.dumps(
        group.model_dump(), separators=(",", ":"), ensure_ascii=False
    )


def new_user_group_id() -> str:
    """Draws a new user-group id.

    Returns:
        ``ug_`` and 16 random lowercase hexadecimal digits.
    """
    return f"ug_{secrets.token_hex(8)}"


def _owned(
    principal: identity.Principal, group_id: str | None = None
) -> sa.ColumnElement[bool]:
    """Selects the caller's rows, or one of them.

    Args:
        principal: Caller.
        group_id: One group, or None for all.

    Returns:
        SQL predicate.
    """
    clauses = [
        USER_GROUPS.c.tenant_id == principal.tenant_id,
        USER_GROUPS.c.user_id == principal.user_id,
    ]
    if group_id is not None:
        clauses.append(USER_GROUPS.c.group_id == group_id)
    return sa.and_(*clauses)


def _unknown(group_id: str) -> errors.NotFoundError:
    """Builds the error for a group the caller does not have.

    Args:
        group_id: Requested id.

    Returns:
        A 404 ``NOT_FOUND`` error.
    """
    return errors.NotFoundError(f"unknown instrument group {group_id}")


class UserGroupStore:
    """Reads and changes the caller's user groups."""

    def __init__(
        self,
        engine: sa.Engine,
        now_ms: Callable[[], int],
        new_id: Callable[[], str] | None = None,
    ) -> None:
        """Connects the store and migrates the database if needed.

        Args:
            engine: Application SQL engine.
            now_ms: Service clock in UTC epoch milliseconds.
            new_id: Group id generator, or None for
                ``new_user_group_id`` (looked up on each call, so a
                recorder can pin it).
        """
        self._engine = engine
        self._now_ms = now_ms
        self._new_id = new_id
        db.migrate(engine)

    def list_owned(
        self, principal: identity.Principal
    ) -> list[models.UserGroup]:
        """Lists the caller's user groups.

        Args:
            principal: Caller.

        Returns:
            Groups, oldest first (ties by id).
        """
        with self._engine.connect() as connection:
            rows: list[str] = list(
                connection.execute(
                    sa.select(USER_GROUPS.c.body_json)
                    .where(_owned(principal))
                    .order_by(
                        USER_GROUPS.c.created_at_ms, USER_GROUPS.c.group_id
                    )
                ).scalars()
            )
            return [models.UserGroup.model_validate_json(row) for row in rows]

    def get(
        self, principal: identity.Principal, group_id: str
    ) -> models.UserGroup:
        """Reads one of the caller's user groups.

        Args:
            principal: Caller.
            group_id: Group id.

        Returns:
            The group.

        Raises:
            errors.NotFoundError: If the caller has no such group.
        """
        with self._engine.connect() as connection:
            body = connection.execute(
                sa.select(USER_GROUPS.c.body_json).where(
                    _owned(principal, group_id)
                )
            ).scalar_one_or_none()
        if body is None:
            raise _unknown(group_id)
        return models.UserGroup.model_validate_json(body)

    def create(
        self, principal: identity.Principal, request: models.UserGroupInput
    ) -> models.UserGroup:
        """Creates a user group.

        Args:
            principal: Owner.
            request: Name, optional description and exactly one
                membership source.

        Returns:
            The new group at revision 1.

        Raises:
            errors.ValidationFailedError: If the name, description or
                membership source breaks a rule.
            errors.ConflictError: If the caller already has the most
                groups.
        """
        name = models.normalize_name(request.name)
        description = (
            models.normalize_description(request.description)
            if request.description is not None
            else ""
        )
        preset_id, instrument_ids = models.normalize_source(
            request.preset_id, request.instrument_ids or []
        )
        now = self._now_ms()
        group = models.UserGroup(
            group_id=(self._new_id or new_user_group_id)(),
            name=name,
            description=description,
            preset_id=preset_id,
            instrument_ids=instrument_ids,
            revision=1,
            created_at_ms=now,
            updated_at_ms=now,
        )
        with self._engine.begin() as connection:
            count = connection.execute(
                sa.select(sa.func.count()).where(_owned(principal))
            ).scalar_one()
            if count >= models.MAX_USER_GROUPS:
                raise errors.ConflictError(
                    f"a user keeps at most {models.MAX_USER_GROUPS} "
                    "instrument groups"
                )
            connection.execute(
                USER_GROUPS.insert().values(
                    tenant_id=principal.tenant_id,
                    user_id=principal.user_id,
                    group_id=group.group_id,
                    revision=1,
                    created_at_ms=now,
                    updated_at_ms=now,
                    body_json=_body_json(group),
                )
            )
        return group

    def _store(
        self,
        principal: identity.Principal,
        previous: models.UserGroup,
        *,
        name: str,
        description: str,
        preset_id: str | None,
        instrument_ids: list[str],
    ) -> models.UserGroup:
        """Saves a change made from a read revision.

        Args:
            principal: Owner.
            previous: The group as read.
            name: New name.
            description: New description.
            preset_id: New preset reference, or None.
            instrument_ids: New member ids.

        Returns:
            The group at the next revision.

        Raises:
            errors.ConflictError: If the group changed meanwhile.
            errors.NotFoundError: If it was deleted meanwhile.
        """
        changed = previous.model_copy(
            update={
                "name": name,
                "description": description,
                "preset_id": preset_id,
                "instrument_ids": instrument_ids,
                "revision": previous.revision + 1,
                "updated_at_ms": self._now_ms(),
            }
        )
        with self._engine.begin() as connection:
            stored = connection.execute(
                USER_GROUPS.update()
                .where(
                    _owned(principal, previous.group_id),
                    USER_GROUPS.c.revision == previous.revision,
                )
                .values(
                    revision=changed.revision,
                    updated_at_ms=changed.updated_at_ms,
                    body_json=_body_json(changed),
                )
            ).rowcount
        if stored != 1:
            self.get(principal, previous.group_id)
            raise errors.ConflictError(
                f"instrument group {previous.group_id} changed meanwhile; "
                "reload it"
            )
        return changed

    def replace(
        self,
        principal: identity.Principal,
        group_id: str,
        request: models.UserGroupInput,
    ) -> models.UserGroup:
        """Renames a user group or replaces its membership source.

        Args:
            principal: Owner.
            group_id: Group id.
            request: New name, optional description and membership source
                (None keeps the stored ones), and the revision the change
                was made from (None skips the check).

        Returns:
            The group at the next revision.

        Raises:
            errors.NotFoundError: If the caller has no such group.
            errors.ValidationFailedError: If the name, description or
                membership source breaks a rule.
            errors.ConflictError: If ``revision`` is not the stored one,
                or the group changed between the read and the write.
        """
        current = self.get(principal, group_id)
        if (
            request.revision is not None
            and request.revision != current.revision
        ):
            raise errors.ConflictError(
                f"instrument group {group_id} is at revision "
                f"{current.revision}, not {request.revision}"
            )
        name = models.normalize_name(request.name)
        description = (
            models.normalize_description(request.description)
            if request.description is not None
            else current.description
        )
        if request.preset_id is None and request.instrument_ids is None:
            preset_id = current.preset_id
            instrument_ids = list(current.instrument_ids)
        else:
            preset_id, instrument_ids = models.normalize_source(
                request.preset_id, request.instrument_ids or []
            )
        return self._store(
            principal,
            current,
            name=name,
            description=description,
            preset_id=preset_id,
            instrument_ids=instrument_ids,
        )

    def delete(self, principal: identity.Principal, group_id: str) -> None:
        """Deletes a user group.

        Args:
            principal: Owner.
            group_id: Group id.

        Raises:
            errors.NotFoundError: If the caller has no such group.
        """
        with self._engine.begin() as connection:
            deleted = connection.execute(
                USER_GROUPS.delete().where(_owned(principal, group_id))
            ).rowcount
        if deleted != 1:
            raise _unknown(group_id)
