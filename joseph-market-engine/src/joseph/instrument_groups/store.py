# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""User-defined instrument groups of each tenant's users.

Groups live in process memory: the settled v1 decision keeps them out of
SQL, because a table would require editing the test schema migrations and
the Rust schema-migrations crate, which is out of this feature's scope.
The store mirrors the watchlist contract (``joseph/watchlists/service.py``)
in memory instead: rows belong to a tenant's user, ids are ``ug_`` plus 16
hexadecimal digits, every change raises the group's ``revision`` by one and
a write only succeeds on the revision it read, and returned rows are deep
copies so callers never mutate stored state.
"""

from __future__ import annotations

import secrets
import threading
from collections.abc import Callable

from joseph.domain import errors
from joseph.domain import identity
from joseph.instrument_groups import models


def new_user_group_id() -> str:
    """Draws a new user-group id.

    Returns:
        ``ug_`` and 16 random lowercase hexadecimal digits.
    """
    return f"ug_{secrets.token_hex(8)}"


def _key(principal: identity.Principal) -> tuple[str, str]:
    """Builds the owner key of a caller.

    Args:
        principal: Caller.

    Returns:
        Tenant and user id pair.
    """
    return (principal.tenant_id, principal.user_id)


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
        now_ms: Callable[[], int],
        new_id: Callable[[], str] | None = None,
    ) -> None:
        """Initializes the empty store.

        Args:
            now_ms: Service clock in UTC epoch milliseconds.
            new_id: Group id generator, or None for
                ``new_user_group_id`` (looked up on each call, so a
                recorder can pin it).
        """
        self._now_ms = now_ms
        self._new_id = new_id
        self._lock = threading.Lock()
        self._rows: dict[tuple[str, str], dict[str, models.UserGroup]] = {}

    def list_owned(
        self, principal: identity.Principal
    ) -> list[models.UserGroup]:
        """Lists the caller's user groups.

        Args:
            principal: Caller.

        Returns:
            Groups, oldest first.
        """
        with self._lock:
            owned = self._rows.get(_key(principal), {})
            return [group.model_copy(deep=True) for group in owned.values()]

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
        with self._lock:
            owned = self._rows.get(_key(principal), {})
            stored = owned.get(group_id)
        if stored is None:
            raise _unknown(group_id)
        return stored.model_copy(deep=True)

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
        with self._lock:
            owned = self._rows.setdefault(_key(principal), {})
            if len(owned) >= models.MAX_USER_GROUPS:
                raise errors.ConflictError(
                    f"a user keeps at most {models.MAX_USER_GROUPS} "
                    "instrument groups"
                )
            owned[group.group_id] = group
        return group.model_copy(deep=True)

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
            errors.ConflictError: If ``revision`` is not the stored one.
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
        changed = current.model_copy(
            update={
                "name": name,
                "description": description,
                "preset_id": preset_id,
                "instrument_ids": instrument_ids,
                "revision": current.revision + 1,
                "updated_at_ms": self._now_ms(),
            }
        )
        with self._lock:
            owned = self._rows.get(_key(principal), {})
            if group_id not in owned:
                raise _unknown(group_id)
            owned[group_id] = changed
        return changed.model_copy(deep=True)

    def delete(self, principal: identity.Principal, group_id: str) -> None:
        """Deletes a user group.

        Args:
            principal: Owner.
            group_id: Group id.

        Raises:
            errors.NotFoundError: If the caller has no such group.
        """
        with self._lock:
            owned = self._rows.get(_key(principal), {})
            if group_id not in owned:
                raise _unknown(group_id)
            del owned[group_id]
