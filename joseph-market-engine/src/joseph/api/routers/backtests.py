# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The tenant's persisted strategy backtest runs (``/v1/backtests``).

A strategy run keeps itself here when its request carries ``persist``;
every route needs a bearer token and runs belong to the token's tenant.
The Rust service serves the same routes with the same bodies.
"""

from collections.abc import Callable
from typing import Annotated
from typing import Literal

import fastapi

from joseph.domain import identity
from joseph.scripts import analytics as analytics_lib
from joseph.scripts import models
from joseph.scripts import runs
from joseph.scripts import tearsheet as tearsheet_lib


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

    @router.post(
        "/tearsheet",
        responses={
            200: {
                "description": (
                    "The tearsheet document (``mode=html``) or its JSON "
                    "envelope (``mode=json``, the default)."
                ),
                "content": {
                    "text/html": {"schema": {"type": "string"}},
                    "application/json": {
                        "schema": (
                            analytics_lib.TearsheetExport.model_json_schema()
                        )
                    },
                },
            }
        },
    )
    def export_tearsheet(
        body: analytics_lib.MetricsBundle,
        principal: owner,
        mode: Annotated[
            Literal["html", "json"],
            fastapi.Query(
                description=(
                    "'html' returns the document with attachment "
                    "headers; 'json' wraps it in an envelope for MCP "
                    "callers."
                )
            ),
        ] = "json",
    ) -> fastapi.Response:
        """Renders a metrics bundle as a self-contained HTML tearsheet.

        The document inlines every asset and opens offline. MCP callers
        should pass ``mode=json`` to receive the ``{filename,
        content_type, size_bytes, html}`` envelope; browsers and the
        terminal's download button use ``mode=html``.

        Args:
            body: The metrics contract bundle to render.
            principal: Authenticated tenant owner.
            mode: The response shape.

        Returns:
            The tearsheet document or its JSON envelope.
        """
        del principal  # Unused.
        document = tearsheet_lib.render_tearsheet(body)
        encoded = document.encode("utf-8")
        filename = tearsheet_lib.filename_for(body.meta)
        if mode == "html":
            return fastapi.Response(
                content=encoded,
                media_type="text/html; charset=utf-8",
                headers={
                    "Content-Disposition": (
                        f'attachment; filename="{filename}"'
                    ),
                    "Content-Length": str(len(encoded)),
                },
            )
        envelope = analytics_lib.TearsheetExport(
            filename=filename,
            content_type="text/html",
            size_bytes=len(encoded),
            html=document,
        )
        return fastapi.Response(
            content=envelope.model_dump_json(),
            media_type="application/json",
        )

    return router
