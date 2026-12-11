# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for the Terminal workspace set service and its SQL store.

The refused bodies and their field errors mirror the Rust service's
``api::workspaces`` tests, so both services answer them alike.
"""

from __future__ import annotations

import json

import pytest

from joseph.domain import clock
from joseph.domain import identity
from joseph.platform import db
from joseph.workspaces import service
from joseph.workspaces import sql

_BODY = ("body", "must be a JSON object")
_SET = ("body.workspace_set", "must be an object")
_VERSION = (
    "body.workspace_set.schema_version",
    "must be an integer of at least 1",
)
_LIST = (
    "body.workspace_set.workspaces",
    "must be an array of 1 to 50 objects",
)


def _with_workspaces(count: int) -> bytes:
    """Builds a body whose set holds empty workspaces.

    Args:
        count: Number of workspaces.

    Returns:
        The JSON body.
    """
    items = ",".join(["{}"] * count)
    body = {"workspace_set": {"schema_version": 1, "workspaces": []}}
    text = json.dumps(body, separators=(",", ":"))
    return text.replace("[]", f"[{items}]").encode()


def _refusal(raw: bytes) -> tuple[str, str]:
    """Parses a body the service must refuse.

    Args:
        raw: Request body.

    Returns:
        The refusal's single ``(field, message)``.
    """
    with pytest.raises(service.InvalidWorkspaceSetError) as caught:
        service.parse_put_body(raw)
    assert caught.value.message == "The request is invalid."
    assert caught.value.code == "VALIDATION_FAILED"
    [issue] = caught.value.issues
    return issue["path"], issue["message"]


def test_nesting_depth_ignores_strings() -> None:
    """Brackets in strings, even unterminated ones, do not count."""
    assert service.nesting_depth(b"") == 0
    assert service.nesting_depth(b'{"a":[[1],{"b":2}]}') == 3
    assert service.nesting_depth(b'{"a":"[[[\\"{{"}') == 1
    assert service.nesting_depth(b'[["unterminated [[[[') == 2
    assert service.nesting_depth(b"]]][[[[") == 1


def test_set_keeps_member_order() -> None:
    """The stored text keeps the order sent; repeated members keep the last."""
    raw = (
        b'{ "workspace_set" : { "z" : 1, "schema_version" : 2,\n'
        b'"workspaces" : [ { "name" : "a b\\" c", "x" : 1E2 } ] } }'
    )
    text = service.parse_put_body(raw)
    assert list(json.loads(text)) == ["z", "schema_version", "workspaces"]
    assert json.loads(text) == {
        "z": 1,
        "schema_version": 2,
        "workspaces": [{"name": 'a b" c', "x": 100.0}],
    }
    repeated = (
        b'{"workspace_set":1,"workspace_set":'
        b'{"schema_version":1,"workspaces":[{}]}}'
    )
    assert service.parse_put_body(repeated) == (
        '{"schema_version":1,"workspaces":[{}]}'
    )


@pytest.mark.parametrize(
    ("raw", "expected"),
    [
        (b"", _BODY),
        (b"[]", _BODY),
        (b"{", _BODY),
        (b"\xef\xbb\xbf{}", _BODY),
        (b"\xff{}", _BODY),
        (b'{"a":NaN}', _BODY),
        (b'{"a":1e400}', _BODY),
        (b'{"a":' + b"9" * 400 + b"}", _BODY),
        (b'{"a":"\\ud800"}', _BODY),
        (b"{}", _SET),
        (b'{"workspace_set":[]}', _SET),
        (b'{"workspace_set":{"workspaces":[{}]}}', _VERSION),
        (b'{"workspace_set":{"schema_version":0,"workspaces":[{}]}}', _VERSION),
        (
            b'{"workspace_set":{"schema_version":1.0,"workspaces":[{}]}}',
            _VERSION,
        ),
        (
            b'{"workspace_set":{"schema_version":true,"workspaces":[{}]}}',
            _VERSION,
        ),
        (
            b'{"workspace_set":{"schema_version":9223372036854775808,'
            b'"workspaces":[{}]}}',
            _VERSION,
        ),
        (b'{"workspace_set":{"schema_version":1}}', _LIST),
        (_with_workspaces(0), _LIST),
        (_with_workspaces(51), _LIST),
        (b'{"workspace_set":{"schema_version":1,"workspaces":[1]}}', _LIST),
        (
            b"[" * 65 + b"]" * 65,
            ("body", "must nest arrays and objects at most 64 levels deep"),
        ),
    ],
)
def test_refuses_invalid_bodies(raw: bytes, expected: tuple[str, str]) -> None:
    """Each invalid outline names its field like the Rust service."""
    assert _refusal(raw) == expected


def test_size_limit_is_inclusive() -> None:
    """A body of exactly 4 MiB is accepted; one byte more is refused."""
    exact = _with_workspaces(1).ljust(service.MAX_BODY_BYTES, b" ")
    assert service.parse_put_body(exact)
    assert service.parse_put_body(_with_workspaces(50))
    assert _refusal(exact + b" ") == ("body", "must be at most 4194304 bytes")


def test_service_counts_saves_per_user() -> None:
    """Revisions count each user's saves; users and tenants stay apart."""
    engine = db.create_engine("sqlite://")
    now = clock.ManualClock(1_000)
    workspaces = service.WorkspaceService(
        sql.SqlWorkspaceSetRepository(engine), now
    )
    alice = identity.Principal("t1", "alice")
    bob = identity.Principal("t1", "bob")
    other_tenant = identity.Principal("t2", "alice")
    empty = {"workspace_set": None, "revision": 0, "updated_at_ms": None}
    assert json.loads(workspaces.get(alice)) == empty
    first = workspaces.put(alice, _with_workspaces(1))
    assert json.loads(first) == {
        "workspace_set": {"schema_version": 1, "workspaces": [{}]},
        "revision": 1,
        "updated_at_ms": 1_000,
    }
    now.advance(500)
    second = workspaces.put(alice, _with_workspaces(2))
    assert json.loads(second)["revision"] == 2
    assert json.loads(second)["updated_at_ms"] == 1_500
    assert workspaces.get(alice) == second
    assert json.loads(workspaces.get(bob)) == empty
    assert json.loads(workspaces.get(other_tenant)) == empty
    assert (
        json.loads(workspaces.put(other_tenant, _with_workspaces(3)))[
            "revision"
        ]
        == 1
    )
    assert workspaces.get(alice) == second
    with pytest.raises(service.InvalidWorkspaceSetError):
        workspaces.put(bob, b"{}")
    assert json.loads(workspaces.get(bob)) == empty
    engine.dispose()


def test_repository_reads_rows_of_either_runtime() -> None:
    """A row the Rust store wrote (raw text) is served as stored."""
    engine = db.create_engine("sqlite://")
    with engine.begin() as connection:
        connection.execute(
            sql.WORKSPACE_SETS.insert().values(
                tenant_id="t1",
                user_id="u1",
                revision=7,
                body='{"schema_version":3,"workspaces":[{"x":1E2}]}',
                updated_at_ms=42,
            )
        )
    stored = sql.SqlWorkspaceSetRepository(engine).load("t1", "u1")
    assert stored == service.StoredWorkspaceSet(
        7, '{"schema_version":3,"workspaces":[{"x":1E2}]}', 42
    )
    assert service.envelope(stored) == (
        '{"workspace_set":{"schema_version":3,"workspaces":[{"x":1E2}]},'
        '"revision":7,"updated_at_ms":42}'
    )
    engine.dispose()
