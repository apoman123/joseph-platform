# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Integration tests for the Terminal workspace set API."""

from __future__ import annotations

import dataclasses
import json
from collections.abc import Iterator

import pytest
from fastapi import testclient

from joseph import bootstrap
from joseph.domain import clock
from joseph.platform import config

_PATH = "/v1/terminal/workspaces"
_NOW_MS = 1_795_538_833_250
_ALICE = {"Authorization": "Bearer ws-alice"}
_BOB = {"Authorization": "Bearer ws-bob"}
_CAROL = {"Authorization": "Bearer ws-carol"}
_EMPTY = {"workspace_set": None, "revision": 0, "updated_at_ms": None}


@pytest.fixture
def manual_clock() -> clock.ManualClock:
    """Provides the service clock.

    Returns:
        A clock the test advances.
    """
    return clock.ManualClock(_NOW_MS)


@pytest.fixture
def client(manual_clock: clock.ManualClock) -> Iterator[testclient.TestClient]:
    """Runs the full app on the DEMO venue with three users.

    Args:
        manual_clock: Service clock.

    Yields:
        A client; ``ws-alice`` and ``ws-bob`` are two users of tenant-a,
        ``ws-carol`` a user of tenant-b with Alice's user id.
    """
    settings = dataclasses.replace(
        config.Settings(),
        demo_only=True,
        database_url="sqlite://",
        strategy_activations_enabled=False,
        dev_tokens=config.parse_dev_tokens(
            "ws-alice:tenant-a:alice,ws-bob:tenant-a:bob,"
            "ws-carol:tenant-b:alice"
        ),
    )
    app = bootstrap.create_application(
        bootstrap.build_container(settings, clock=manual_clock)
    )
    with testclient.TestClient(app) as test_client:
        yield test_client


def _set(name: str) -> dict[str, object]:
    """Builds a workspace set with Terminal-defined members.

    Args:
        name: Name of its one workspace.

    Returns:
        A set whose members are not in sorted order.
    """
    return {
        "schema_version": 3,
        "workspaces": [
            {"name": name, "layout": {"kind": "split", "panes": [1, 2]}}
        ],
        "active_workspace": 0,
    }


def test_requires_a_bearer_token(client: testclient.TestClient) -> None:
    """Both routes answer 401 without a token, before reading the body."""
    assert client.get(_PATH).status_code == 401
    refused = client.put(_PATH, content=b"not json")
    assert refused.status_code == 401
    assert refused.json()["code"] == "UNAUTHENTICATED"


def test_saves_and_reads_per_user(
    client: testclient.TestClient, manual_clock: clock.ManualClock
) -> None:
    """Revisions count saves; another user or tenant never sees the set."""
    assert client.get(_PATH, headers=_ALICE).json() == _EMPTY
    saved = client.put(
        _PATH, headers=_ALICE, json={"workspace_set": _set("Main")}
    )
    assert saved.status_code == 200, saved.text
    assert saved.headers["content-type"] == "application/json"
    assert saved.json() == {
        "workspace_set": _set("Main"),
        "revision": 1,
        "updated_at_ms": _NOW_MS,
    }
    assert list(saved.json()["workspace_set"]) == [
        "schema_version",
        "workspaces",
        "active_workspace",
    ]
    assert client.get(_PATH, headers=_ALICE).json() == saved.json()
    assert client.get(_PATH, headers=_BOB).json() == _EMPTY
    assert client.get(_PATH, headers=_CAROL).json() == _EMPTY
    manual_clock.advance(2_000)
    again = client.put(
        _PATH, headers=_ALICE, json={"workspace_set": _set("Second")}
    )
    assert again.json()["revision"] == 2
    assert again.json()["updated_at_ms"] == _NOW_MS + 2_000
    carol = client.put(
        _PATH, headers=_CAROL, json={"workspace_set": _set("Carol")}
    )
    assert carol.json()["revision"] == 1
    assert client.get(_PATH, headers=_ALICE).json() == again.json()
    assert client.get(_PATH, headers=_CAROL).json() == carol.json()
    assert client.get(_PATH, headers=_BOB).json() == _EMPTY


@pytest.mark.parametrize(
    ("body", "field", "message"),
    [
        (b"[1]", "body", "must be a JSON object"),
        (b'{"workspace_set": null}', "body.workspace_set", "must be an object"),
        (
            json.dumps(
                {"workspace_set": {"schema_version": "3", "workspaces": [{}]}}
            ).encode(),
            "body.workspace_set.schema_version",
            "must be an integer of at least 1",
        ),
        (
            json.dumps(
                {"workspace_set": {"schema_version": 1, "workspaces": {}}}
            ).encode(),
            "body.workspace_set.workspaces",
            "must be an array of 1 to 50 objects",
        ),
        (b" " * 4_194_305, "body", "must be at most 4194304 bytes"),
    ],
)
def test_refuses_invalid_bodies(
    client: testclient.TestClient, body: bytes, field: str, message: str
) -> None:
    """A refused body is a 422 with one field error and stores nothing."""
    refused = client.put(_PATH, headers=_ALICE, content=body)
    assert refused.status_code == 422
    answer = refused.json()
    assert answer["code"] == "VALIDATION_FAILED"
    assert answer["message"] == "The request is invalid."
    assert answer["retryable"] is False
    assert answer["field_errors"] == [{"field": field, "message": message}]
    assert client.get(_PATH, headers=_ALICE).json() == _EMPTY


def test_openapi_documents_the_routes(client: testclient.TestClient) -> None:
    """The contract names the envelope and the request body."""
    document = client.get("/openapi.json").json()
    route = document["paths"][_PATH]
    put_schema = route["put"]["requestBody"]["content"]["application/json"]
    assert put_schema["schema"]["required"] == ["workspace_set"]
    for method in ("get", "put"):
        schema = route[method]["responses"]["200"]["content"][
            "application/json"
        ]["schema"]
        assert schema == {
            "$ref": "#/components/schemas/TerminalWorkspaceSetEnvelope"
        }
    assert "TerminalWorkspaceSet" in document["components"]["schemas"]
