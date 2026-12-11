# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Live alert jobs on a mocked live stream: frequencies, expiry, restarts.

The application's own live engine is stopped; each test drives a second
``ScriptJobs`` over the same database whose live feed is a queue per
series, so every update is under the test's control.
"""

from __future__ import annotations

import asyncio
import dataclasses
import os
import time
from collections.abc import AsyncIterator
from collections.abc import Callable
from collections.abc import Iterator
from typing import Any
from typing import TypeAlias

import fastapi
import pytest
from fastapi import testclient

from joseph import bootstrap
from joseph.domain import clock
from joseph.domain import identity
from joseph.domain import market
from joseph.market_data.domain import codec
from joseph.platform import config
from joseph.scripts import jobs
from joseph.scripts import live_alerts
from joseph.scripts import models

HEADERS = {"Authorization": "Bearer jobs-a"}
"""Ordinary authenticated author."""
PRINCIPAL = identity.Principal("tenant-a", "user-a")
"""The owner behind HEADERS."""
START_MS = 1_795_277_520_000
"""A minute boundary; the clock starts ten seconds into this bar."""
INSTRUMENT = "mock:perp:BTCUSD"
"""DEMO instrument of every job."""
SIGNALS = "/v1/signals?kind=CUSTOM_ALERT"
"""Alert log of the tenant."""

App: TypeAlias = tuple[
    testclient.TestClient, bootstrap.Container, clock.ManualClock
]


class _Feed:
    """A live feed whose updates the test pushes.

    Attributes:
        queues: Pending updates by series.
        opened: Series subscribed so far, in order.
        closed: Series released so far, in order.
    """

    def __init__(self) -> None:
        """Creates a feed without subscriptions."""
        self.queues: dict[tuple[str, str], asyncio.Queue[market.Candle]] = {}
        self.opened: list[tuple[str, str]] = []
        self.closed: list[tuple[str, str]] = []

    async def stream(
        self, instrument_id: str, tf: str
    ) -> AsyncIterator[market.Candle]:
        """Yields pushed updates.

        An update counts as handled once the consumer asks for the next one.

        Args:
            instrument_id: Instrument of the series.
            tf: Timeframe of the series.

        Yields:
            Pushed candles.
        """
        key = (instrument_id, tf)
        queue = self.queues.setdefault(key, asyncio.Queue())
        self.opened.append(key)
        try:
            while True:
                candle = await queue.get()
                yield candle
                queue.task_done()
        finally:
            self.closed.append(key)

    async def push(self, candle: market.Candle) -> None:
        """Delivers one update and waits until it was handled.

        Args:
            candle: The update.
        """
        key = (str(candle.instrument_id), candle.timeframe.value)
        queue = self.queues.setdefault(key, asyncio.Queue())
        await queue.put(candle)
        await asyncio.wait_for(queue.join(), 10)


@pytest.fixture
def app() -> Iterator[App]:
    """Serves a DEMO engine whose own live alert engine is stopped.

    Yields:
        Started client, container and controllable market clock.
    """
    now = clock.ManualClock(START_MS + 10_000)
    settings = dataclasses.replace(
        config.Settings(),
        demo_only=True,
        database_url="sqlite://",
        strategy_activations_enabled=False,
        script_runtime="disabled",
        dev_tokens=config.parse_dev_tokens("jobs-a:tenant-a:user-a"),
    )
    container = bootstrap.build_container(settings, clock=now)
    with testclient.TestClient(
        bootstrap.create_application(container)
    ) as connection:
        assert isinstance(connection.app, fastapi.FastAPI)
        manager: jobs.ScriptJobs = connection.app.state.script_jobs
        assert connection.portal is not None and manager.live is not None
        connection.portal.call(manager.live.stop)
        manager.live = None
        yield connection, container, now


def _live(client: testclient.TestClient, feed: _Feed) -> jobs.ScriptJobs:
    """Builds a job service over the application's database and a feed.

    Args:
        client: Started application client.
        feed: Mocked live feed.

    Returns:
        A service whose live engine runs script rounds without a pause.
    """
    assert isinstance(client.app, fastapi.FastAPI)
    manager: jobs.ScriptJobs = client.app.state.script_jobs
    return jobs.ScriptJobs(
        manager.scripts,
        manager.universe,
        manager.engine,
        history=manager.signals,
        subscriptions=manager.subscriptions,
        outbox=manager.outbox,
        feed=feed,
        live_interval_s=0.0,
    )


def _engine(service: jobs.ScriptJobs) -> live_alerts.LiveAlerts:
    """Returns a service's live engine.

    Args:
        service: Service built with a feed.

    Returns:
        Its engine.
    """
    assert service.live is not None
    return service.live


def _candle(close: str, start_ms: int = START_MS, **values: Any) -> Any:
    """Builds a forming one-minute DEMO candle.

    Args:
        close: Last price.
        start_ms: Bar start.
        **values: Other contract fields (``is_final``, ``high`` ...).

    Returns:
        The candle.
    """
    return codec.candle_from_contract(
        {
            "instrument_id": INSTRUMENT,
            "timeframe": "1m",
            "start_ms": start_ms,
            "end_ms": start_ms + 60_000,
            "open": close,
            "high": close,
            "low": close,
            "close": close,
            "base_volume": "1",
            "is_final": False,
            "source": "mock",
            "feed_state": "DEMO",
            **values,
        }
    )


def _save(client: testclient.TestClient, **body: Any) -> dict[str, Any]:
    """Creates an enabled one-minute alert job.

    Args:
        client: Application client.
        **body: AlertJobInput fields.

    Returns:
        The stored job.
    """
    response = client.post(
        "/v1/script-alerts",
        headers=HEADERS,
        json={"instrument_id": INSTRUMENT, "tf": "1m", "enabled": True, **body},
    )
    assert response.status_code == 201, response.text
    job: dict[str, Any] = response.json()
    return job


def _price(operator: str, value: str, **body: Any) -> dict[str, Any]:
    """Builds the fields of a price alert.

    Args:
        operator: Price operator.
        value: Level.
        **body: Further fields.

    Returns:
        AlertJobInput fields.
    """
    return {
        "condition": "price",
        "price": {"operator": operator, "value": value},
        **body,
    }


def _job(client: testclient.TestClient, job_id: str) -> dict[str, Any]:
    """Reads a job through the API.

    Args:
        client: Application client.
        job_id: Job id.

    Returns:
        The job.
    """
    listed: list[dict[str, Any]] = client.get(
        "/v1/script-alerts", headers=HEADERS
    ).json()
    found = [job for job in listed if job["job_id"] == job_id]
    assert len(found) == 1
    return found[0]


def _signals(client: testclient.TestClient) -> list[dict[str, Any]]:
    """Reads the tenant's alert log.

    Args:
        client: Application client.

    Returns:
        Alert signals, newest first.
    """
    signals: list[dict[str, Any]] = client.get(SIGNALS, headers=HEADERS).json()[
        "signals"
    ]
    return signals


def _push(
    client: testclient.TestClient, feed: _Feed, *candles: market.Candle
) -> None:
    """Pushes updates one at a time and waits for script rounds.

    Args:
        client: Application client (its portal runs the loop).
        feed: Mocked live feed.
        *candles: Updates in order.
    """
    assert client.portal is not None
    for candle in candles:
        client.portal.call(feed.push, candle)
    client.portal.call(asyncio.sleep, 0.05)


def test_only_once_price_alert_fires_once_then_releases_its_feed(
    app: App, contract_validate: Callable[[str, str, object], None]
) -> None:
    """A crossing up fires once with the filled message, then triggers."""
    client, _, now = app
    job = _save(
        client,
        **_price(
            "crossing_up",
            "100",
            frequency="only_once",
            message="{{ticker}} crossed {{close}} on {{exchange}}\nmore",
        ),
    )
    assert job["title"] == "Price crossing up 100"
    assert job["state"] == "active" and job["script_id"] is None
    feed = _Feed()
    service = _live(client, feed)
    assert client.portal is not None
    client.portal.call(_engine(service).refresh)
    assert _engine(service).series() == [(INSTRUMENT, "1m")]
    _push(client, feed, _candle("101"), _candle("99"))
    assert _signals(client) == []
    now.advance(500)
    _push(client, feed, _candle("101.50"))
    fired = _signals(client)
    assert len(fired) == 1
    contract_validate("signal.schema.json", "Signal", fired[0])
    assert fired[0]["message"] == "BTCUSD crossed 101.5 on MOCK\nmore"
    assert fired[0]["strategy_id"] == "price-alert"
    assert fired[0]["condition"] == "crossing_up"
    assert fired[0]["bar_start_ms"] == START_MS
    stored = _job(client, job["job_id"])
    assert stored["state"] == "triggered" and stored["emitted"] == 1
    assert stored["last_fired_ms"] == now.now_ms()
    _push(client, feed, _candle("99"), _candle("102"))
    assert len(_signals(client)) == 1
    client.portal.call(_engine(service).refresh)
    client.portal.call(asyncio.sleep, 0.05)
    assert _engine(service).series() == []
    assert feed.closed == [(INSTRUMENT, "1m")]
    client.portal.call(service.stop)


def test_replayed_history_only_tells_the_side(app: App) -> None:
    """A bar that closed before the save never fires but sets the side."""
    client, _, _ = app
    _save(client, **_price("crossing_up", "100", frequency="every_time"))
    feed = _Feed()
    service = _live(client, feed)
    assert client.portal is not None
    client.portal.call(_engine(service).refresh)
    earlier = START_MS - 60_000
    _push(
        client,
        feed,
        _candle("99", earlier - 60_000, is_final=True),
        _candle("101", earlier, is_final=True),
        _candle("99", earlier, is_final=True),
    )
    assert _signals(client) == []
    _push(client, feed, _candle("100.5"))
    assert len(_signals(client)) == 1
    client.portal.call(service.stop)


def test_once_per_bar_fires_once_per_bar_across_a_restart(app: App) -> None:
    """The bar of the last fire is stored, so a restart does not refire."""
    client, _, now = app
    job = _save(
        client, **_price("greater_than", "100", frequency="once_per_bar")
    )
    feed = _Feed()
    service = _live(client, feed)
    assert client.portal is not None
    client.portal.call(_engine(service).refresh)
    _push(client, feed, _candle("101"), _candle("102"))
    assert len(_signals(client)) == 1
    now.advance(60_000)
    _push(client, feed, _candle("99", START_MS + 60_000))
    _push(client, feed, _candle("103", START_MS + 60_000))
    assert len(_signals(client)) == 2
    client.portal.call(service.stop)
    restarted = _live(client, feed)
    client.portal.call(_engine(restarted).refresh)
    _push(client, feed, _candle("104", START_MS + 60_000))
    assert len(_signals(client)) == 2
    now.advance(60_000)
    _push(client, feed, _candle("105", START_MS + 120_000))
    assert len(_signals(client)) == 3
    stored = _job(client, job["job_id"])
    assert stored["emitted"] == 3 and stored["state"] == "active"
    assert stored["fired_bar_ms"] == START_MS + 120_000
    client.portal.call(restarted.stop)


def test_every_time_fires_at_most_once_a_second(app: App) -> None:
    """Every time repeats while the condition holds, throttled to 1/s."""
    client, _, now = app
    _save(client, **_price("less_than", "100", frequency="every_time"))
    feed = _Feed()
    service = _live(client, feed)
    assert client.portal is not None
    client.portal.call(_engine(service).refresh)
    fires = []
    for step, close in ((0, "99"), (400, "98"), (600, "97"), (100, "101")):
        now.advance(step)
        _push(client, feed, _candle(close))
        fires.append(len(_signals(client)))
    now.advance(1_000)
    _push(client, feed, _candle("96"))
    fires.append(len(_signals(client)))
    assert fires == [1, 1, 2, 2, 3]
    client.portal.call(service.stop)


def test_expired_jobs_stop_live_and_on_closed_bars(app: App) -> None:
    """Live and bar-close jobs become Expired once their expiry passes."""
    client, _, now = app
    live = _save(
        client,
        **_price(
            "greater_than",
            "0",
            frequency="every_time",
            expires_ms=now.now_ms() + 5_000,
        ),
    )
    closing = _save(
        client, **_price("greater_than", "0", expires_ms=now.now_ms() + 5_000)
    )
    feed = _Feed()
    service = _live(client, feed)
    assert client.portal is not None
    client.portal.call(_engine(service).refresh)
    now.advance(6_000)
    _push(client, feed, _candle("10"))
    assert _signals(client) == []
    assert _job(client, live["job_id"])["state"] == "expired"
    client.portal.call(service.run_once)
    assert _job(client, closing["job_id"])["state"] == "expired"
    client.portal.call(service.stop)


def test_bar_close_price_alert_judges_closed_bars(app: App) -> None:
    """Once per bar close fires for each newly closed bar, once."""
    client, _, now = app
    above = _save(client, **_price("greater_than", "0", message="{{close}}"))
    below = _save(client, **_price("less_than", "0"))
    service = _live(client, _Feed())
    now.advance(180_000)
    assert client.portal is not None
    client.portal.call(service.run_once)
    fired = _signals(client)
    assert len(fired) == 3
    assert all(signal["condition"] == "greater_than" for signal in fired)
    assert all(signal["bar_close_ms"] <= now.now_ms() for signal in fired)
    assert all(float(signal["message"]) > 0 for signal in fired)
    client.portal.call(service.run_once)
    assert len(_signals(client)) == 3
    assert _job(client, above["job_id"])["emitted"] == 3
    assert _job(client, below["job_id"])["emitted"] == 0


def test_script_alert_fires_on_the_forming_bar(app: App) -> None:
    """An alert script sees the forming bar; once per bar fires once."""
    client, _, now = app
    job = _save(
        client,
        script_id="builtin:channel",
        version=0,
        history_bars=20,
        inputs={"lower": 0, "upper": 1e12, "condition": "inside"},
        frequency="once_per_bar",
        message="{{ticker}} {{interval}} at {{close}}",
    )
    feed = _Feed()
    service = _live(client, feed)
    assert client.portal is not None
    client.portal.call(_engine(service).refresh)
    _push(client, feed, _candle("123.5"))
    fired = _signals(client)
    assert len(fired) == 1
    assert fired[0]["bar_start_ms"] == START_MS
    assert fired[0]["message"] == "BTCUSD 1m at 123.5"
    assert fired[0]["strategy_id"] == "builtin:channel"
    now.advance(1_000)
    _push(client, feed, _candle("124"))
    assert len(_signals(client)) == 1
    assert _job(client, job["job_id"])["emitted"] == 1
    client.portal.call(service.stop)


def test_script_rounds_coalesce_updates_and_share_runs(app: App) -> None:
    """Many updates and jobs of one script cost one run per round."""
    client, _, now = app
    for _ in range(3):
        _save(
            client,
            script_id="builtin:channel",
            version=0,
            history_bars=20,
            inputs={"lower": 0, "upper": 1e12, "condition": "inside"},
            frequency="once_per_bar",
        )
    feed = _Feed()
    service = _live(client, feed)
    engine = _engine(service)
    engine.script_interval_s = 0.5
    assert client.portal is not None
    client.portal.call(engine.refresh)
    for index in range(20):
        now.advance(10)
        client.portal.call(feed.push, _candle(f"{100 + index}"))
    client.portal.call(asyncio.sleep, 1.2)
    stats = engine.stats
    assert stats["updates"] == 20
    assert 1 <= stats["script_rounds"] <= 3
    assert stats["script_runs"] == stats["script_rounds"]
    assert stats["script_checks"] == 3 * stats["script_rounds"]
    assert len(_signals(client)) == 3
    client.portal.call(service.stop)


_VWAP: dict[str, Any] = {
    "script_id": "builtin:anchored_vwap",
    "version": 0,
    "history_bars": 20,
    "inputs": {},
}
"""A script alert on the built-in anchored VWAP (plot ``VWAP``)."""


def test_plot_condition_fires_on_closed_bars(app: App) -> None:
    """A study plot compared with a value fires once per closed bar."""
    client, _, now = app
    job = _save(
        client,
        **_VWAP,
        study={
            "kind": "plot",
            "plot": "VWAP",
            "operator": "greater_than",
            "value": "0",
        },
        sound={"tone": "harp", "repeat": 2},
    )
    assert job["title"] == "Anchored VWAP: VWAP greater than 0"
    assert job["study"] == {
        "kind": "plot",
        "plot": "VWAP",
        "operator": "greater_than",
        "value": "0",
    }
    assert job["sound"] == {"tone": "harp", "repeat": 2}
    never = _save(
        client,
        **_VWAP,
        study={
            "kind": "plot",
            "plot": "VWAP",
            "operator": "less_than",
            "other_plot": "VWAP",
        },
    )
    service = _live(client, _Feed())
    now.advance(180_000)
    assert client.portal is not None
    client.portal.call(service.run_once)
    fired = _signals(client)
    assert len(fired) == 3
    assert {signal["condition"] for signal in fired} == {"greater_than"}
    assert {signal["message"] for signal in fired} == {"VWAP greater than 0"}
    assert _job(client, job["job_id"])["emitted"] == 3
    assert _job(client, never["job_id"])["emitted"] == 0
    assert _job(client, job["job_id"])["sound"] == {"tone": "harp", "repeat": 2}


def test_missing_plot_is_the_jobs_error(app: App) -> None:
    """A plot the study does not draw shows as the job's error."""
    client, _, now = app
    job = _save(
        client,
        **_VWAP,
        study={
            "kind": "plot",
            "plot": "EMA",
            "operator": "crossing",
            "value": "1",
        },
    )
    service = _live(client, _Feed())
    now.advance(120_000)
    assert client.portal is not None
    client.portal.call(service.run_once)
    stored = _job(client, job["job_id"])
    assert stored["last_error"] == 'the script has no plot named "EMA"'
    assert stored["emitted"] == 0
    live = _save(
        client,
        **_VWAP,
        study={
            "kind": "plot",
            "plot": "EMA",
            "operator": "crossing",
            "value": "1",
        },
        frequency="every_time",
    )
    feed = _Feed()
    live_service = _live(client, feed)
    client.portal.call(_engine(live_service).refresh)
    _push(client, feed, _candle("123.5", now.now_ms() // 60_000 * 60_000))
    assert _job(client, live["job_id"])["last_error"] == (
        'the script has no plot named "EMA"'
    )
    client.portal.call(live_service.stop)


def test_plot_condition_fires_on_the_forming_bar(app: App) -> None:
    """Live, an indicator's plot point on the forming bar counts."""
    client, _, now = app
    _save(
        client,
        **_VWAP,
        study={
            "kind": "plot",
            "plot": "VWAP",
            "operator": "greater_than",
            "value": "0",
        },
        frequency="once_per_bar",
    )
    feed = _Feed()
    service = _live(client, feed)
    assert client.portal is not None
    client.portal.call(_engine(service).refresh)
    _push(client, feed, _candle("123.5"))
    fired = _signals(client)
    assert len(fired) == 1
    assert fired[0]["bar_start_ms"] == START_MS
    assert fired[0]["message"] == "VWAP greater than 0"
    now.advance(1_000)
    _push(client, feed, _candle("124"))
    assert len(_signals(client)) == 1
    client.portal.call(service.stop)


def test_jobs_without_study_or_sound_keep_their_json(app: App) -> None:
    """The new fields are left out of jobs that do not set them."""
    client, _, _ = app
    job = _save(client, **_price("crossing", "1"))
    assert "study" not in job and "sound" not in job
    stored = models.AlertJob.model_validate(job)
    assert '"study"' not in stored.model_dump_json()


@pytest.mark.parametrize(
    ("body", "fragment"),
    [
        ({"condition": "price"}, "needs a price condition"),
        (
            {
                **_price("crossing", "1"),
                "script_id": "builtin:channel",
            },
            "takes no script",
        ),
        (
            {"price": {"operator": "crossing", "value": "1"}},
            "needs a script_id and no price",
        ),
        ({**_price("crossing", "1"), "expires_ms": 1}, "in the future"),
        ({**_price("crossing", "1.5e3")}, "The request is invalid"),
        ({**_price("above", "1")}, "The request is invalid"),
        ({**_price("crossing", "1"), "frequency": "hourly"}, "invalid"),
        (
            {**_price("crossing", "1"), "study": {"kind": "alert"}},
            "a price alert takes no study condition",
        ),
        (
            {**_VWAP, "study": {"kind": "plot", "plot": "VWAP"}},
            "a plot condition needs a plot, an operator and either",
        ),
        (
            {**_VWAP, "study": {"kind": "alertcondition", "plot": "VWAP"}},
            "an alertcondition condition needs only the condition's name",
        ),
        (
            {**_VWAP, "study": {"kind": "alert", "name": "Long"}},
            "an alert() condition takes no plot, operator, value or name",
        ),
        ({**_VWAP, "study": {"kind": "line"}}, "The request is invalid"),
        ({**_VWAP, "sound": {"tone": "bell"}}, "The request is invalid"),
        ({**_VWAP, "sound": {"repeat": 101}}, "The request is invalid"),
    ],
)
def test_new_fields_are_validated(
    app: App, body: dict[str, Any], fragment: str
) -> None:
    """Conditions need their own fields; expiry must lie ahead."""
    client, _, _ = app
    response = client.post(
        "/v1/script-alerts",
        headers=HEADERS,
        json={"instrument_id": INSTRUMENT, "tf": "1m", "enabled": True, **body},
    )
    assert response.status_code == 422, response.text
    assert fragment in response.text


def test_old_clients_get_bar_close_script_alerts(app: App) -> None:
    """A body without the new fields saves the previous behaviour."""
    client, _, _ = app
    job = _save(
        client,
        script_id="builtin:channel",
        version=0,
        inputs={"lower": 0, "upper": 1e12, "condition": "inside"},
    )
    assert (job["condition"], job["frequency"], job["state"]) == (
        "script",
        "once_per_bar_close",
        "active",
    )
    assert job["price"] is None and job["expires_ms"] is None
    assert job["message"] == "" and job["last_fired_ms"] is None
    models.AlertJob.model_validate(job)


@pytest.mark.slow
@pytest.mark.skipif(
    not os.environ.get("JOSEPH_MEASURE_LIVE_ALERTS"),
    reason="cost measurement; set JOSEPH_MEASURE_LIVE_ALERTS=1",
)
def test_live_alert_costs(app: App, capsys: pytest.CaptureFixture[str]) -> None:
    """Measures price checks per update and script runs of a hot series.

    The numbers are recorded in docs/scripting/ALERTS.md.
    """
    client, _, now = app
    for index in range(1_000):
        operator = ("greater_than", "less_than", "crossing")[index % 3]
        _save(
            client,
            **_price(
                operator,
                "1000000000" if operator == "greater_than" else "-1",
                frequency=("every_time", "once_per_bar")[index % 2],
            ),
        )
    feed = _Feed()
    service = _live(client, feed)
    engine = _engine(service)
    assert client.portal is not None
    client.portal.call(engine.refresh)
    updates = 200
    started = time.perf_counter()
    for index in range(updates):
        client.portal.call(feed.push, _candle(f"{100 + index % 7}"))
    price_s = time.perf_counter() - started
    client.portal.call(service.stop)
    scripted = {}
    for _ in range(20):
        scripted = _save(
            client,
            script_id="builtin:channel",
            version=0,
            history_bars=300,
            inputs={"lower": 0, "upper": 1e12, "condition": "inside"},
            frequency="every_time",
        )
    hot_feed = _Feed()
    hot = _live(client, hot_feed)
    started = time.perf_counter()
    for _ in range(5):
        client.portal.call(
            hot.live_run,
            PRINCIPAL.tenant_id,
            models.AlertJob.model_validate(scripted),
            _candle("100"),
        )
    run_ms = (time.perf_counter() - started) / 5 * 1000
    hot_engine = _engine(hot)
    hot_engine.script_interval_s = 1.0
    client.portal.call(hot_engine.refresh)
    assert hot_engine.series() == [(INSTRUMENT, "1m")]
    started = time.perf_counter()
    for index in range(100):
        now.advance(20)
        client.portal.call(hot_feed.push, _candle(f"{100 + index}"))
        client.portal.call(asyncio.sleep, 0.02)
    client.portal.call(asyncio.sleep, 1.5)
    script_s = time.perf_counter() - started
    stats = hot_engine.stats
    checks = engine.stats["price_checks"]
    with capsys.disabled():
        print(  # noqa: T201 - The measurement is the test's output.
            f"\nprice: {updates} updates x {checks // updates} jobs in "
            f"{price_s:.2f} s = {price_s / checks * 1e6:.1f} us per check"
            f"\nscript run (300 bars, forming bar): {run_ms:.1f} ms"
            f"\nscripts: 100 updates x 20 jobs in {script_s:.2f} s: "
            f"{stats['script_rounds']} rounds, {stats['script_runs']} runs, "
            f"{stats['script_checks']} checks (2000 without batching)"
        )
    client.portal.call(hot.stop)
