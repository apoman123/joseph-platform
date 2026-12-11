# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

r"""Records Python Market workspace set responses as goldens for Rust.

Runs the Python Market application in process on the DEMO venue with a
fixed clock, replays a sequence of ``/v1/terminal/workspaces`` requests of
three users (two of one tenant, one of another tenant with the first user's
id), advancing the clock by ``STEP_MS`` before each, and writes every
response to ``crates/market-engine/fixtures/v1/workspaces-cases.json``.
``PUT`` bodies are sent as raw text, padded with spaces to ``pad_to`` bytes
when set, so both services receive the same bytes; the text of each 200
response is kept, so member order and number spelling are compared too.
Trace ids are removed from error bodies. The Rust test
``tests/workspaces_api.rs`` replays the requests against the Rust service.

Run from the repository root::

    uv run --project joseph-market-engine \
        python tools/market_workspaces_goldens.py
    uv run --project joseph-market-engine \
        python tools/market_workspaces_goldens.py --check
"""

from __future__ import annotations

import argparse
import dataclasses
import json
import pathlib
import sys
from typing import Any

from fastapi import testclient

from joseph import bootstrap
from joseph.domain import clock
from joseph.platform import config

ROOT = pathlib.Path(__file__).resolve().parents[1]
OUT = ROOT / "crates" / "market-engine" / "fixtures" / "v1"
NOW_MS = 1_795_538_833_250
"""Fixed service clock: Tuesday 24 Nov 2026."""
STEP_MS = 1_000
"""Clock advance before each request."""
PATH = "/v1/terminal/workspaces"
USERS = {
    "alice": {"token": "ws-token-alice", "tenant": "t1", "user": "alice"},
    "bob": {"token": "ws-token-bob", "tenant": "t1", "user": "bob"},
    "carol": {"token": "ws-token-carol", "tenant": "t2", "user": "alice"},
}
"""Bearer token, tenant and user id of each caller."""

_MAIN = (
    '{ "workspace_set": { "schema_version": 3, "workspaces": [\n'
    '  { "name": "Main", "layout": { "kind": "split", "ratio": 0.5,'
    ' "panes": [ "BTC", "ETH" ] } },\n'
    '  { "name": "Équités 株", "pinned": true, "note": null,'
    ' "path": "a \\"quoted\\" \\\\ line\\nbreak" } ],\n'
    '  "active": 1, "z_order": [ 2, 1 ], "big": 123456789012345678901234567890'
    " } }"
)
"""A set in Python's spelling of numbers and strings, with whitespace."""
_SECOND = (
    '{"workspace_set":{"workspaces":[{"name":"Only"}],"schema_version":4}}'
)
_CAROL = '{"workspace_set":{"schema_version":1,"workspaces":[{"name":"C"}]}}'
_VALID = '{"workspace_set":{"schema_version":1,"workspaces":[{}]}}'


def _workspaces(count: int) -> str:
    """Builds a body whose set holds empty workspaces.

    Args:
        count: Number of workspaces.

    Returns:
        The JSON body text.
    """
    items = ",".join(["{}"] * count)
    return _VALID.replace("[{}]", f"[{items}]")


CASES: list[tuple[str, str | None, str | None, int | None]] = [
    ("GET", None, None, None),
    ("GET", "alice", None, None),
    ("PUT", None, _VALID, None),
    ("PUT", "alice", _MAIN, None),
    ("GET", "alice", None, None),
    ("GET", "bob", None, None),
    ("GET", "carol", None, None),
    ("PUT", "alice", _SECOND, None),
    ("PUT", "carol", _CAROL, None),
    ("GET", "carol", None, None),
    ("PUT", "alice", "", None),
    ("PUT", "alice", "[1, 2]", None),
    ("PUT", "alice", '{"workspace_set":', None),
    ("PUT", "alice", '{"a": NaN}', None),
    ("PUT", "alice", '{"a": 1e400}', None),
    ("PUT", "alice", '{"a": "\\ud800"}', None),
    ("PUT", "alice", "{}", None),
    ("PUT", "alice", '{"workspace_set": [{}]}', None),
    ("PUT", "alice", '{"workspace_set": {"workspaces": [{}]}}', None),
    (
        "PUT",
        "alice",
        '{"workspace_set": {"schema_version": 0, "workspaces": [{}]}}',
        None,
    ),
    (
        "PUT",
        "alice",
        '{"workspace_set": {"schema_version": 2.0, "workspaces": [{}]}}',
        None,
    ),
    (
        "PUT",
        "alice",
        '{"workspace_set": {"schema_version": "2", "workspaces": [{}]}}',
        None,
    ),
    ("PUT", "alice", '{"workspace_set": {"schema_version": 2}}', None),
    (
        "PUT",
        "alice",
        '{"workspace_set": {"schema_version": 2, "workspaces": []}}',
        None,
    ),
    (
        "PUT",
        "alice",
        '{"workspace_set": {"schema_version": 2, "workspaces": [[]]}}',
        None,
    ),
    ("PUT", "alice", _workspaces(51), None),
    ("PUT", "alice", "[" * 65 + "]" * 65, None),
    ("GET", "alice", None, None),
    ("PUT", "bob", _workspaces(50), 4_194_304),
    ("PUT", "bob", _VALID, 4_194_305),
    ("GET", "bob", None, None),
]
"""Requests in order: method, caller, raw body and padded length."""


def _normalize(value: Any) -> Any:
    """Drops trace ids.

    Args:
        value: Decoded body.

    Returns:
        The body without ``trace_id``.
    """
    if isinstance(value, dict):
        return {key: item for key, item in value.items() if key != "trace_id"}
    return value


def build_cases() -> list[dict[str, Any]]:
    """Replays ``CASES`` against the Python application.

    Returns:
        One record per request: method, caller, body text, padding,
        status, normalized response and, for a 200, the response text.
    """
    settings = dataclasses.replace(
        config.Settings.from_env(
            {
                "JOSEPH_ENABLED_VENUES": "mock",
                "JOSEPH_DEMO_ONLY": "true",
                "JOSEPH_DATABASE_URL": "sqlite://",
                "JOSEPH_TRADE_RECORDING": "false",
                "JOSEPH_STRATEGY_ACTIVATIONS_ENABLED": "false",
            }
        ),
        dev_tokens=config.parse_dev_tokens(
            ",".join(
                f"{row['token']}:{row['tenant']}:{row['user']}"
                for row in USERS.values()
            )
        ),
    )
    now = clock.ManualClock(NOW_MS)
    container = bootstrap.build_container(settings, clock=now)
    records: list[dict[str, Any]] = []
    with testclient.TestClient(
        bootstrap.create_application(container)
    ) as client:
        for method, user, raw, pad_to in CASES:
            now.advance(STEP_MS)
            headers = {"Content-Type": "application/json"}
            if user is not None:
                headers["Authorization"] = f"Bearer {USERS[user]['token']}"
            content = None
            if raw is not None:
                content = raw.encode().ljust(pad_to or 0, b" ")
            response = client.request(
                method, PATH, headers=headers, content=content
            )
            record: dict[str, Any] = {
                "method": method,
                "user": user,
                "body": raw,
                "pad_to": pad_to,
                "status": response.status_code,
                "response": _normalize(response.json()),
            }
            if response.status_code == 200:
                record["text"] = response.text
            records.append(record)
    return records


def main() -> int:
    """Writes the goldens, or with ``--check`` compares them.

    Returns:
        Process exit status: 1 when ``--check`` finds a difference.
    """
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    path = OUT / "workspaces-cases.json"
    document = {
        "now_ms": NOW_MS,
        "step_ms": STEP_MS,
        "users": USERS,
        "cases": build_cases(),
    }
    text = json.dumps(document, indent=2, ensure_ascii=False) + "\n"
    if args.check:
        if not path.exists() or path.read_text() != text:
            print(f"stale goldens: {path.name}", file=sys.stderr)  # noqa: T201 - CLI script output
            return 1
        return 0
    path.write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
