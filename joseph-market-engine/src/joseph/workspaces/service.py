# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Validation and storage of each user's Terminal workspace set.

The Terminal owns the set's document format and migrates it itself, so
the service checks only its outline: a JSON object body whose
``workspace_set`` is an object with an integer ``schema_version`` of at
least 1 and 1 to 50 ``workspaces`` objects, in at most 4 MiB and 64
levels of nesting. Everything else is stored as sent, member order
included, one set per ``(tenant_id, user_id)``.

The Rust Market service applies the same checks in the same order with the
same field errors (``crates/market-engine/src/api/workspaces.rs``), so the
two services answer every body alike.
"""

from __future__ import annotations

import dataclasses
import json
import math
import re
from typing import NoReturn
from typing import Protocol

from joseph.domain import clock as clock_lib
from joseph.domain import errors
from joseph.domain import identity

MAX_BODY_BYTES = 4_194_304
"""Largest accepted ``PUT`` body, in bytes (4 MiB)."""
MAX_DEPTH = 64
"""Deepest accepted nesting of arrays and objects in a ``PUT`` body."""
MAX_WORKSPACES = 50
"""Most workspaces one set may hold."""

INVALID_REQUEST = "The request is invalid."
"""Message of every refused body; ``field_errors`` say why."""
TOO_LARGE = f"must be at most {MAX_BODY_BYTES} bytes"
"""Field message of a body over ``MAX_BODY_BYTES``."""
TOO_DEEP = f"must nest arrays and objects at most {MAX_DEPTH} levels deep"
"""Field message of a body nested deeper than ``MAX_DEPTH``."""
NOT_AN_OBJECT = "must be a JSON object"
"""Field message of a body that is not a JSON object."""
SET_NOT_AN_OBJECT = "must be an object"
"""Field message of a missing or non-object ``workspace_set``."""
BAD_SCHEMA_VERSION = "must be an integer of at least 1"
"""Field message of an invalid ``schema_version``."""
BAD_WORKSPACES = f"must be an array of 1 to {MAX_WORKSPACES} objects"
"""Field message of an invalid ``workspaces`` list."""

_EMPTY = '{"workspace_set":null,"revision":0,"updated_at_ms":null}'
"""Envelope of a user who has not saved a set yet."""
# A JSON string, or an unterminated one running to the end of the text.
_STRING = re.compile(rb'"[^"\\]*(?:\\.[^"\\]*)*"?', re.DOTALL)
_NOT_BRACKET = re.compile(rb"[^\[\]{}]")
_INT64_MAX = 2**63 - 1
"""Largest ``schema_version``: the Rust service reads it as an ``i64``."""


class InvalidWorkspaceSetError(errors.ValidationFailedError):
    """A refused ``PUT`` body, naming the invalid field.

    Attributes:
        issues: One ``{"path", "message"}`` mapping, which the API renders
            as the response's ``field_errors``.
    """

    def __init__(self, field: str, message: str) -> None:
        """Initializes the error.

        Args:
            field: Dotted path of the invalid input, such as
                ``body.workspace_set``.
            message: What the field must be.
        """
        super().__init__(INVALID_REQUEST)
        self.issues = [{"path": field, "message": message}]


@dataclasses.dataclass(frozen=True, slots=True)
class StoredWorkspaceSet:
    """One user's saved workspace set.

    Attributes:
        revision: Number of saves so far, from 1.
        body: The set as compact JSON text.
        updated_at_ms: Time of the last save, UTC epoch milliseconds.
    """

    revision: int
    body: str
    updated_at_ms: int


class WorkspaceSetRepository(Protocol):
    """A store of one workspace set per user."""

    def load(self, tenant_id: str, user_id: str) -> StoredWorkspaceSet | None:
        """Reads a user's set.

        Args:
            tenant_id: Owning tenant.
            user_id: Owning user within the tenant.

        Returns:
            The stored set, or ``None`` before the first save.
        """
        ...

    def save(self, tenant_id: str, user_id: str, body: str, now_ms: int) -> int:
        """Replaces a user's set and counts the save.

        Args:
            tenant_id: Owning tenant.
            user_id: Owning user within the tenant.
            body: The set as JSON text.
            now_ms: Save time, UTC epoch milliseconds.

        Returns:
            The new revision: 1 for the first save, else the previous one
            plus 1.
        """
        ...


def nesting_depth(raw: bytes) -> int:
    """Returns the deepest nesting of arrays and objects in JSON text.

    Brackets inside strings do not count, and an unterminated string runs
    to the end of the text, so the result is defined for any bytes.

    Args:
        raw: Request body.

    Returns:
        The maximum number of open brackets at any point.
    """
    brackets = _NOT_BRACKET.sub(b"", _STRING.sub(b"", raw))
    depth = 0
    deepest = 0
    for byte in brackets:
        if byte in b"[{":
            depth += 1
            deepest = max(deepest, depth)
        else:
            depth -= 1
    return deepest


def _finite_float(text: str) -> float:
    """Parses a JSON fraction or exponent number, refusing overflow.

    Args:
        text: Number text.

    Returns:
        The number.

    Raises:
        ValueError: If it does not fit a finite double.
    """
    value = float(text)
    if not math.isfinite(value):
        raise ValueError("number out of range")
    return value


def _finite_int(text: str) -> int:
    """Parses a JSON integer, refusing one beyond the double range.

    Args:
        text: Integer text.

    Returns:
        The integer.

    Raises:
        ValueError: If it does not fit a finite double.
    """
    if not math.isfinite(float(text)):
        raise ValueError("number out of range")
    return int(text)


def _no_constant(text: str) -> NoReturn:
    """Refuses ``NaN`` and ``Infinity``, which are not JSON.

    Args:
        text: The constant.

    Raises:
        ValueError: Always.
    """
    raise ValueError(f"{text} is not JSON")


def _is_object_list(value: object) -> bool:
    """Checks the ``workspaces`` member.

    Args:
        value: Member value.

    Returns:
        Whether it is a list of 1 to ``MAX_WORKSPACES`` objects.
    """
    if not isinstance(value, list):
        return False
    if not 1 <= len(value) <= MAX_WORKSPACES:
        return False
    return all(isinstance(item, dict) for item in value)


def parse_put_body(raw: bytes) -> str:
    """Validates a ``PUT /v1/terminal/workspaces`` body.

    Checks, in order: size, nesting, JSON object (UTF-8 text, finite
    numbers, no unpaired surrogates), ``workspace_set``, its
    ``schema_version`` and its ``workspaces``.

    Args:
        raw: Request body.

    Returns:
        The ``workspace_set`` member as compact JSON text, members in the
        order sent.

    Raises:
        InvalidWorkspaceSetError: Naming the first check that failed.
    """
    if len(raw) > MAX_BODY_BYTES:
        raise InvalidWorkspaceSetError("body", TOO_LARGE)
    if nesting_depth(raw) > MAX_DEPTH:
        raise InvalidWorkspaceSetError("body", TOO_DEEP)
    try:
        body = json.loads(
            raw.decode("utf-8"),
            parse_float=_finite_float,
            parse_int=_finite_int,
            parse_constant=_no_constant,
        )
        # Escapes of unpaired surrogates parse, but are not text.
        json.dumps(body, ensure_ascii=False).encode("utf-8")
    except ValueError as err:
        raise InvalidWorkspaceSetError("body", NOT_AN_OBJECT) from err
    if not isinstance(body, dict):
        raise InvalidWorkspaceSetError("body", NOT_AN_OBJECT)
    workspace_set = body.get("workspace_set")
    if not isinstance(workspace_set, dict):
        raise InvalidWorkspaceSetError("body.workspace_set", SET_NOT_AN_OBJECT)
    version = workspace_set.get("schema_version")
    if type(version) is not int or not 1 <= version <= _INT64_MAX:
        raise InvalidWorkspaceSetError(
            "body.workspace_set.schema_version", BAD_SCHEMA_VERSION
        )
    if not _is_object_list(workspace_set.get("workspaces")):
        raise InvalidWorkspaceSetError(
            "body.workspace_set.workspaces", BAD_WORKSPACES
        )
    return json.dumps(workspace_set, ensure_ascii=False, separators=(",", ":"))


def envelope(stored: StoredWorkspaceSet | None) -> str:
    """Renders the response of both routes.

    Args:
        stored: The caller's set, or ``None`` before the first save.

    Returns:
        ``{"workspace_set", "revision", "updated_at_ms"}`` as JSON text,
        the set spliced in as stored.
    """
    if stored is None:
        return _EMPTY
    return (
        f'{{"workspace_set":{stored.body},"revision":{stored.revision},'
        f'"updated_at_ms":{stored.updated_at_ms}}}'
    )


class WorkspaceService:
    """The caller's view of their own workspace set."""

    def __init__(
        self, repository: WorkspaceSetRepository, clock: clock_lib.Clock
    ) -> None:
        """Initializes the service.

        Args:
            repository: Set store.
            clock: Source of ``updated_at_ms``.
        """
        self._repository = repository
        self._clock = clock

    def get(self, principal: identity.Principal) -> str:
        """Returns the caller's set.

        Args:
            principal: Caller; the set is theirs alone.

        Returns:
            The envelope as JSON text; ``workspace_set`` null and
            ``revision`` 0 before the first save.
        """
        return envelope(
            self._repository.load(principal.tenant_id, principal.user_id)
        )

    def put(self, principal: identity.Principal, raw: bytes) -> str:
        """Validates and stores the caller's set.

        Args:
            principal: Caller; the set is theirs alone.
            raw: Request body ``{"workspace_set": {...}}``.

        Returns:
            The stored envelope as JSON text.

        Raises:
            InvalidWorkspaceSetError: If the body is refused (422).
        """
        body = parse_put_body(raw)
        now_ms = self._clock.now_ms()
        revision = self._repository.save(
            principal.tenant_id, principal.user_id, body, now_ms
        )
        return envelope(StoredWorkspaceSet(revision, body, now_ms))
