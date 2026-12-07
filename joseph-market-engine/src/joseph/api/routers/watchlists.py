# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The caller's named watchlists (``/v1/watchlists``).

Every route needs a bearer token; lists belong to the token's tenant and
user. Screens, portfolio backtests and custom indices take a list's
instruments as their universe, and the MCP server exposes each route as a
tool.
"""

from collections.abc import Callable
from typing import Annotated

import fastapi

from joseph.domain import identity
from joseph.watchlists import models
from joseph.watchlists import service


def build_router(
    watchlists: service.WatchlistService,
    get_principal: Callable[..., identity.Principal],
) -> fastapi.APIRouter:
    """Builds the watchlist routes.

    Args:
        watchlists: Watchlist store.
        get_principal: Bearer-token authentication dependency.

    Returns:
        Router under ``/v1/watchlists``.
    """
    router = fastapi.APIRouter(prefix="/v1/watchlists", tags=["watchlists"])
    owner = Annotated[identity.Principal, fastapi.Depends(get_principal)]

    @router.get("")
    def list_watchlists(principal: owner) -> models.WatchlistList:
        """Lists the caller's watchlists, oldest first.

        Args:
            principal: Authenticated owner.

        Returns:
            Contract ``WatchlistList``.
        """
        return watchlists.list_owned(principal)

    @router.post("", status_code=201)
    def create_watchlist(
        body: models.WatchlistInput, principal: owner
    ) -> models.Watchlist:
        """Creates a watchlist (at most 50 per user).

        Names have 1 to 64 characters; a list has 1 to 50 sections and at
        most 1000 instruments, each once. Without ``sections`` the list
        starts with one empty untitled section.

        Args:
            body: Name and optional sections.
            principal: Authenticated owner.

        Returns:
            The new contract ``Watchlist`` at revision 1.
        """
        return watchlists.create(principal, body)

    @router.get("/{watchlist_id}")
    def get_watchlist(watchlist_id: str, principal: owner) -> models.Watchlist:
        """Reads one watchlist.

        Args:
            watchlist_id: List id.
            principal: Authenticated owner.

        Returns:
            Contract ``Watchlist``.
        """
        return watchlists.get(principal, watchlist_id)

    @router.put("/{watchlist_id}")
    def replace_watchlist(
        watchlist_id: str, body: models.WatchlistInput, principal: owner
    ) -> models.Watchlist:
        """Renames a watchlist or replaces its sections and their order.

        Without ``sections`` the sections stay. With ``revision``, a list
        changed since that revision answers 409 ``CONFLICT``.

        Args:
            watchlist_id: List id.
            body: New name, optional sections and the revision read.
            principal: Authenticated owner.

        Returns:
            The contract ``Watchlist`` at the next revision.
        """
        return watchlists.replace(principal, watchlist_id, body)

    @router.delete("/{watchlist_id}", status_code=204)
    def delete_watchlist(
        watchlist_id: str, principal: owner
    ) -> fastapi.Response:
        """Deletes a watchlist.

        Args:
            watchlist_id: List id.
            principal: Authenticated owner.

        Returns:
            Empty 204 response.
        """
        watchlists.delete(principal, watchlist_id)
        return fastapi.Response(status_code=204)

    @router.post("/{watchlist_id}/items")
    def add_watchlist_item(
        watchlist_id: str, body: models.WatchlistItemInput, principal: owner
    ) -> models.Watchlist:
        """Appends an instrument to a watchlist section (default the last).

        An instrument the list already holds changes nothing.

        Args:
            watchlist_id: List id.
            body: Instrument and optional section.
            principal: Authenticated owner.

        Returns:
            The contract ``Watchlist``.
        """
        return watchlists.add_item(principal, watchlist_id, body)

    @router.delete("/{watchlist_id}/items")
    def remove_watchlist_item(
        watchlist_id: str, instrument_id: str, principal: owner
    ) -> models.Watchlist:
        """Removes an instrument from a watchlist.

        An instrument the list does not hold changes nothing.

        Args:
            watchlist_id: List id.
            instrument_id: Instrument to remove.
            principal: Authenticated owner.

        Returns:
            The contract ``Watchlist``.
        """
        return watchlists.remove_item(principal, watchlist_id, instrument_id)

    return router
