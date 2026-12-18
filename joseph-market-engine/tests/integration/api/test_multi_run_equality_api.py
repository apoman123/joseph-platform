# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Multi-run equality over the DEMO mock instruments.

Task 11 of the multi-instrument plan locks two properties of a
multi-run over a small mock-instrument set: every instrument's report
equals the report of running that instrument alone through the same
script, window and inputs, and the aggregate reconciles with the
per-instrument data. DEMO's mock venue prices are a pure function of
(instrument, time), so the pinned window below reproduces exactly in
the single runs and in the batched one.
"""

from __future__ import annotations

import time
from typing import Any

import pytest
from fastapi import testclient

_BTC = "mock:perp:BTCUSD"
_ETH = "mock:perp:ETHUSD"
_INSTRUMENTS = (_BTC, _ETH)
"""The batch's small mock-instrument set."""

_SCRIPT = "builtin:ema-trend-long"
"""The strategy script every run shares."""

_BASE_MS = 1_767_222_000_000
"""The pinned window start, aligned to 5m bars."""

_TO_MS = _BASE_MS + 250 * 300_000
"""The pinned window end, 250 five-minute bars past the start."""

_SETTINGS = {"tf": "5m", "limit": 200, "from_ms": _BASE_MS, "to_ms": _TO_MS}
"""The run settings every single and batched run shares."""


def _auth(token: str) -> dict[str, str]:
    """Builds a bearer header.

    Args:
        token: Bearer token.

    Returns:
        Request headers.
    """
    return {"Authorization": f"Bearer {token}"}


def _single(
    client: testclient.TestClient, token: str, instrument_id: str
) -> dict[str, Any]:
    """Runs one instrument alone through the shared window.

    Args:
        client: Test client.
        token: Bearer token.
        instrument_id: The instrument to run alone.

    Returns:
        The single-run ``ScriptResult`` body.
    """
    response = client.post(
        f"/v1/scripts/{_SCRIPT}/run",
        json={"instrument_id": instrument_id, **_SETTINGS},
        headers=_auth(token),
    )
    assert response.status_code == 200, response.text
    result: dict[str, Any] = response.json()
    return result


def _launch(
    client: testclient.TestClient, token: str, body: dict[str, Any]
) -> dict[str, Any]:
    """Launches a multi-run and checks the 202.

    Args:
        client: Test client.
        token: Bearer token.
        body: ``MultiRunRequest``.

    Returns:
        The ``MultiRunLaunch`` body.
    """
    response = client.post(
        "/v1/backtests/multi", json=body, headers=_auth(token)
    )
    assert response.status_code == 202, response.text
    launch: dict[str, Any] = response.json()
    assert launch["run_id"].startswith("mrun_")
    return launch


def _wait(
    client: testclient.TestClient, token: str, run_id: str
) -> dict[str, Any]:
    """Polls a multi-run until it leaves pending or running.

    Args:
        client: Test client.
        token: Bearer token.
        run_id: Multi-run id.

    Returns:
        The finished ``MultiRun`` body.
    """
    path = f"/v1/backtests/multi/{run_id}"
    run: dict[str, Any] = {}
    for _ in range(2000):
        response = client.get(path, headers=_auth(token))
        assert response.status_code == 200, response.text
        run = response.json()
        if run["status"] not in {"pending", "running"}:
            return run
        time.sleep(0.02)
    raise AssertionError(run)


def _run(
    demo_client: testclient.TestClient, token: str
) -> tuple[dict[str, Any], dict[str, dict[str, Any]]]:
    """Runs the singles and the batch over the shared window.

    Args:
        demo_client: Test client.
        token: Bearer token.

    Returns:
        The finished ``MultiRun`` body and the single-run result per
        instrument.
    """
    singles = {
        instrument: _single(demo_client, token, instrument)
        for instrument in _INSTRUMENTS
    }
    launch = _launch(
        demo_client,
        token,
        {
            "script_id": _SCRIPT,
            **_SETTINGS,
            "instrument_ids": list(_INSTRUMENTS),
            "account_currency": "USD",
        },
    )
    run = _wait(demo_client, token, launch["run_id"])
    assert run["status"] == "complete", run.get("error")
    return run, singles


def _profits(result: dict[str, Any]) -> list[float]:
    """Collects one single run's report-row profits.

    Args:
        result: The single-run ``ScriptResult`` body.

    Returns:
        Every Strategy Report trade row's profit, in report order.
    """
    report = result["strategy"]["report"]
    return [float(row["profit"]) for row in report["trades"]]


def test_every_report_equals_the_instruments_single_run(
    demo_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """Every batched report equals the instrument's alone run."""
    token, _ = tokens
    run, singles = _run(demo_client, token)
    outcomes = run["outcomes"]
    assert [item["instrument_id"] for item in outcomes] == list(_INSTRUMENTS)
    for item in outcomes:
        instrument = item["instrument_id"]
        assert item["error"] is None
        assert item["result"] == singles[instrument]
        assert item["run_id"]
        kept = demo_client.get(
            f"/v1/backtests/{item['run_id']}", headers=_auth(token)
        )
        assert kept.status_code == 200, kept.text
        assert kept.json()["instrument_id"] == instrument


def test_the_aggregate_reconciles_with_the_per_instrument_reports(
    demo_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """The headline sums the per-instrument report profits exactly."""
    token, _ = tokens
    run, singles = _run(demo_client, token)
    aggregate = run["aggregate"]
    assert aggregate is not None
    profits = {
        instrument: _profits(singles[instrument]) for instrument in _INSTRUMENTS
    }
    expected = sum(sum(rows) for rows in profits.values())
    headline = aggregate["headline"]
    assert headline["instruments"] == len(_INSTRUMENTS)
    assert headline["net_pnl"] == pytest.approx(expected)
    assert headline["trades"] == sum(len(rows) for rows in profits.values())
    every: list[float] = []
    for rows in profits.values():
        every.extend(rows)
    assert headline["wins"] == sum(1 for value in every if value > 0)
    assert headline["losses"] == sum(1 for value in every if value < 0)
    assert aggregate["meta"]["instruments"] == len(_INSTRUMENTS)
    by_symbol = {
        row["instrument_id"]: row["net_pnl"] for row in aggregate["per_symbol"]
    }
    assert set(by_symbol) == set(_INSTRUMENTS)
    for instrument in _INSTRUMENTS:
        assert by_symbol[instrument] == pytest.approx(sum(profits[instrument]))
    pooled = sum(
        row["net_pnl"]
        for row in aggregate["per_symbol"]
        if row["net_pnl"] is not None
    )
    assert pooled == pytest.approx(expected)
