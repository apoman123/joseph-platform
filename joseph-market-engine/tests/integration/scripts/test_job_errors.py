# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Failure, cancellation and cleanup paths of durable script jobs."""

from __future__ import annotations

import asyncio
import dataclasses
import time
from collections.abc import Iterator
from typing import Any

import fastapi
import pytest
from fastapi import testclient

from joseph import bootstrap
from joseph.domain import clock
from joseph.domain import errors
from joseph.platform import config
from joseph.scripts import jobs

HEADERS = {"Authorization": "Bearer jobs-err"}
"""Ordinary authenticated author."""

PRICE_ABOVE = {
    "venue": "mock",
    "conditions": [
        {
            "script_id": "builtin:price",
            "inputs": {"operator": "above", "value": 0},
        }
    ],
}
"""Scan of the four DEMO instruments with an always-matching filter."""

_ALERT_BODY = {
    "script_id": "builtin:channel",
    "version": 0,
    "instrument_id": "mock:perp:BTCUSD",
    "tf": "1m",
    "enabled": False,
    "history_bars": 20,
    "inputs": {"lower": 0, "upper": 1e12, "condition": "inside"},
}
"""A built-in channel alert, created disabled so the live loop ignores it."""

_TENANT_SOURCE = (
    "from joseph_script import Indicator\n"
    "\n"
    "\n"
    "class AlertSource(Indicator):\n"
    '    """Plots the close."""\n'
    "\n"
    '    ID = "alert-source"\n'
    '    TITLE = "Alert Source"\n'
    "\n"
    "    def on_bar(self, ctx):\n"
    '        """Plots the close."""\n'
    '        ctx.plot("Alert Source", ctx.bar["close"])\n'
)
"""A tenant indicator whose alerts need the isolated runtime."""


@pytest.fixture
def app() -> Iterator[
    tuple[testclient.TestClient, bootstrap.Container, clock.ManualClock]
]:
    """Serves a DEMO engine with the isolated runtime disabled.

    Yields:
        Started client, container and controllable market clock.
    """
    now = clock.ManualClock(1_795_277_530_000)
    settings = dataclasses.replace(
        config.Settings(),
        demo_only=True,
        database_url="sqlite://",
        strategy_activations_enabled=False,
        script_runtime="disabled",
        dev_tokens=config.parse_dev_tokens("jobs-err:tenant-a:user-a"),
    )
    container = bootstrap.build_container(settings, clock=now)
    with testclient.TestClient(
        bootstrap.create_application(container)
    ) as connection:
        yield connection, container, now


def _manager(client: testclient.TestClient) -> jobs.ScriptJobs:
    """Returns the application's job coordinator.

    Args:
        client: Started application client.

    Returns:
        The ScriptJobs instance.
    """
    assert isinstance(client.app, fastapi.FastAPI)
    manager: jobs.ScriptJobs = client.app.state.script_jobs
    return manager


def _wait(client: testclient.TestClient, job: dict[str, Any]) -> dict[str, Any]:
    """Polls a scan until it leaves pending or running.

    Args:
        client: Application client.
        job: Submitted job.

    Returns:
        Final job state.
    """
    path = f"/v1/script-scans/{job['job_id']}"
    current: dict[str, Any] = job
    for _ in range(400):
        current = client.get(path, headers=HEADERS).json()
        if current["status"] not in {"pending", "running"}:
            return current
        time.sleep(0.02)
    raise AssertionError(current)


def _scan(
    client: testclient.TestClient, body: dict[str, Any]
) -> dict[str, Any]:
    """Submits a scan and waits for its final state.

    Args:
        client: Application client.
        body: ScanInput body.

    Returns:
        Final job state.
    """
    response = client.post("/v1/script-scans", headers=HEADERS, json=body)
    assert response.status_code == 202, response.text
    return _wait(client, response.json())


async def _slow_execute(*args: Any, **kwargs: Any) -> dict[str, Any]:
    """Never completes; the cancellation test interrupts it.

    Args:
        *args: Ignored execute arguments.
        **kwargs: Ignored execute options.

    Returns:
        Never returns.
    """
    del args, kwargs
    await asyncio.sleep(30)
    return {"results": []}


async def _failing_universe(request: Any) -> Any:
    """Fails the universe selection of every scan.

    Args:
        request: Ignored scan request.

    Returns:
        Never returns.

    Raises:
        ValueError: Always.
    """
    del request
    raise ValueError("universe exploded")


async def _quoteless(
    *args: Any, **kwargs: Any
) -> tuple[dict[str, Any], dict[str, str]]:
    """Reports no quote for any instrument.

    Args:
        *args: Ignored row and budget arguments.
        **kwargs: Ignored budget options.

    Returns:
        An empty quote mapping and an empty failure mapping.
    """
    del args, kwargs
    return {}, {}


async def _failing_candidate(
    row: Any, quote: Any, request: Any, metrics: Any
) -> dict[str, Any]:
    """Fails the data load of every candidate.

    Args:
        row: Instrument being loaded.
        quote: Ignored quote.
        request: Ignored scan request.
        metrics: Ignored extra metrics.

    Returns:
        Never returns.

    Raises:
        errors.MissingDataError: Always.
    """
    del quote, request, metrics
    raise errors.MissingDataError(f"no snapshot for {row.instrument_id}")


def test_cancel_stops_a_running_scan(
    app: tuple[testclient.TestClient, bootstrap.Container, clock.ManualClock],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A scan cancelled mid-flight stays cancelled and stops its task."""
    client, _, _ = app
    manager = _manager(client)
    monkeypatch.setattr(manager.scripts, "execute", _slow_execute)
    response = client.post(
        "/v1/script-scans", headers=HEADERS, json=PRICE_ABOVE
    )
    assert response.status_code == 202, response.text
    path = f"/v1/script-scans/{response.json()['job_id']}"
    current: dict[str, Any] = {}
    for _ in range(400):
        current = client.get(path, headers=HEADERS).json()
        if current["status"] == "running":
            break
        assert current["status"] != "complete", current
        time.sleep(0.02)
    else:
        raise AssertionError(current)
    cancelled = client.post(f"{path}/cancel", headers=HEADERS).json()
    assert cancelled["status"] == "cancelled"
    time.sleep(0.1)
    assert client.get(path, headers=HEADERS).json()["status"] == "cancelled"


def test_a_failed_scan_persists_its_error(
    app: tuple[testclient.TestClient, bootstrap.Container, clock.ManualClock],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A scan whose universe fails is stored as failed with its error."""
    client, _, _ = app
    manager = _manager(client)
    monkeypatch.setattr(manager, "_universe", _failing_universe)
    response = client.post(
        "/v1/script-scans", headers=HEADERS, json=PRICE_ABOVE
    )
    assert response.status_code == 202, response.text
    final = _wait(client, response.json())
    assert final["status"] == "failed"
    assert final["error"] == "universe exploded"


def test_instruments_without_quotes_are_unavailable(
    app: tuple[testclient.TestClient, bootstrap.Container, clock.ManualClock],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Instruments whose quote is missing are reported unavailable."""
    client, _, _ = app
    manager = _manager(client)
    monkeypatch.setattr(manager.universe, "quotes", _quoteless)
    final = _scan(client, PRICE_ABOVE)
    assert final["status"] == "complete"
    assert final["matches"] == []
    assert final["errors"] == []
    assert len(final["unavailable"]) == final["total"] == 4
    assert all(
        row["error"] == "quote unavailable" for row in final["unavailable"]
    )


def test_a_failing_candidate_is_unavailable(
    app: tuple[testclient.TestClient, bootstrap.Container, clock.ManualClock],
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A candidate whose data load fails is reported unavailable."""
    client, _, _ = app
    manager = _manager(client)
    monkeypatch.setattr(manager, "_candidate", _failing_candidate)
    final = _scan(client, PRICE_ABOVE)
    assert final["status"] == "complete"
    assert final["matches"] == []
    assert len(final["unavailable"]) == final["total"] == 4
    assert all("no snapshot" in row["error"] for row in final["unavailable"])


def test_deleting_an_alert_removes_it(
    app: tuple[testclient.TestClient, bootstrap.Container, clock.ManualClock],
) -> None:
    """A deleted alert disappears from the tenant's job list."""
    client, _, _ = app
    created = client.post(
        "/v1/script-alerts", headers=HEADERS, json=_ALERT_BODY
    )
    assert created.status_code == 201, created.text
    job_id = created.json()["job_id"]
    deleted = client.delete(f"/v1/script-alerts/{job_id}", headers=HEADERS)
    assert deleted.status_code == 204
    assert client.get("/v1/script-alerts", headers=HEADERS).json() == []


def test_a_later_filter_is_skipped_when_all_are_excluded(
    app: tuple[testclient.TestClient, bootstrap.Container, clock.ManualClock],
) -> None:
    """Once every symbol is excluded, later filters never run."""
    client, _, _ = app
    final = _scan(
        client,
        {
            "venue": "mock",
            "conditions": [
                {
                    "script_id": "builtin:price",
                    "inputs": {"operator": "below", "value": 0},
                },
                {
                    "script_id": "builtin:rsi-range",
                    "inputs": {
                        "operator": "between",
                        "value": 0,
                        "value2": 100,
                    },
                },
            ],
        },
    )
    assert final["status"] == "complete"
    assert final["matches"] == []
    assert final["unavailable"] == []
    assert final["errors"] == []


def test_enabling_a_tenant_alert_needs_the_runtime(
    app: tuple[testclient.TestClient, bootstrap.Container, clock.ManualClock],
) -> None:
    """Enabling a tenant-source alert fails while the runtime is off."""
    client, _, _ = app
    created = client.post(
        "/v1/scripts",
        headers=HEADERS,
        json={
            "script_id": "alert-source",
            "kind": "indicator",
            "name": "Alert Source",
            "source": _TENANT_SOURCE,
        },
    )
    assert created.status_code == 201, created.text
    body = {
        "script_id": "alert-source",
        "version": 1,
        "instrument_id": "mock:perp:BTCUSD",
        "tf": "1m",
        "enabled": True,
        "history_bars": 20,
        "inputs": {},
    }
    refused = client.post("/v1/script-alerts", headers=HEADERS, json=body)
    assert refused.status_code == 422
    assert "runtime" in refused.text
    allowed = client.post(
        "/v1/script-alerts", headers=HEADERS, json={**body, "enabled": False}
    )
    assert allowed.status_code == 201, allowed.text
