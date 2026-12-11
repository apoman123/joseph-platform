# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Terminal workspace set routes (``/v1/terminal/workspaces``).

No postponed annotations: FastAPI resolves the injected dependency.
"""

from collections.abc import Callable
from typing import Annotated
from typing import Any

import fastapi
import pydantic

from joseph.domain import identity
from joseph.workspaces import service


class TerminalWorkspaceSet(pydantic.BaseModel):
    """A user's Terminal workspaces; the Terminal defines other members.

    Attributes:
        model_config: Keeps the members the Terminal adds.
        schema_version: Version of the Terminal's document format.
        workspaces: The workspaces, one per tab.
    """

    model_config = pydantic.ConfigDict(extra="allow")

    schema_version: int = pydantic.Field(ge=1)
    workspaces: list[dict[str, Any]] = pydantic.Field(
        min_length=1, max_length=service.MAX_WORKSPACES
    )


class TerminalWorkspaceSetEnvelope(pydantic.BaseModel):
    """The caller's stored set with its revision and save time.

    Attributes:
        workspace_set: The set as last saved, or null before the first save.
        revision: Number of saves so far; 0 before the first.
        updated_at_ms: Server time of the last save, UTC epoch
            milliseconds, or null before the first save.
    """

    workspace_set: TerminalWorkspaceSet | None
    revision: int = pydantic.Field(ge=0)
    updated_at_ms: int | None


_PUT_BODY = {
    "required": True,
    "content": {
        "application/json": {
            "schema": {
                "type": "object",
                "required": ["workspace_set"],
                "properties": {
                    "workspace_set": {
                        "$ref": "#/components/schemas/TerminalWorkspaceSet"
                    }
                },
            }
        }
    },
}
"""OpenAPI request body of ``PUT``, which reads the raw body itself."""
_ENVELOPE: dict[int | str, dict[str, Any]] = {
    200: {"model": TerminalWorkspaceSetEnvelope}
}
"""OpenAPI response of both routes."""


async def _limited_body(request: fastapi.Request) -> bytes:
    """Reads the request body, stopping past the size limit.

    Args:
        request: Current request.

    Returns:
        The body; at most one chunk longer than the limit, which
        ``service.parse_put_body`` then refuses.
    """
    chunks: list[bytes] = []
    size = 0
    async for chunk in request.stream():
        chunks.append(chunk)
        size += len(chunk)
        if size > service.MAX_BODY_BYTES:
            break
    return b"".join(chunks)


def build_router(
    *,
    workspaces: service.WorkspaceService,
    get_principal: Callable[..., identity.Principal],
) -> fastapi.APIRouter:
    """Builds the Terminal workspace set router.

    Both routes require a bearer token; ``get_principal`` answers 401
    without a valid one. Each user has one set, which no other user or
    tenant can read or replace.

    Args:
        workspaces: Workspace set service.
        get_principal: Authentication dependency.

    Returns:
        Router serving ``GET`` and ``PUT`` on ``/v1/terminal/workspaces``.
    """
    router = fastapi.APIRouter(tags=["terminal-workspaces"])
    principal_dep = Annotated[
        identity.Principal, fastapi.Depends(get_principal)
    ]

    @router.get(
        "/v1/terminal/workspaces", response_model=None, responses=_ENVELOPE
    )
    def get_workspaces(principal: principal_dep) -> fastapi.Response:
        """Returns the caller's Terminal workspace set.

        Args:
            principal: Caller; only their own set is read.

        Returns:
            ``TerminalWorkspaceSetEnvelope``; before the first save
            ``workspace_set`` and ``updated_at_ms`` are null and
            ``revision`` is 0.
        """
        return fastapi.Response(
            workspaces.get(principal), media_type="application/json"
        )

    @router.put(
        "/v1/terminal/workspaces",
        response_model=None,
        responses=_ENVELOPE,
        openapi_extra={"requestBody": _PUT_BODY},
    )
    def put_workspaces(
        principal: principal_dep,
        body: Annotated[bytes, fastapi.Depends(_limited_body)],
    ) -> fastapi.Response:
        """Replaces the caller's Terminal workspace set.

        The body is ``{"workspace_set": {...}}`` of at most 4 MiB; the set
        needs an integer ``schema_version`` of at least 1 and 1 to 50
        ``workspaces`` objects and is otherwise stored as sent.

        Args:
            principal: Caller; the set is theirs alone.
            body: Raw request body.

        Returns:
            ``TerminalWorkspaceSetEnvelope`` of the stored set, its
            revision one more than before and ``updated_at_ms`` the
            server's clock.

        Raises:
            service.InvalidWorkspaceSetError: If the body is refused (422).
        """
        return fastapi.Response(
            workspaces.put(principal, body), media_type="application/json"
        )

    return router
