# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Script diagnostics and the console through the scripts API.

The isolated runner is replaced by the worker run in process, whose reply
the host reads exactly as it reads a container's output, so these tests
need no Docker.
"""

from __future__ import annotations

import dataclasses
import json
from collections.abc import Callable
from collections.abc import Iterator
from collections.abc import Mapping
from typing import Any

import pytest
from fastapi import testclient

from joseph import bootstrap
from joseph.domain import clock
from joseph.platform import config
from joseph.scripts import runner
from joseph.scripts import worker

HEADERS = {"Authorization": "Bearer scripts-a"}
"""Authenticated script author."""

RUN = {"instrument_id": "mock:perp:BTCUSD", "tf": "1m", "limit": 5}
"""Run settings over a few DEMO bars."""

FAILING = (
    "from joseph_script import Indicator\n\n\n"
    "class Failing(Indicator):\n"
    "    def on_bar(self, ctx):\n"
    "        print('bar', ctx.bar_index)\n"
    "        if ctx.bar_index == 2:\n"
    "            raise ValueError('third bar')\n"
    "        ctx.plot('Close', ctx.bar['close'])\n"
)
"""Indicator that prints each bar and fails on line 8 at the third bar."""


class _InProcessRunner:
    """Runs bundles with the worker in this process; tests only.

    Attributes:
        enabled: Always True, like an enabled Docker runtime.
    """

    enabled = True

    def start(self) -> None:
        """Starts nothing."""

    async def close(self) -> None:
        """Closes nothing."""

    async def run(self, bundle: Mapping[str, object]) -> dict[str, Any]:
        """Runs one bundle and reads the reply as the Docker runner does.

        Args:
            bundle: JSON run bundle.

        Returns:
            The worker's result.
        """
        reply = worker.respond(json.loads(json.dumps(bundle)))
        return runner.read_reply(
            json.dumps(reply).encode(), 0 if reply["ok"] else 1
        )


@pytest.fixture
def client() -> Iterator[testclient.TestClient]:
    """Serves the scripts API with the in-process runner.

    Yields:
        Started application client.
    """
    settings = dataclasses.replace(
        config.Settings(),
        demo_only=True,
        database_url="sqlite://",
        strategy_activations_enabled=False,
        dev_tokens=config.parse_dev_tokens("scripts-a:tenant-a:user-a"),
    )
    container = bootstrap.build_container(
        settings, clock=clock.ManualClock(1_795_277_530_000)
    )
    app = bootstrap.create_application(container)
    app.state.python_scripts.runner = _InProcessRunner()
    with testclient.TestClient(app) as connection:
        yield connection


def _script(script_id: str, source: str) -> dict[str, Any]:
    """Builds an indicator ``ScriptInput``.

    Args:
        script_id: Tenant slug.
        source: Python source.

    Returns:
        The request body.
    """
    return {
        "script_id": script_id,
        "kind": "indicator",
        "name": script_id,
        "source": source,
    }


def test_validation_errors_carry_diagnostics(
    client: testclient.TestClient,
    contract_validate: Callable[[str, str, object], None],
) -> None:
    """Validate and save answer source errors with a located diagnostic."""
    body = _script("broken", "from joseph_script import Indicator\nx = (\n")
    for path in ("/v1/scripts/validate", "/v1/scripts"):
        response = client.post(path, headers=HEADERS, json=body)
        assert response.status_code == 422
        error = response.json()
        contract_validate("common.schema.json", "ErrorResponse", error)
        assert error["code"] == "VALIDATION_FAILED"
        assert error["console"] is None
        (diagnostic,) = error["diagnostics"]
        assert error["message"] == diagnostic["message"]
        assert (diagnostic["line"], diagnostic["column"]) == (2, 5)
        assert diagnostic["code"] == "SyntaxError"


def test_other_errors_carry_no_diagnostics(
    client: testclient.TestClient,
) -> None:
    """Errors other than script errors keep the plain ErrorResponse."""
    error = client.post(
        "/v1/scripts/missing/run", headers=HEADERS, json=RUN
    ).json()
    assert "diagnostics" not in error
    assert "console" not in error


def test_run_errors_carry_diagnostics_and_console(
    client: testclient.TestClient,
    contract_validate: Callable[[str, str, object], None],
) -> None:
    """A failed run reports its line and what it printed before failing."""
    saved = client.post(
        "/v1/scripts", headers=HEADERS, json=_script("failing", FAILING)
    )
    assert saved.status_code == 201, saved.text
    response = client.post("/v1/scripts/failing/run", headers=HEADERS, json=RUN)
    assert response.status_code == 422
    error = response.json()
    contract_validate("common.schema.json", "ErrorResponse", error)
    assert error["message"] == "ValueError: third bar"
    assert error["diagnostics"] == [
        {
            "severity": "error",
            "message": "ValueError: third bar",
            "line": 8,
            "column": 13,
            "end_line": 8,
            "end_column": 42,
            "code": "ValueError",
        }
    ]
    assert error["console"] == {
        "lines": ["bar 0", "bar 1", "bar 2"],
        "truncated": False,
    }
    batch = client.post(
        "/v1/scripts/run-batch",
        headers=HEADERS,
        json={**RUN, "runs": [{"script_id": "failing"}]},
    )
    (entry,) = batch.json()["results"]
    contract_validate("python-scripts.schema.json", "ScriptBatchEntry", entry)
    assert entry["error"] == "ValueError: third bar"
    assert entry["diagnostics"] == error["diagnostics"]


def test_successful_runs_return_the_console(
    client: testclient.TestClient,
    contract_validate: Callable[[str, str, object], None],
) -> None:
    """A run's result carries what the script printed."""
    source = FAILING.replace("== 2", "== 99")
    saved = client.post(
        "/v1/scripts", headers=HEADERS, json=_script("printing", source)
    )
    assert saved.status_code == 201, saved.text
    response = client.post(
        "/v1/scripts/printing/run", headers=HEADERS, json=RUN
    )
    assert response.status_code == 200, response.text
    result = response.json()
    contract_validate("python-scripts.schema.json", "ScriptResult", result)
    assert result["console"]["truncated"] is False
    assert result["console"]["lines"][0] == "bar 0"
    assert len(result["console"]["lines"]) == result["bars_count"]
    batch = client.post(
        "/v1/scripts/run-batch",
        headers=HEADERS,
        json={**RUN, "runs": [{"script_id": "builtin:ema"}]},
    )
    (entry,) = batch.json()["results"]
    assert entry["diagnostics"] is None
    assert entry["result"]["console"] is None
