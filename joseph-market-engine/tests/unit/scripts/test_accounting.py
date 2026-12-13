# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The host replays strategy records and refuses forged ones."""

from __future__ import annotations

import copy
from typing import Any

import pytest

import joseph_script
from joseph.domain import errors
from joseph.domain import timeframes
from joseph.scripts import accounting
from joseph.scripts import models
from joseph.scripts import worker

HOUR = 3_600_000
"""One hour in milliseconds."""

BARS = [
    {
        "time_ms": index * HOUR,
        "open": 100.0 + index,
        "high": 102.0 + index,
        "low": 98.0 + index,
        "close": 100.5 + index,
        "volume": 1.0,
    }
    for index in range(8)
]
"""Authoritative source prices, independent of the user-code output."""

SETTINGS = {"mintick": 0.01, "min_qty": 0.0}
"""Broker settings of the runs."""


class Cross(joseph_script.Strategy):
    """Buys on the second bar and closes on the fifth."""

    ID = "cross"

    def on_bar(self, ctx: Any) -> None:
        """Enters long, then closes.

        Args:
            ctx: Script context.
        """
        if ctx.bar_index == 1:
            ctx.entry("long", 2, stop=90, comment="up")
        if ctx.bar_index == 4:
            ctx.close("down")


def _record(cls: type = Cross) -> dict[str, Any]:
    """Runs a strategy in the worker and returns its record.

    Args:
        cls: Strategy class.

    Returns:
        The ``backtest`` record.
    """
    result = worker.run_class(
        cls,
        {
            "kind": "strategy",
            "bars": BARS,
            "timeframe": "1h",
            "inputs": {},
            "strategy_settings": SETTINGS,
        },
    )
    return dict(result["backtest"])


def _result() -> models.ScriptResult:
    """Returns a worker result with fabricated balances.

    Returns:
        A strategy result claiming excess profit.
    """
    return models.ScriptResult(
        script_id="audit",
        version=1,
        kind="strategy",
        source_hash="test",
        instrument_id="mock:perp:BTCUSD",
        tf="1h",
        bars_count=len(BARS),
        feed_state="DEMO",
        data_source="mock",
        complete=True,
        overlay=True,
        plots=[],
        fills=[],
        equity_curve=[],
        metrics={"final_equity": 1e9},
    )


def _verify(record: object) -> dict[str, Any]:
    """Verifies a record over the test bars.

    Args:
        record: The record.

    Returns:
        The host outcome.
    """
    return accounting.verify(
        record,
        settings=SETTINGS,
        bars=BARS,
        timeframe="1h",
        symbol="mock:perp:BTCUSD",
        inputs={"length": 5, "source": "close"},
    )


def test_reconcile_replaces_claimed_performance() -> None:
    """The result carries the host's replay, never the claimed numbers."""
    request = models.ScriptRun(
        instrument_id="mock:perp:BTCUSD", tf=timeframes.Timeframe.H1
    )
    result = accounting.reconcile(
        _result(),
        _record(),
        BARS,
        request,
        settings=SETTINGS,
        inputs={},
    )
    assert result.metrics["final_equity"] == pytest.approx(10006.0)
    assert result.metrics["net_profit"] == pytest.approx(6.0)
    assert [(fill.side, fill.price) for fill in result.fills] == [
        ("buy", 102.0),
        ("sell", 105.0),
    ]
    assert result.trades[0].pnl == pytest.approx(6.0)
    assert len(result.equity_curve) == len(BARS)
    assert result.strategy is not None
    report: Any = result.strategy
    assert report["report"]["all"]["total_trades"] == 1


def test_the_report_names_the_run() -> None:
    """The Properties tab carries the symbol, timeframe and inputs."""
    properties = _verify(_record())["strategy"]["report"]["properties"]
    assert properties["symbol"] == "mock:perp:BTCUSD"
    assert properties["inputs"] == [
        {"name": "length", "value": "5"},
        {"name": "source", "value": "close"},
    ]


def test_a_named_benchmark_reaches_the_report() -> None:
    """A run naming a benchmark gets its analytics in the report."""
    closes = [100.0 + (index % 4) * 2.0 for index in range(len(BARS))]
    outcome = accounting.verify(
        _record(),
        settings=SETTINGS,
        bars=BARS,
        timeframe="1h",
        symbol="mock:perp:BTCUSD",
        inputs={},
        benchmark={"instrument": "mock:perp:ETHUSD", "closes": closes},
    )
    bench = outcome["strategy"]["report"]["benchmark"]
    assert bench["instrument"] == "mock:perp:ETHUSD"
    assert len(bench["equity"]) == len(BARS)
    assert bench["beta"] is not None


def test_reconcile_carries_the_benchmark_analytics() -> None:
    """The reconciled result's report carries the run's benchmark analytics."""
    request = models.ScriptRun(
        instrument_id="mock:perp:BTCUSD", tf=timeframes.Timeframe.H1
    )
    closes = [100.0 + (index % 4) * 2.0 for index in range(len(BARS))]
    result = accounting.reconcile(
        _result(),
        _record(),
        BARS,
        request,
        settings=SETTINGS,
        inputs={},
        benchmark={"instrument": "mock:perp:ETHUSD", "closes": closes},
    )
    assert result.strategy is not None
    report: Any = result.strategy
    bench = report["report"]["benchmark"]
    assert bench["instrument"] == "mock:perp:ETHUSD"
    assert len(bench["equity"]) == len(BARS)


class _Late(joseph_script.Strategy):
    """Enters on the last bar."""

    ID = "late"

    def on_bar(self, ctx: Any) -> None:
        """Enters with a stop on the last bar.

        Args:
            ctx: Script context.
        """
        if ctx.is_last:
            ctx.entry("long", 3, stop=100, target=120)


def test_pending_entries_become_activation_orders() -> None:
    """An entry on the last bar is a pending order with its levels."""
    summary = _verify(_record(_Late))["summary"]
    assert summary["orders"] == [
        {
            "time_ms": BARS[-1]["time_ms"],
            "action": "long",
            "quantity": 3.0,
            "reference": BARS[-1]["close"],
            "stop": 100.0,
            "target": 120.0,
            "comment": "long",
            "status": "pending",
            "fill_time_ms": None,
        }
    ]


@pytest.mark.parametrize(
    "forge",
    [
        lambda r: r["fills"][0].update(price=r["fills"][0]["price"] - 1),
        lambda r: r["fills"].pop(),
        lambda r: r["fills"].append(copy.deepcopy(r["fills"][0])),
        lambda r: r["tape"]["steps"][0].update(bar=99),
        lambda r: r["tape"]["steps"][0].update(stage={"fill": 0}),
        lambda r: r["tape"]["steps"][0]["commands"].append(
            {"entry": {"id": "x" * 65, "direction": "long"}}
        ),
        lambda r: r["declared"].update(title="x"),
        lambda r: r["protections"].append({"bar": 0, "id": "long", "stop": -1}),
    ],
    ids=[
        "fill-price",
        "missing-fill",
        "extra-fill",
        "bar-out-of-range",
        "fill-stage",
        "long-id",
        "unknown-property",
        "bad-level",
    ],
)
def test_forged_records_are_refused(forge: Any) -> None:
    """Any record the host's replay does not reproduce is refused."""
    record = _record()
    forge(record)
    with pytest.raises(errors.ValidationFailedError):
        _verify(record)


def test_missing_and_malformed_records_are_refused() -> None:
    """A strategy result without a record cannot be trusted."""
    records: tuple[object, ...] = (None, [], {"tape": {"steps": "x"}})
    for record in records:
        with pytest.raises(errors.ValidationFailedError):
            _verify(record)


def test_other_roles_pass_through() -> None:
    """Indicators keep their output; reconcile only touches strategies."""
    request = models.ScriptRun(
        instrument_id="mock:perp:BTCUSD", tf=timeframes.Timeframe.H1
    )
    indicator = _result().model_copy(update={"kind": "indicator"})
    assert (
        accounting.reconcile(
            indicator, None, BARS, request, settings={}, inputs={}
        )
        is indicator
    )


def test_run_settings_take_the_instruments_terms() -> None:
    """Tick size and lot size come from the instrument, costs from the run."""
    request = models.ScriptRun(
        instrument_id="mock:perp:BTCUSD",
        tf=timeframes.Timeframe.H1,
        commission_bps=5,
        strategy_properties={"pyramiding": 2},
    )
    settings = accounting.run_settings(
        {"tick_size": "0.5", "lot_size": "0.001"}, request
    )
    assert settings["mintick"] == 0.5
    assert settings["min_qty"] == 0.001
    assert settings["commission_bps"] == 5
    assert settings["strategy_properties"] == {"pyramiding": 2}
    assert "currency_rates" not in settings


def test_run_settings_carry_the_currency_feed() -> None:
    """The run's rate feed reaches the strategy settings verbatim."""
    request = models.ScriptRun(
        instrument_id="mock:perp:BTCUSD",
        tf=timeframes.Timeframe.H1,
        currency_rates=[(0, 1.1), (HOUR, 1.2)],
    )
    settings = accounting.run_settings(
        {"tick_size": "0.5", "lot_size": "0.001"}, request
    )
    assert settings["currency_rates"] == [[0, 1.1], [HOUR, 1.2]]


def test_currency_rates_convert_the_runs_account() -> None:
    """A converted run replays along the feed; the fills stay price-based."""
    rates = [[0, 1.1], [4 * HOUR, 1.2]]
    settings = {
        **SETTINGS,
        "strategy_properties": {"currency": "EUR"},
        "currency_rates": rates,
    }
    record = worker.run_class(
        Cross,
        {
            "kind": "strategy",
            "bars": BARS,
            "timeframe": "1h",
            "inputs": {},
            "strategy_settings": settings,
        },
    )["backtest"]
    outcome = accounting.verify(
        record,
        settings=settings,
        bars=BARS,
        timeframe="1h",
        symbol="mock:perp:BTCUSD",
        inputs={"length": 5, "source": "close"},
    )
    trades = outcome["summary"]["trades"]
    # The close fills on bar 5 at the 1.2 rate: (105 - 102) * 2 * 1.2.
    assert trades[0]["pnl"] == pytest.approx(7.2)
    plain = _verify(_record())
    assert plain["summary"]["trades"][0]["pnl"] == pytest.approx(6.0)
    converted_fills = [
        (fill["side"], fill["price"]) for fill in outcome["summary"]["fills"]
    ]
    plain_fills = [
        (fill["side"], fill["price"]) for fill in plain["summary"]["fills"]
    ]
    assert converted_fills == plain_fills


def test_input_text_is_compact_json() -> None:
    """Strings stay; other values become compact JSON."""
    assert accounting.input_text("ema") == "ema"
    assert accounting.input_text(True) == "true"
    assert accounting.input_text([1, 2]) == "[1,2]"
