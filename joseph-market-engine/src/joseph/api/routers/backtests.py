# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The tenant's persisted strategy backtest runs (``/v1/backtests``).

A strategy run keeps itself here when its request carries ``persist``;
every route needs a bearer token and runs belong to the token's tenant.
The Rust service serves the same routes with the same bodies.
"""

from collections.abc import Callable
from typing import Annotated

import fastapi

from joseph.domain import identity
from joseph.scripts import models
from joseph.scripts import runs


def build_router(
    history: runs.BacktestRuns,
    get_principal: Callable[..., identity.Principal],
) -> fastapi.APIRouter:
    """Builds the backtest history routes.

    Args:
        history: Backtest run history.
        get_principal: Bearer-token authentication dependency.

    Returns:
        Router under ``/v1/backtests``.
    """
    router = fastapi.APIRouter(prefix="/v1/backtests", tags=["backtests"])
    owner = Annotated[identity.Principal, fastapi.Depends(get_principal)]

    @router.get("")
    def list_runs(principal: owner) -> models.BacktestRunList:
        """Lists the tenant's persisted runs, newest first.

        Args:
            principal: Authenticated owner.

        Returns:
            Contract ``BacktestRunList``.
        """
        return history.list_runs(principal)

    @router.get("/{run_id}")
    def get_run(run_id: str, principal: owner) -> models.BacktestRun:
        """Reads one persisted run with its Summary and report.

        Args:
            run_id: Run id.
            principal: Authenticated owner.

        Returns:
            Contract ``BacktestRun``.
        """
        return history.get(principal, run_id)

    @router.delete("/{run_id}", status_code=204)
    def delete_run(run_id: str, principal: owner) -> fastapi.Response:
        """Deletes a persisted run.

        Args:
            run_id: Run id.
            principal: Authenticated owner.

        Returns:
            Empty 204 response.
        """
        history.delete(principal, run_id)
        return fastapi.Response(status_code=204)

    return router
