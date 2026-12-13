# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The backtest run history API (``/v1/backtests``) on the DEMO app.

A Pine strategy runs in process through the ``joseph_pine`` extension
(the ``rust`` extra), so these tests need no Docker runtime; they skip
without the extension.
"""

from __future__ import annotations

import dataclasses
from collections.abc import Callable
from collections.abc import Iterator
from typing import Any
from typing import TypeAlias

import pytest
from fastapi import testclient

from joseph import bootstrap
from joseph.domain import clock
from joseph.platform import config
from joseph.scripts import models
from joseph.scripts import pine
from joseph.scripts import runs

pytestmark = pytest.mark.skipif(
    not pine.available(), reason="needs the rust extra (joseph_pine)"
)

HEADERS = {"Authorization": "Bearer runs-a"}
"""Authenticated script author."""
OTHER = {"Authorization": "Bearer runs-b"}
"""Another tenant."""

NOW_MS = 1_795_277_530_000
"""The application's starting clock."""

RUN = {"instrument_id": "mock:perp:BTCUSD", "tf": "5m", "limit": 120}
"""Run settings over DEMO bars."""

Validate: TypeAlias = Callable[[str, str, object], None]

CROSS = (
    '//@version=6\nstrategy("Cross")\nf = ta.ema(close, 5)\n'
    "s = ta.ema(close, 13)\nif ta.crossover(f, s)\n"
    '    strategy.entry("L", strategy.long)\nif ta.crossunder(f, s)\n'
    '    strategy.close("L")\nplot(f)\n'
)
"""A Pine strategy crossing two EMAs."""

ALWAYS = '//@version=6\nindicator("Always")\nplot(close)\n'
"""A Pine indicator that plots the close."""


def _pine(script_id: str, kind: str, source: str) -> dict[str, Any]:
    """Builds a Pine ``ScriptInput`` body.

    Args:
        script_id: Tenant slug.
        kind: Joseph role.
        source: Pine source.

    Returns:
        The request body.
    """
    return {
        "script_id": script_id,
        "kind": kind,
        "name": script_id,
        "source": source,
        "language": "pine",
    }


@pytest.fixture
def app() -> Iterator[tuple[testclient.TestClient, clock.ManualClock]]:
    """Serves a DEMO engine with the Docker runtime disabled.

    Yields:
        Started test client and the controllable market clock.
    """
    settings = dataclasses.replace(
        config.Settings(),
        demo_only=True,
        database_url="sqlite://",
        strategy_activations_enabled=False,
        script_runtime="disabled",
        dev_tokens=config.parse_dev_tokens(
            "runs-a:tenant-a:user-a,runs-b:tenant-b:user-b"
        ),
    )
    now = clock.ManualClock(NOW_MS)
    container = bootstrap.build_container(settings, clock=now)
    with testclient.TestClient(
        bootstrap.create_application(container)
    ) as connection:
        yield connection, now


def _run(
    client: testclient.TestClient, script_id: str, **overrides: Any
) -> dict[str, Any]:
    """Runs a script and checks the 200.

    Args:
        client: Test client.
        script_id: Script slug to run.
        **overrides: Run request overrides.

    Returns:
        The ``ScriptResult`` body.
    """
    response = client.post(
        f"/v1/scripts/{script_id}/run",
        headers=HEADERS,
        json={**RUN, **overrides},
    )
    assert response.status_code == 200, response.text
    result: dict[str, Any] = response.json()
    return result


def _save_strategy(client: testclient.TestClient) -> None:
    """Saves the DEMO Pine strategy.

    Args:
        client: Test client.
    """
    saved = client.post(
        "/v1/scripts", headers=HEADERS, json=_pine("cross", "strategy", CROSS)
    )
    assert saved.status_code == 201, saved.text


def test_persisting_a_strategy_run_keeps_it_in_the_history(
    app: tuple[testclient.TestClient, clock.ManualClock],
    contract_validate: Validate,
) -> None:
    """A persisted run answers with its id and reads back in full."""
    client, _ = app
    _save_strategy(client)
    result = _run(
        client,
        "cross",
        persist=True,
        strategy_properties={"initial_capital": 2500},
    )
    models.ScriptResult.model_validate(result)
    run_id = result["run_id"]
    assert run_id.startswith("run_")

    listed = client.get("/v1/backtests", headers=HEADERS)
    assert listed.status_code == 200, listed.text
    body = listed.json()
    contract_validate("python-scripts.schema.json", "BacktestRunList", body)
    (item,) = body["runs"]
    assert item["run_id"] == run_id
    assert item["script_id"] == "cross"
    assert item["language"] == "pine"
    assert item["instrument_id"] == "mock:perp:BTCUSD"
    assert item["timeframe"] == "5m"
    assert item["created_at_ms"] == NOW_MS

    read = client.get(f"/v1/backtests/{run_id}", headers=HEADERS)
    assert read.status_code == 200, read.text
    stored = read.json()
    contract_validate("python-scripts.schema.json", "BacktestRun", stored)
    assert stored["settings"]["limit"] == 120
    assert stored["settings"]["initial_equity"] == 10000.0
    assert stored["settings"]["strategy_properties"] == {
        "initial_capital": 2500
    }
    assert stored["summary"]["initial_capital"] == 2500.0
    assert stored["report"]

    deleted = client.delete(f"/v1/backtests/{run_id}", headers=HEADERS)
    assert deleted.status_code == 204, deleted.text
    missing = client.get(f"/v1/backtests/{run_id}", headers=HEADERS)
    assert missing.status_code == 404


def test_only_strategies_accept_run_persistence(
    app: tuple[testclient.TestClient, clock.ManualClock],
) -> None:
    """An indicator run that asks to persist is refused."""
    client, _ = app
    saved = client.post(
        "/v1/scripts",
        headers=HEADERS,
        json=_pine("always", "indicator", ALWAYS),
    )
    assert saved.status_code == 201, saved.text
    refused = client.post(
        "/v1/scripts/always/run", headers=HEADERS, json={**RUN, "persist": True}
    )
    assert refused.status_code == 422, refused.text
    assert "only strategy scripts accept run persistence" in refused.text


SWEPT = (
    '//@version=6\nstrategy("Swept")\n'
    'fast = input.int(5, "fast")\n'
    "f = ta.ema(close, fast)\n"
    "s = ta.ema(close, 13)\n"
    'if ta.crossover(f, s)\n    strategy.entry("L", strategy.long)\n'
    'if ta.crossunder(f, s)\n    strategy.close("L")\n'
)
"""A Pine strategy whose length is an input, for a sweep."""


def test_a_persisted_batch_keeps_every_study_in_the_history(
    app: tuple[testclient.TestClient, clock.ManualClock],
) -> None:
    """A persisted sweep keeps every strategy study in the history."""
    client, _ = app
    saved = client.post(
        "/v1/scripts",
        headers=HEADERS,
        json=_pine("swept", "strategy", SWEPT),
    )
    assert saved.status_code == 201, saved.text
    response = client.post(
        "/v1/scripts/run-batch",
        headers=HEADERS,
        json={
            **RUN,
            "persist": True,
            "runs": [
                {"script_id": "swept"},
                {"script_id": "swept", "inputs": {"fast": 8}},
            ],
        },
    )
    assert response.status_code == 200, response.text
    batch = response.json()
    models.ScriptBatchResult.model_validate(batch)
    ids = [entry["result"]["run_id"] for entry in batch["results"]]
    assert all(run_id.startswith("run_") for run_id in ids), ids
    assert len(set(ids)) == 2, "each study keeps its own row"

    listed = client.get("/v1/backtests", headers=HEADERS)
    assert listed.status_code == 200, listed.text
    body = listed.json()
    assert {run["run_id"] for run in body["runs"]} == set(ids)


def test_runs_stay_within_their_tenant(
    app: tuple[testclient.TestClient, clock.ManualClock],
) -> None:
    """Another tenant sees no history and cannot read or delete a run."""
    client, _ = app
    _save_strategy(client)
    run_id = _run(client, "cross", persist=True)["run_id"]
    assert client.get("/v1/backtests", headers=OTHER).json()["runs"] == []
    foreign_read = client.get(f"/v1/backtests/{run_id}", headers=OTHER)
    assert foreign_read.status_code == 404
    foreign_delete = client.delete(f"/v1/backtests/{run_id}", headers=OTHER)
    assert foreign_delete.status_code == 404
    own = client.get(f"/v1/backtests/{run_id}", headers=HEADERS)
    assert own.status_code == 200


def test_history_lists_newest_first(
    app: tuple[testclient.TestClient, clock.ManualClock],
) -> None:
    """Several persisted runs read back newest first."""
    client, now = app
    _save_strategy(client)
    first = _run(client, "cross", persist=True)["run_id"]
    now.advance(1000)
    second = _run(client, "cross", persist=True)["run_id"]
    ids = [
        item["run_id"]
        for item in client.get("/v1/backtests", headers=HEADERS).json()["runs"]
    ]
    assert ids == [second, first]


def test_history_routes_are_mounted() -> None:
    """The history service and its table are part of the scripts package."""
    assert runs.RUNS.name == "backtest_runs"


def test_a_benchmark_run_compares_against_its_symbol(
    app: tuple[testclient.TestClient, clock.ManualClock],
) -> None:
    """A strategy run naming a benchmark gets its analytics in the report."""
    client, _ = app
    _save_strategy(client)
    result = _run(client, "cross", benchmark_instrument="mock:perp:ETHUSD")
    models.ScriptResult.model_validate(result)
    bench = result["strategy"]["report"]["benchmark"]
    assert bench["instrument"] == "mock:perp:ETHUSD"
    assert len(bench["equity"]) == result["bars_count"]
    assert bench["beta"] is not None


def test_only_strategies_accept_a_benchmark(
    app: tuple[testclient.TestClient, clock.ManualClock],
) -> None:
    """An indicator run that names a benchmark is refused."""
    client, _ = app
    saved = client.post(
        "/v1/scripts",
        headers=HEADERS,
        json=_pine("always", "indicator", ALWAYS),
    )
    assert saved.status_code == 201, saved.text
    refused = client.post(
        "/v1/scripts/always/run",
        headers=HEADERS,
        json={**RUN, "benchmark_instrument": "mock:perp:ETHUSD"},
    )
    assert refused.status_code == 422, refused.text
    assert "only strategy scripts accept backtest settings" in refused.text
