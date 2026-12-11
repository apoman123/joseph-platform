# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""A Pine ``alert()`` event's own frequency in the live alert engine."""

from __future__ import annotations

import decimal
from typing import Any
from typing import cast

from joseph.scripts import alert_triggers
from joseph.scripts import live_alerts
from joseph.scripts import models


def _bar(start_ms: int, *, is_final: bool) -> alert_triggers.Bar:
    """Builds a one-minute bar.

    Args:
        start_ms: Bar start.
        is_final: Whether it closed.

    Returns:
        The bar.
    """
    one = decimal.Decimal(1)
    return alert_triggers.Bar(
        start_ms=start_ms,
        end_ms=start_ms + 60_000,
        open=one,
        high=one,
        low=one,
        close=one,
        volume=one,
        is_final=is_final,
    )


def _run(freq: str | None) -> live_alerts.LiveRun:
    """Builds a run with one alert event on the forming bar.

    Args:
        freq: The event's own Pine frequency, or None.

    Returns:
        The live run.
    """
    event: dict[str, Any] = {
        "name": "alert",
        "message": "m",
        "time_ms": 60_000,
        "source": "alert",
    }
    if freq is not None:
        event["freq"] = freq
    result = models.ScriptResult.model_validate(
        {
            "script_id": "pine-alert",
            "version": 1,
            "kind": "alert",
            "source_hash": "h",
            "instrument_id": "mock:perp:BTCUSD",
            "tf": "1m",
            "bars_count": 2,
            "feed_state": "DEMO",
            "data_source": "mock",
            "complete": True,
            "overlay": True,
            "plots": [],
            "fills": [],
            "equity_curve": [],
            "metrics": {},
            "alerts": [event],
        }
    )
    return live_alerts.LiveRun(
        result=result,
        bars={0: _bar(0, is_final=True), 60_000: _bar(60_000, is_final=False)},
        data_source="DEMO",
    )


def _fires(freq: str | None) -> list[live_alerts.Fire]:
    """Judges the run of ``_run(freq)`` for a once-per-bar-close job.

    Args:
        freq: The event's own Pine frequency, or None.

    Returns:
        The fires at 70 seconds.
    """
    job = models.AlertJob.model_validate(
        {
            "script_id": "pine-alert",
            "version": 1,
            "instrument_id": "mock:perp:BTCUSD",
            "tf": "1m",
            "job_id": "job-1",
            "created_at_ms": 0,
            "last_processed_ms": 0,
            "frequency": "once_per_bar_close",
            "enabled": True,
        }
    )
    engine = live_alerts.LiveAlerts(
        cast(live_alerts.Host, object()), cast(live_alerts.Feed, object())
    )
    live = live_alerts._Job(tenant_id="tenant-a", job=job, fingerprint="")
    return engine._script_fires(live, _run(freq), 70_000)


def test_pine_alert_frequency_overrides_the_job() -> None:
    """``freq`` of ``all`` fires on the forming bar; no freq waits."""
    assert _fires(None) == []
    (fire,) = _fires("all")
    assert fire.key.endswith("|tick:70000")
