# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Strategy activations: lifecycle, signals, dedupe, forwarding, restart."""

from __future__ import annotations

import dataclasses
from collections.abc import Callable
from collections.abc import Iterator
from typing import Any

import pydantic
import pytest
import sqlalchemy as sa
from fastapi import testclient
from sqlalchemy import pool

from joseph import bootstrap
from joseph.alerts.adapters import memory as alert_memory
from joseph.alerts.adapters import sql as alerts_sql
from joseph.alerts.domain import model as alert_model
from joseph.domain import clock
from joseph.domain import errors
from joseph.domain import identity
from joseph.platform import config
from joseph.platform import db
from joseph.scripts import activations
from joseph.scripts import models
from joseph.scripts import service as script_service
from joseph.signals.adapters import memory as signal_memory
from joseph.signals.adapters import sql as signals_sql
from joseph.signals.app import ports as signal_ports
from joseph.signals.app import service as signal_service

BAR_MS = 60_000
"""One-minute bars."""

NOW = 1_795_277_530_000
"""Fixed market clock start."""

OWNER = identity.Principal("tenant-a", "user-a")
"""Activation owner."""


class _Runner:
    """Docker runner stand-in.

    Attributes:
        enabled: Whether tenant source can execute.
    """

    def __init__(self, enabled: bool) -> None:
        """Sets availability.

        Args:
            enabled: Whether tenant source can execute.
        """
        self.enabled = enabled


class _Market:
    """Market clock stand-in.

    Attributes:
        clock: Manual clock.
    """

    def __init__(self, manual: clock.ManualClock) -> None:
        """Wraps the clock.

        Args:
            manual: Manual clock.
        """
        self.clock = manual

    def now_ms(self) -> int:
        """Reads the clock.

        Returns:
            UTC epoch milliseconds.
        """
        return self.clock.now_ms()


class _Scripts:
    """ScriptService stand-in that returns scripted strategy results.

    Attributes:
        market_data: Clock holder.
        runner: Tenant runtime availability.
        source_hash: Hash the resolved built-in reports.
        orders: Orders queued on the newest bar of the next run.
        position: Simulated position after the next run.
        closed: Start of the newest closed bar of the next run.
        runs: Number of runs.
        during_run: Called inside every run, before it returns.
        failing: Instruments whose runs raise a non-domain error.
    """

    def __init__(self, manual: clock.ManualClock) -> None:
        """Starts without orders.

        Args:
            manual: Manual clock.
        """
        self.market_data = _Market(manual)
        self.runner = _Runner(enabled=False)
        self.source_hash = "a" * 64
        self.orders: list[dict[str, Any]] = []
        self.position = 0.0
        self.closed = NOW - BAR_MS
        self.runs = 0
        self.during_run: Callable[[], None] | None = None
        self.failing: set[str] = set()

    def resolve(
        self, tenant_id: str, script_id: str, version: int | None = None
    ) -> script_service.ResolvedScript:
        """Resolves a fake catalog strategy or a tenant indicator.

        Args:
            tenant_id: Owner.
            script_id: Script id.
            version: Ignored.

        Returns:
            Resolved script.
        """
        del tenant_id, version
        catalog = script_id.startswith("builtin:")
        return script_service.ResolvedScript(
            script_id=script_id,
            version=0 if catalog else 3,
            kind="strategy" if script_id != "plotter" else "indicator",
            name="Test strategy",
            overlay=True,
            defaults={},
            requests={},
            source_hash=self.source_hash if catalog else "sha256:t",
            entry=object() if catalog else None,  # type: ignore[arg-type]  # a marker stands in for a catalog entry
            tenant=None,
        )

    def runnable(self, script: script_service.ResolvedScript) -> bool:
        """Tells whether a script can run.

        Args:
            script: Resolved script.

        Returns:
            True for catalog scripts or with the runner enabled.
        """
        return script.entry is not None or self.runner.enabled

    async def run(
        self,
        principal: identity.Principal,
        script_id: str,
        request: models.ScriptRun,
    ) -> models.ScriptResult:
        """Returns the scripted result.

        Args:
            principal: Caller.
            script_id: Script id.
            request: Run request.

        Returns:
            A strategy result whose newest bar closes at ``closed + BAR_MS``.

        Raises:
            RuntimeError: For an instrument in ``failing``.
        """
        del principal
        self.runs += 1
        if request.instrument_id in self.failing:
            raise RuntimeError("unexpected failure")
        if self.during_run is not None:
            self.during_run()
        return models.ScriptResult.model_validate(
            {
                "script_id": script_id,
                "version": 0,
                "kind": "strategy",
                "source_hash": self.source_hash,
                "instrument_id": request.instrument_id,
                "tf": request.tf.value,
                "bars_count": 2,
                "feed_state": "LIVE",
                "data_source": "test",
                "complete": True,
                "overlay": True,
                "plots": [],
                "fills": [],
                "equity_curve": [],
                "metrics": {},
                "orders": self.orders,
                "position_size": self.position,
                "bar_closes": {
                    str(self.closed - BAR_MS): self.closed,
                    str(self.closed): self.closed + BAR_MS,
                },
            }
        )


@dataclasses.dataclass
class _Harness:
    """Service under test and its collaborators.

    Attributes:
        clock: Manual clock.
        scripts: Script stand-in.
        engine: SQLite engine.
        signals: Signal service.
        outbox: Delivery outbox.
        subscriptions: Subscription store.
        service: Activation service.
    """

    clock: clock.ManualClock
    scripts: _Scripts
    engine: sa.Engine
    signals: signal_service.SignalService
    outbox: alert_memory.InMemoryOutbox
    subscriptions: alert_memory.InMemorySubscriptionRepository
    service: activations.StrategyActivations

    def restart(self) -> activations.StrategyActivations:
        """Builds a new service on the same database, like a restart.

        Returns:
            The new service.
        """
        self.service = activations.StrategyActivations(
            self.scripts,  # type: ignore[arg-type]  # a stub stands in for ScriptService
            self.engine,
            history=self.signals,
            subscriptions=self.subscriptions,
            outbox=self.outbox,
            forward_execution=True,
        )
        return self.service


@pytest.fixture
def harness() -> _Harness:
    """Builds an activation service over in-memory stores.

    Returns:
        The harness.
    """
    manual = clock.ManualClock(NOW)
    engine = sa.create_engine(
        "sqlite+pysqlite:///:memory:",
        poolclass=pool.StaticPool,
        connect_args={"check_same_thread": False},
    )
    built = _Harness(
        clock=manual,
        scripts=_Scripts(manual),
        engine=engine,
        signals=signal_service.SignalService(
            signal_memory.InMemorySignalRepository()
        ),
        outbox=alert_memory.InMemoryOutbox(),
        subscriptions=alert_memory.InMemorySubscriptionRepository(),
        service=None,  # type: ignore[arg-type]  # restart() assigns it below
    )
    built.restart()
    return built


def _request(**changes: Any) -> activations.StrategyActivationInput:
    """Builds an activation request.

    Args:
        **changes: Field overrides.

    Returns:
        Request for builtin:test on one instrument.
    """
    body: dict[str, Any] = {
        "script_id": "builtin:test",
        "instrument_ids": ["binance:perp:BTCUSDT"],
        "tf": "1m",
        "mode": "PAPER",
    }
    return activations.StrategyActivationInput.model_validate(body | changes)


def _close_bar(
    harness: _Harness | _SqlHarness, orders: list[dict[str, Any]]
) -> None:
    """Advances one bar and scripts orders on the newly closed bar.

    Args:
        harness: Harness.
        orders: Orders queued on the newest closed bar.
    """
    harness.clock.advance(BAR_MS)
    harness.scripts.closed += BAR_MS
    harness.scripts.orders = [
        {
            "time_ms": harness.scripts.closed,
            "reference": 100.0,
            "status": "pending",
            **order,
        }
        for order in orders
    ]


async def test_entry_becomes_one_forwarded_signal(harness: _Harness) -> None:
    """A PAPER entry is recorded once and routed to UI and execution."""
    activation = harness.service.create(OWNER, _request())
    assert activation.strategy_version_id == "builtin:test:vaaaaaaaaaaaa"
    assert await harness.service.run_once() == 0
    _close_bar(
        harness,
        [{"action": "long", "quantity": 1, "stop": 95.0, "target": 110.0}],
    )
    assert await harness.service.run_once() == 1
    (signal,) = harness.signals.query(OWNER, signal_ports.SignalFilter())
    assert signal.kind == "ENTRY_CONFIRMED"
    assert signal.direction == "LONG"
    assert signal.mode == "PAPER"
    assert signal.strategy_version_id == activation.strategy_version_id
    assert signal.bar_start_ms == harness.scripts.closed
    assert str(signal.entry_price) == "100.0"
    assert str(signal.stop_price) == "95.0"
    assert str(signal.rr) == "2.00"
    channels = sorted(r.channel.value for r in harness.outbox.all())
    assert channels == ["EXECUTION", "UI"]
    assert await harness.service.run_once() == 0
    assert len(harness.outbox.all()) == 2
    stored = harness.service.get(OWNER, activation.activation_id)
    assert stored.emitted == 1
    assert stored.instruments["binance:perp:BTCUSDT"].last_error is None


async def test_alert_only_is_not_forwarded_and_exits_signal(
    harness: _Harness,
) -> None:
    """ALERT_ONLY entries reach the UI only; closes are exit signals."""
    harness.service.create(OWNER, _request(mode="ALERT_ONLY"))
    _close_bar(harness, [{"action": "short", "quantity": 1}])
    await harness.service.run_once()
    harness.scripts.position = -1.0
    _close_bar(harness, [{"action": "close", "quantity": 0}])
    await harness.service.run_once()
    kinds = [
        (s.kind, s.direction)
        for s in harness.signals.query(OWNER, signal_ports.SignalFilter())
    ]
    assert kinds == [
        ("POSITION_EXITED", "SHORT"),
        ("ENTRY_CONFIRMED", "SHORT"),
    ]
    assert {r.channel for r in harness.outbox.all()} == {alert_model.Channel.UI}


async def test_reversal_emits_exit_then_entry(harness: _Harness) -> None:
    """A long target while short exits the short and enters long."""
    harness.service.create(OWNER, _request())
    harness.scripts.position = -2.0
    _close_bar(harness, [{"action": "long", "quantity": 1}])
    created = await harness.service.run_once()
    assert created == 2
    kinds = {
        s.kind
        for s in harness.signals.query(OWNER, signal_ports.SignalFilter())
    }
    assert kinds == {"POSITION_EXITED", "ENTRY_CONFIRMED"}


async def test_history_is_never_replayed(harness: _Harness) -> None:
    """Bars closed before activation, while paused or before a restart."""
    _close_bar(harness, [{"action": "long", "quantity": 1}])
    activation = harness.service.create(OWNER, _request())
    assert await harness.service.run_once() == 0
    harness.service.set_state(OWNER, activation.activation_id, "PAUSED")
    _close_bar(harness, [{"action": "long", "quantity": 1}])
    assert await harness.service.run_once() == 0
    harness.service.set_state(OWNER, activation.activation_id, "ACTIVE")
    assert await harness.service.run_once() == 0
    harness.restart()
    assert await harness.service.run_once() == 0
    _close_bar(harness, [{"action": "long", "quantity": 1}])
    assert await harness.service.run_once() == 1
    harness.restart()
    assert await harness.service.run_once() == 0


async def test_stale_bars_and_changed_code_do_not_signal(
    harness: _Harness,
) -> None:
    """A bar closed long ago is skipped; a new built-in hash is an error."""
    activation = harness.service.create(OWNER, _request())
    harness.scripts.closed += BAR_MS
    harness.scripts.orders = [
        {
            "time_ms": harness.scripts.closed,
            "action": "long",
            "quantity": 1,
            "reference": 100.0,
            "status": "pending",
        }
    ]
    harness.clock.advance(60 * BAR_MS)
    assert await harness.service.run_once() == 0
    harness.scripts.source_hash = "b" * 64
    _close_bar(harness, [{"action": "long", "quantity": 1}])
    assert await harness.service.run_once() == 0
    stored = harness.service.get(OWNER, activation.activation_id)
    assert stored.last_error is not None
    assert "changed" in stored.last_error
    with pytest.raises(errors.ConflictError):
        harness.service.set_state(OWNER, activation.activation_id, "PAUSED")
        harness.service.set_state(OWNER, activation.activation_id, "ACTIVE")


def test_activation_rules(harness: _Harness) -> None:
    """AUTO_LIVE, non-strategies, unknown channels and tenant source."""
    with pytest.raises(errors.TradeModeDisabledError):
        harness.service.create(OWNER, _request(mode="AUTO_LIVE"))
    with pytest.raises(errors.ValidationFailedError):
        harness.service.create(OWNER, _request(script_id="plotter"))
    with pytest.raises(errors.ValidationFailedError):
        harness.service.create(OWNER, _request(channels=["EXECUTION"]))
    with pytest.raises(errors.ValidationFailedError, match="bond ETF"):
        harness.service.create(
            OWNER, _request(instrument_ids=["treasury:rate:UST10Y"])
        )
    with pytest.raises(errors.UnsupportedError):
        harness.service.create(OWNER, _request(script_id="my-strategy"))
    harness.scripts.runner.enabled = True
    tenant = harness.service.create(OWNER, _request(script_id="my-strategy"))
    assert tenant.strategy_version_id == "my-strategy:v3"
    other = identity.Principal("tenant-b", "user-b")
    assert harness.service.list_owned(other).activations == []
    with pytest.raises(errors.NotFoundError):
        harness.service.get(other, tenant.activation_id)
    harness.service.delete(OWNER, tenant.activation_id)
    assert harness.service.list_owned(OWNER).activations == []


HEADERS = {"Authorization": "Bearer act-a"}
"""Ordinary authenticated user."""


@pytest.fixture
def client() -> Iterator[testclient.TestClient]:
    """Serves a DEMO engine with the activation loop off.

    Yields:
        Started application client.
    """
    settings = dataclasses.replace(
        config.Settings(),
        demo_only=True,
        database_url="sqlite://",
        strategy_activations_enabled=False,
        script_runtime="disabled",
        dev_tokens=config.parse_dev_tokens("act-a:tenant-a:user-a"),
    )
    container = bootstrap.build_container(
        settings, clock=clock.ManualClock(NOW)
    )
    with testclient.TestClient(
        bootstrap.create_application(container)
    ) as connection:
        yield connection


def test_api_lifecycle_with_a_builtin_strategy(
    client: testclient.TestClient,
) -> None:
    """An activation is created, evaluated, paused, resumed and deleted."""
    refused = client.post(
        "/v1/strategy-activations",
        headers=HEADERS,
        json={
            "script_id": "builtin:ema-trend-long",
            "instrument_ids": ["mock:perp:BTCUSD"],
            "tf": "1m",
            "mode": "AUTO_LIVE",
        },
    )
    assert refused.status_code == 409
    assert refused.json()["code"] == "TRADE_MODE_DISABLED"
    created = client.post(
        "/v1/strategy-activations",
        headers=HEADERS,
        json={
            "script_id": "builtin:ema-trend-long",
            "instrument_ids": ["mock:perp:BTCUSD"],
            "tf": "1m",
            "mode": "PAPER",
            "inputs": {"require_flow": False},
            "history_bars": 200,
        },
    )
    assert created.status_code == 201, created.text
    body = created.json()
    assert body["state"] == "ACTIVE"
    assert body["strategy_version_id"].startswith("builtin:ema-trend-long:v")
    service = client.app.state.strategy_activations  # type: ignore[attr-defined]  # TestClient.app is typed as a plain ASGI callable
    client.portal.call(service.run_once)  # type: ignore[union-attr]  # the portal exists inside the client context
    read = client.get(
        f"/v1/strategy-activations/{body['activation_id']}", headers=HEADERS
    ).json()
    assert read["last_checked_ms"] is not None
    assert read["instruments"]["mock:perp:BTCUSD"]["last_error"] is None
    paused = client.post(
        f"/v1/strategy-activations/{body['activation_id']}/pause",
        headers=HEADERS,
    )
    assert paused.json()["state"] == "PAUSED"
    resumed = client.post(
        f"/v1/strategy-activations/{body['activation_id']}/resume",
        headers=HEADERS,
    )
    assert resumed.json()["state"] == "ACTIVE"
    listing = client.get("/v1/strategy-activations", headers=HEADERS).json()
    assert [a["activation_id"] for a in listing["activations"]] == [
        body["activation_id"]
    ]
    assert listing["runtime_enabled"] is False
    assert (
        client.delete(
            f"/v1/strategy-activations/{body['activation_id']}",
            headers=HEADERS,
        ).status_code
        == 204
    )


def test_strategy_backtest_returns_orders_and_trades(
    client: testclient.TestClient,
) -> None:
    """A built-in strategy run reports orders, trades and trade metrics."""
    response = client.post(
        "/v1/scripts/builtin:rsi-reversion-short/run",
        headers=HEADERS,
        json={
            "instrument_id": "mock:perp:BTCUSD",
            "tf": "1m",
            "limit": 1000,
            "inputs": {"min_rr": 0},
        },
    )
    assert response.status_code == 200, response.text
    body = response.json()
    assert body["kind"] == "strategy"
    assert "trade_count" in body["metrics"]
    assert len(body["trades"]) >= body["metrics"]["trade_count"]
    for order in body["orders"]:
        assert order["action"] in {"short", "close"}
    report = body["strategy"]["report"]
    assert report["all"]["total_trades"] == body["metrics"]["trade_count"]
    assert len(body["strategy"]["fills"]) == len(body["fills"])
    assert report["properties"]["props"]["initial_capital"] == 10000


def test_strategy_properties_apply_to_python_strategies(
    client: testclient.TestClient,
) -> None:
    """A run's strategy_properties replace a Python strategy's defaults."""
    response = client.post(
        "/v1/scripts/builtin:rsi-reversion-short/run",
        headers=HEADERS,
        json={
            "instrument_id": "mock:perp:BTCUSD",
            "tf": "1m",
            "limit": 300,
            "strategy_properties": {
                "initial_capital": 5000,
                "commission_type": "cash_per_order",
                "commission_value": 1,
            },
        },
    )
    assert response.status_code == 200, response.text
    body = response.json()
    props = body["strategy"]["report"]["properties"]["props"]
    assert props["initial_capital"] == 5000
    assert props["commission_type"] == "cash_per_order"
    assert body["metrics"]["initial_equity"] == 5000
    accepted = client.post(
        "/v1/scripts/builtin:rsi-reversion-short/run",
        headers=HEADERS,
        json={
            "instrument_id": "mock:perp:BTCUSD",
            "tf": "1m",
            "limit": 300,
            "strategy_properties": {"calc_on_order_fills": True},
        },
    )
    assert accepted.status_code == 200, accepted.text
    applied = accepted.json()["strategy"]["report"]["properties"]["props"]
    assert applied["calc_on_order_fills"] is True


ETH = "binance:perp:ETHUSDT"
"""Second activated instrument."""


@dataclasses.dataclass
class _SqlHarness:
    """Activation service over the SQL signal store and outbox.

    Attributes:
        clock: Manual clock.
        scripts: Script stand-in.
        engine: SQLite engine holding every table.
        outbox: Delivery outbox on that engine.
        service: Activation service.
    """

    clock: clock.ManualClock
    scripts: _Scripts
    engine: sa.Engine
    outbox: alerts_sql.SqlOutbox
    service: activations.StrategyActivations


class _CrashingOutbox(alerts_sql.SqlOutbox):
    """SQL outbox that crashes while queueing, like a process dying.

    Attributes:
        crash: Whether the next enqueue raises.
    """

    crash = True

    def enqueue(
        self,
        record: alert_model.DeliveryRecord,
        connection: sa.Connection | None = None,
    ) -> bool:
        """Queues a delivery unless crashing.

        Args:
            record: Delivery.
            connection: Transaction to join.

        Returns:
            Whether it was new.

        Raises:
            RuntimeError: While ``crash`` is set.
        """
        if self.crash:
            raise RuntimeError("crashed between recording and queueing")
        return super().enqueue(record, connection)


def _sql_harness(outbox: type[alerts_sql.SqlOutbox]) -> _SqlHarness:
    """Builds an activation service whose signals and outbox are SQL.

    The database is in-memory SQLite, or a PostgreSQL schema under
    ``JOSEPH_TEST_POSTGRES_URL``.

    Args:
        outbox: Outbox class to use.

    Returns:
        The harness.
    """
    manual = clock.ManualClock(NOW)
    engine = db.create_engine("sqlite://")
    signals_sql.create_schema(engine)
    alerts_sql.create_schema(engine)
    scripts = _Scripts(manual)
    sink = outbox(engine)
    return _SqlHarness(
        clock=manual,
        scripts=scripts,
        engine=engine,
        outbox=sink,
        service=activations.StrategyActivations(
            scripts,  # type: ignore[arg-type]  # a stub stands in for ScriptService
            engine,
            history=signal_service.SignalService(
                signals_sql.SqlSignalRepository(engine)
            ),
            subscriptions=alert_memory.InMemorySubscriptionRepository(),
            outbox=sink,
            forward_execution=True,
        ),
    )


def _stored(engine: sa.Engine) -> tuple[int, int]:
    """Counts stored signals and queued deliveries.

    Args:
        engine: Database.

    Returns:
        Signal rows and outbox rows.
    """
    with engine.connect() as connection:
        signal_rows = connection.execute(
            sa.select(sa.func.count()).select_from(signals_sql.SIGNALS)
        ).scalar_one()
        outbox_rows = connection.execute(
            sa.select(sa.func.count()).select_from(alerts_sql.OUTBOX)
        ).scalar_one()
    return int(signal_rows), int(outbox_rows)


ENTRY = [{"action": "long", "quantity": 1, "stop": 95.0, "target": 110.0}]
"""A long entry with a stop and a target."""


async def test_a_pause_during_the_pass_discards_its_signals() -> None:
    """A failed compare-and-swap records and routes nothing."""
    harness = _sql_harness(alerts_sql.SqlOutbox)
    activation = harness.service.create(OWNER, _request())
    _close_bar(harness, ENTRY)

    def pause() -> None:
        """Pauses the activation while it is evaluated."""
        harness.service.set_state(OWNER, activation.activation_id, "PAUSED")

    harness.scripts.during_run = pause
    assert await harness.service.run_once() == 0
    assert _stored(harness.engine) == (0, 0)
    stored = harness.service.get(OWNER, activation.activation_id)
    assert (stored.state, stored.emitted) == ("PAUSED", 0)


async def test_deleting_an_activation_stops_its_running_pass() -> None:
    """A deleted activation is not evaluated on its other instruments."""
    harness = _sql_harness(alerts_sql.SqlOutbox)
    activation = harness.service.create(
        OWNER, _request(instrument_ids=["binance:perp:BTCUSDT", ETH])
    )
    _close_bar(harness, ENTRY)

    def delete() -> None:
        """Deletes the activation while it is evaluated."""
        harness.service.delete(OWNER, activation.activation_id)

    harness.scripts.during_run = delete
    assert await harness.service.run_once() == 0
    assert harness.scripts.runs == 1
    assert _stored(harness.engine) == (0, 0)


async def test_a_crash_before_queueing_loses_no_signal() -> None:
    """Signals and their deliveries commit together or not at all."""
    harness = _sql_harness(_CrashingOutbox)
    activation = harness.service.create(OWNER, _request())
    _close_bar(harness, ENTRY)
    assert await harness.service.run_once() == 0
    assert _stored(harness.engine) == (0, 0)
    assert harness.service.get(OWNER, activation.activation_id).emitted == 0
    assert isinstance(harness.outbox, _CrashingOutbox)
    harness.outbox.crash = False
    assert await harness.service.run_once() == 1
    assert _stored(harness.engine) == (1, 2)
    assert harness.service.get(OWNER, activation.activation_id).emitted == 1


async def test_one_failing_activation_does_not_stop_the_pass() -> None:
    """A non-domain error is isolated to its own activation."""
    harness = _sql_harness(alerts_sql.SqlOutbox)
    harness.service.create(OWNER, _request())
    healthy = harness.service.create(OWNER, _request(instrument_ids=[ETH]))
    harness.scripts.failing = {"binance:perp:BTCUSDT"}
    _close_bar(harness, ENTRY)
    assert await harness.service.run_once() == 1
    assert harness.service.get(OWNER, healthy.activation_id).emitted == 1


async def test_a_skipped_stale_bar_is_reported(harness: _Harness) -> None:
    """The checkpoint moves past a stale bar and last_error says so."""
    activation = harness.service.create(OWNER, _request())
    _close_bar(harness, ENTRY)
    harness.clock.advance(60 * BAR_MS)
    assert await harness.service.run_once() == 0
    status = harness.service.get(OWNER, activation.activation_id).instruments[
        "binance:perp:BTCUSDT"
    ]
    assert status.last_processed_ms == harness.scripts.closed + BAR_MS
    assert (status.last_error or "").startswith(activations.STALE_PREFIX)
    assert await harness.service.run_once() == 0
    kept = harness.service.get(OWNER, activation.activation_id).instruments[
        "binance:perp:BTCUSDT"
    ]
    assert kept.last_error == status.last_error
    harness.scripts.closed += 60 * BAR_MS
    _close_bar(harness, [])
    await harness.service.run_once()
    fresh = harness.service.get(OWNER, activation.activation_id).instruments[
        "binance:perp:BTCUSDT"
    ]
    assert fresh.last_error is None


async def test_reward_risk_rounds_half_even_and_needs_a_risk(
    harness: _Harness,
) -> None:
    """Reward/risk rounds half-even and is absent when entry equals stop."""
    harness.service.create(OWNER, _request())
    _close_bar(
        harness,
        [{"action": "long", "quantity": 1, "stop": 99.5, "target": 100.998}],
    )
    assert await harness.service.run_once() == 1
    harness.scripts.position = 1.0
    _close_bar(
        harness,
        [{"action": "short", "quantity": 1, "stop": 100.0, "target": 90.0}],
    )
    assert await harness.service.run_once() == 2
    found = harness.signals.query(OWNER, signal_ports.SignalFilter())
    entries = {s.direction: s for s in found if s.kind == "ENTRY_CONFIRMED"}
    assert str(entries["LONG"].rr) == "2.00"
    assert entries["SHORT"].rr is None


def test_passes_start_on_a_fixed_cadence() -> None:
    """A pass's duration does not delay the next start."""
    assert activations.next_pass_at(100.0, 10.0, 103.0) == 110.0
    assert activations.next_pass_at(100.0, 10.0, 110.0) == 120.0
    assert activations.next_pass_at(100.0, 10.0, 125.0) == 130.0


def test_history_bars_accepts_the_warmup_minimum() -> None:
    """50 closed bars is the smallest accepted history; 49 is refused."""
    assert _request(history_bars=50).history_bars == 50
    with pytest.raises(pydantic.ValidationError):
        _request(history_bars=49)


def test_joined_inserts_report_new_rows_only() -> None:
    """insert_or_ignore tells a new row from a duplicate on every database."""
    engine = db.create_engine("sqlite://")
    signals_sql.create_schema(engine)
    values = {
        "signal_id": "sig-1",
        "tenant_id": "tenant-a",
        "dedupe_key": "key",
        "strategy_id": "builtin:test",
        "strategy_version_id": "builtin:test:v1",
        "instrument_id": "binance:perp:BTCUSDT",
        "kind": "ENTRY_CONFIRMED",
        "bar_close_ms": 1,
        "body_json": "{}",
    }
    with engine.begin() as connection:
        assert db.insert_or_ignore(connection, signals_sql.SIGNALS, values)
        assert not db.insert_or_ignore(
            connection, signals_sql.SIGNALS, values | {"signal_id": "sig-2"}
        )
