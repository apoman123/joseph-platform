# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The tenant's multi-instrument backtest runs (``/v1/backtests/multi``).

A long batch runs as a background job on the script-jobs pattern: the
launch answers 202 with the new run id, polling exposes its status, and
the finished run keeps every instrument's outcome, the aggregate report
and the single-run ids the completed runs were kept under. A failing
instrument stays an error entry of the batch, never an HTTP failure.
Every route needs a bearer token and runs belong to the token's tenant.
Mount this router before the single-run router, so ``/multi`` is not read
as a run id.
"""

from collections.abc import Callable
from typing import Annotated

import fastapi

from joseph.domain import identity
from joseph.scripts import multi_models
from joseph.scripts import multi_runs


def build_router(
    service: multi_runs.MultiRunJobs,
    get_principal: Callable[..., identity.Principal],
) -> fastapi.APIRouter:
    """Builds the multi-backtest routes.

    Args:
        service: Multi-run store and background job launcher.
        get_principal: Bearer-token authentication dependency.

    Returns:
        Router under ``/v1/backtests`` with the multi-run controls.
    """
    router = fastapi.APIRouter(prefix="/v1/backtests", tags=["backtests"])
    owner = Annotated[identity.Principal, fastapi.Depends(get_principal)]

    @router.post("/multi", status_code=202)
    async def launch_multi_run(
        body: multi_models.MultiRunRequest, principal: owner
    ) -> multi_runs.MultiRunLaunch:
        """Launches a multi-instrument backtest without blocking HTTP.

        Args:
            body: The script, window, selection and simulation settings.
            principal: Authenticated owner.

        Returns:
            The pending multi-run to poll at ``/v1/backtests/multi``.
        """
        return service.submit(principal, body)

    @router.get("/multi")
    def list_multi_runs(principal: owner) -> multi_runs.MultiRunList:
        """Lists the tenant's persisted multi-runs, newest first.

        Args:
            principal: Authenticated owner.

        Returns:
            Contract ``MultiRunList``.
        """
        return service.list_runs(principal)

    @router.get("/multi/{run_id}")
    def get_multi_run(run_id: str, principal: owner) -> multi_runs.MultiRun:
        """Reads one multi-run with its outcomes and aggregate report.

        Args:
            run_id: Multi-run id.
            principal: Authenticated owner.

        Returns:
            Contract ``MultiRun``.
        """
        return service.get(principal, run_id)

    @router.post("/multi/{run_id}/cancel")
    async def cancel_multi_run(
        run_id: str, principal: owner
    ) -> multi_runs.MultiRun:
        """Cancels a multi-run, abandoning the instruments still working.

        The in-flight batch stops at its next suspension point and the
        run keeps its record: the history shows it ``cancelled``, with
        no outcome entry, because the batch keeps its outcomes only
        when every instrument finishes. A run that already finished
        answers unchanged.

        Args:
            run_id: Multi-run id.
            principal: Authenticated owner.

        Returns:
            The cancelled, or already finished, multi-run.
        """
        return service.cancel(principal, run_id)

    @router.delete("/multi/{run_id}", status_code=204)
    def delete_multi_run(run_id: str, principal: owner) -> fastapi.Response:
        """Deletes a multi-run.

        Args:
            run_id: Multi-run id.
            principal: Authenticated owner.

        Returns:
            Empty 204 response.
        """
        service.delete(principal, run_id)
        return fastapi.Response(status_code=204)

    return router
