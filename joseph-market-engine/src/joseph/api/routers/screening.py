# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The screener: screens, preset lists, column sources and saved setups.

Every route needs a bearer token. A screen evaluates a watchlist, a
venue's preset list or a venue's instruments: fixed price, change, volume
and performance columns, up to 15 indicator or script value columns and
filters on any of them. It runs as a background job; the MCP server
exposes each route as a tool, so an agent can build, run and read a
screen.

Every route runs on the event loop, like the screen jobs that write the
same rows: an in-memory SQLite database (tests, DEMO) is one connection
shared by all threads, and a read on a worker thread could roll back a
job's write in flight.
"""

from collections.abc import Callable
from typing import Annotated

import fastapi

from joseph.domain import identity
from joseph.screening import models
from joseph.screening import service
from joseph.screening import setups


def build_router(
    screens: service.Screens,
    saved: setups.SetupService,
    get_principal: Callable[..., identity.Principal],
) -> fastapi.APIRouter:
    """Builds the screener routes.

    Args:
        screens: Screen jobs and catalog questions.
        saved: Saved setups.
        get_principal: Bearer-token authentication dependency.

    Returns:
        Router of ``/v1/screens``, ``/v1/screener`` and
        ``/v1/screener-setups``.
    """
    router = fastapi.APIRouter(tags=["screener"])
    owner = Annotated[identity.Principal, fastapi.Depends(get_principal)]

    @router.post("/v1/screens", status_code=202)
    async def run_screen(
        body: models.ScreenInput, principal: owner
    ) -> models.ScreenJob:
        """Starts a screen in the background.

        The universe is a watchlist (``{"kind": "watchlist",
        "watchlist_id"}``), a preset list (``{"kind": "preset",
        "preset_id"}``) or a venue (``{"kind": "venue", "venue",
        "market_type", "query"}``). Every row has the fixed columns
        ``price``, ``change``, ``change_pct``, ``volume``, ``perf_1w``,
        ``perf_1m``, ``perf_3m``, ``perf_6m``, ``perf_ytd`` and ``perf_1y``
        (from daily bars) and up to 15 value columns, each a script's plot
        (``plot``), alert condition (``alertcondition``) or Filter decision
        on bars of its own timeframe. Filters (AND) compare a column with a
        value, with ``value`` and ``value2``, or with another column
        (``against``), or look for a cross within the last ``within`` bars;
        ``closed`` leaves out forming bars.

        Args:
            body: The screen.
            principal: Authenticated author.

        Returns:
            The pending job; poll ``GET /v1/screens/{job_id}``.
        """
        return screens.submit(principal, body)

    @router.get("/v1/screens/{job_id}")
    async def get_screen(job_id: str, principal: owner) -> models.ScreenJob:
        """Reads a screen's progress, rows and failed instruments.

        Args:
            job_id: Screen job id.
            principal: Authenticated owner.

        Returns:
            The job.
        """
        return screens.get(principal, job_id)

    @router.post("/v1/screens/{job_id}/cancel")
    async def cancel_screen(job_id: str, principal: owner) -> models.ScreenJob:
        """Cancels a screen, keeping the rows found so far.

        Args:
            job_id: Screen job id.
            principal: Authenticated author.

        Returns:
            The cancelled or finished job.
        """
        return screens.cancel(principal, job_id)

    @router.post("/v1/screens/{job_id}/retry", status_code=202)
    async def retry_screen(job_id: str, principal: owner) -> models.ScreenJob:
        """Evaluates a finished screen's failed instruments again.

        Args:
            job_id: Screen job id.
            principal: Authenticated author.

        Returns:
            The running job, or the job unchanged when nothing failed.
        """
        return screens.retry(principal, job_id)

    @router.get("/v1/screener/presets")
    async def list_screener_presets(
        principal: owner,
    ) -> models.ScreenPresetList:
        """Lists the preset instrument lists of the enabled venues.

        Args:
            principal: Authenticated caller.

        Returns:
            Presets a screen's universe can name.
        """
        del principal  # Unused.
        return screens.presets()

    @router.get("/v1/screener/outputs")
    async def get_screener_outputs(
        principal: owner,
        script_id: Annotated[str, fastapi.Query(max_length=200)],
        version: Annotated[int | None, fastapi.Query(ge=1)] = None,
    ) -> models.ScreenSourceOutputs:
        """Describes what a script offers a value column.

        Pine scripts list their plots, the plots their ``display``
        shows in the Pine Screener and their ``alertcondition()`` titles
        before any run; Python scripts report their plots in a screen's
        ``columns``.

        Args:
            principal: Authenticated caller.
            script_id: Catalog id or own script slug.
            version: Own script version; latest when omitted.

        Returns:
            Inputs, defaults, plots and alert conditions.
        """
        return screens.outputs(principal, script_id, version)

    @router.get("/v1/screener-setups")
    async def list_screener_setups(
        principal: owner,
    ) -> models.ScreenerSetupList:
        """Lists the caller's saved screener setups, oldest first.

        Args:
            principal: Authenticated owner.

        Returns:
            The setups.
        """
        return saved.list_owned(principal)

    @router.post("/v1/screener-setups", status_code=201)
    async def create_screener_setup(
        body: models.ScreenerSetupInput, principal: owner
    ) -> models.ScreenerSetup:
        """Saves a screen with its name and view (at most 50 per user).

        Args:
            body: Name, screen and view.
            principal: Authenticated owner.

        Returns:
            The setup at revision 1.
        """
        return saved.create(principal, body)

    @router.get("/v1/screener-setups/{setup_id}")
    async def get_screener_setup(
        setup_id: str, principal: owner
    ) -> models.ScreenerSetup:
        """Reads one saved setup.

        Args:
            setup_id: Setup id.
            principal: Authenticated owner.

        Returns:
            The setup.
        """
        return saved.get(principal, setup_id)

    @router.put("/v1/screener-setups/{setup_id}")
    async def replace_screener_setup(
        setup_id: str, body: models.ScreenerSetupInput, principal: owner
    ) -> models.ScreenerSetup:
        """Replaces a saved setup; a stale ``revision`` answers 409.

        Args:
            setup_id: Setup id.
            body: New name, screen and view, and the revision they were
                made from.
            principal: Authenticated owner.

        Returns:
            The setup at the next revision.
        """
        return saved.replace(principal, setup_id, body)

    @router.delete("/v1/screener-setups/{setup_id}", status_code=204)
    async def delete_screener_setup(
        setup_id: str, principal: owner
    ) -> fastapi.Response:
        """Deletes a saved setup.

        Args:
            setup_id: Setup id.
            principal: Authenticated owner.

        Returns:
            An empty 204 response.
        """
        saved.delete(principal, setup_id)
        return fastapi.Response(status_code=204)

    return router
