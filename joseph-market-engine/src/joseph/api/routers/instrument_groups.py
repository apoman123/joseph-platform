# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Instrument groups: the crate's presets and the caller's groups.

Every route needs a bearer token. The catalogue lists the system presets
next to the caller's groups, and resolving a group runs its rule through
the Rust resolver against the live registry, stamped with its resolution
time. User groups follow the watchlist shape: they belong to the token's
tenant and user, carry a revision, and mirror a preset or hold explicit
instrument ids.
"""

from collections.abc import Callable
from typing import Annotated

import fastapi

from joseph.domain import identity
from joseph.instrument_groups import models
from joseph.instrument_groups import service
from joseph.instrument_groups import store


def build_router(
    groups: service.InstrumentGroupService,
    user_groups: store.UserGroupStore,
    get_principal: Callable[..., identity.Principal],
) -> fastapi.APIRouter:
    """Builds the instrument-group routes.

    Args:
        groups: Group resolution service.
        user_groups: User-group store.
        get_principal: Bearer-token authentication dependency.

    Returns:
        Router under ``/v1/instrument-groups``.
    """
    router = fastapi.APIRouter(
        prefix="/v1/instrument-groups", tags=["instrument-groups"]
    )
    owner = Annotated[identity.Principal, fastapi.Depends(get_principal)]

    @router.get("")
    def list_instrument_groups(
        principal: owner,
    ) -> models.InstrumentGroupList:
        """Lists the presets and the caller's groups.

        Args:
            principal: Authenticated owner.

        Returns:
            Contract ``InstrumentGroupList``.
        """
        return groups.catalogue(principal)

    @router.post("", status_code=201)
    def create_user_group(
        body: models.UserGroupInput, principal: owner
    ) -> models.UserGroup:
        """Creates a user group (at most 50 per user).

        Names have 1 to 64 characters; a group takes a ``preset_id`` or
        explicit ``instrument_ids`` (at most 1000, each once), not both.

        Args:
            body: Name, optional description and membership source.
            principal: Authenticated owner.

        Returns:
            The new contract ``UserGroup`` at revision 1.
        """
        return user_groups.create(principal, body)

    @router.get("/{group_id}")
    def get_user_group(group_id: str, principal: owner) -> models.UserGroup:
        """Reads one user group.

        Args:
            group_id: User-group id (``ug_...``).
            principal: Authenticated owner.

        Returns:
            Contract ``UserGroup``.
        """
        return user_groups.get(principal, group_id)

    @router.put("/{group_id}")
    def replace_user_group(
        group_id: str, body: models.UserGroupInput, principal: owner
    ) -> models.UserGroup:
        """Renames a user group or replaces its membership source.

        Without ``preset_id``/``instrument_ids`` the source stays. With
        ``revision``, a group changed since that revision answers 409
        ``CONFLICT``.

        Args:
            group_id: User-group id.
            body: New name, optional description and source, and the
                revision read.
            principal: Authenticated owner.

        Returns:
            The contract ``UserGroup`` at the next revision.
        """
        return user_groups.replace(principal, group_id, body)

    @router.delete("/{group_id}", status_code=204)
    def delete_user_group(group_id: str, principal: owner) -> fastapi.Response:
        """Deletes a user group.

        Args:
            group_id: User-group id.
            principal: Authenticated owner.

        Returns:
            Empty 204 response.
        """
        user_groups.delete(principal, group_id)
        return fastapi.Response(status_code=204)

    @router.get("/{group_id}/instruments")
    async def resolve_instruments(
        group_id: str,
        principal: owner,
        top_n: Annotated[
            int | None, fastapi.Query(ge=1, le=models.MAX_INSTRUMENTS)
        ] = None,
    ) -> models.ResolvedGroup:
        """Resolves one preset or user group.

        ``top_n`` overrides a top-N preset's default N. A group whose
        rule needs runtime data the deployment lacks answers 422
        ``MISSING_DATA``.

        Args:
            group_id: Preset or user-group id.
            principal: Authenticated owner.
            top_n: Optional top-N parameter, 1 to 1000.

        Returns:
            Contract ``ResolvedGroup``.
        """
        return await groups.resolve(group_id, top_n=top_n, principal=principal)

    return router
