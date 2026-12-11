# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Alert jobs evaluated on the DEMO venue's live stream.

A quick price alert that fires only once must fire on live prices and
become Triggered; a built-in alert script with the once-per-bar frequency
must fire on the forming bar; a job past its expiry must become Expired and
stop firing.
"""

from __future__ import annotations

import time
from collections.abc import Callable
from typing import Any

import httpx

MOCK_BTC = "mock:perp:BTCUSD"
_WAIT_S = 90
"""Longest wait for a live job to change state."""


def _create(market: httpx.Client, **fields: Any) -> dict[str, Any]:
    """Creates an enabled one-minute alert job on the DEMO BTC perp.

    Args:
        market: Market-engine client of tenant A.
        **fields: AlertJobInput fields.

    Returns:
        The stored job.
    """
    response = market.post(
        "/v1/script-alerts",
        json={"instrument_id": MOCK_BTC, "tf": "1m", "enabled": True, **fields},
    )
    assert response.status_code == 201, response.text
    job: dict[str, Any] = response.json()
    return job


def _wait_for(
    market: httpx.Client,
    job_id: str,
    done: Callable[[dict[str, Any]], bool],
) -> dict[str, Any]:
    """Polls a job until ``done`` accepts it.

    Args:
        market: Market-engine client of tenant A.
        job_id: Job to watch.
        done: Predicate on the listed job.

    Returns:
        The job.
    """
    deadline = time.monotonic() + _WAIT_S
    while True:
        jobs: list[dict[str, Any]] = market.get("/v1/script-alerts").json()
        job = next(job for job in jobs if job["job_id"] == job_id)
        if done(job):
            return job
        assert time.monotonic() < deadline, job
        time.sleep(0.5)


def _signals_of(market: httpx.Client, job_id: str) -> list[dict[str, Any]]:
    """Returns the tenant's alert signals of one job.

    Args:
        market: Market-engine client of tenant A.
        job_id: Job whose signals to keep.

    Returns:
        Signals, newest first.
    """
    signals: list[dict[str, Any]] = market.get(
        "/v1/signals", params={"kind": "CUSTOM_ALERT", "limit": 500}
    ).json()["signals"]
    return [signal for signal in signals if job_id in signal["dedupe_key"]]


def test_only_once_price_alert_fires_on_live_prices(
    market: httpx.Client,
) -> None:
    """An only-once price alert fires on live prices and triggers."""
    job = _create(
        market,
        condition="price",
        price={"operator": "greater_than", "value": "0"},
        frequency="only_once",
        message="{{ticker}} {{interval}} live at {{close}}",
    )
    assert job["title"] == "Price greater than 0"
    fired = _wait_for(
        market, job["job_id"], lambda j: j["state"] == "triggered"
    )
    assert fired["emitted"] == 1 and fired["last_fired_ms"] is not None
    signals = _signals_of(market, job["job_id"])
    assert len(signals) == 1
    assert signals[0]["strategy_id"] == "price-alert"
    assert signals[0]["mode"] == "ALERT_ONLY"
    assert signals[0]["message"].startswith("BTCUSD 1m live at ")
    deleted = market.delete(f"/v1/script-alerts/{job['job_id']}")
    assert deleted.status_code == 204, deleted.text


def test_once_per_bar_script_alert_fires_on_the_forming_bar(
    market: httpx.Client,
) -> None:
    """A once-per-bar script alert fires on the forming bar."""
    job = _create(
        market,
        script_id="builtin:channel",
        version=0,
        history_bars=20,
        inputs={"lower": 0, "upper": 1e12, "condition": "inside"},
        frequency="once_per_bar",
    )
    fired = _wait_for(market, job["job_id"], lambda j: j["emitted"] >= 1)
    assert fired["state"] == "active"
    signals = _signals_of(market, job["job_id"])
    assert signals and signals[0]["strategy_id"] == "builtin:channel"
    # The bar was still forming when the alert fired.
    assert signals[0]["bar_close_ms"] > signals[0]["evaluated_at_ms"]
    # Once per bar: the bar of a fire never fires again.
    starts = [signal["bar_start_ms"] for signal in signals]
    assert len(starts) == len(set(starts))
    deleted = market.delete(f"/v1/script-alerts/{job['job_id']}")
    assert deleted.status_code == 204, deleted.text


def test_expired_alert_stops_firing(market: httpx.Client) -> None:
    """A job past its expiry becomes Expired and stops firing."""
    job = _create(
        market,
        condition="price",
        price={"operator": "greater_than", "value": "0"},
        frequency="every_time",
        expires_ms=int(time.time() * 1000) + 4_000,
    )
    expired = _wait_for(
        market, job["job_id"], lambda j: j["state"] == "expired"
    )
    count = len(_signals_of(market, job["job_id"]))
    assert expired["emitted"] == count
    time.sleep(3)
    assert len(_signals_of(market, job["job_id"])) == count
    deleted = market.delete(f"/v1/script-alerts/{job['job_id']}")
    assert deleted.status_code == 204, deleted.text
