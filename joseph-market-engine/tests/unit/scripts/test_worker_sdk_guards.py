# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Bounds and guards of the script SDK context and strategy order API."""

from __future__ import annotations

import json
import math
from typing import Any

import pytest

import joseph_script
from joseph.scripts import worker

START = 1_767_225_600_000
"""2026-01-01 00:00 UTC."""

HOUR = 3_600_000
"""One hour in milliseconds."""

EFFECTS = {"entry": 0, "exit": 1, "reversal": 2}
"""Maps the fill effects to the plotted numbers."""


def _bars(count: int) -> list[dict[str, Any]]:
    """Builds closed hourly bars with rising closes.

    Args:
        count: Number of bars.

    Returns:
        Bar dictionaries, oldest first, each closed with an end time.
    """
    return [
        {
            "time_ms": START + index * HOUR,
            "end_ms": START + (index + 1) * HOUR,
            "is_final": True,
            "open": 100.0 + index,
            "high": 101.0 + index,
            "low": 99.0 + index,
            "close": 100.0 + index,
            "volume": 10.0,
        }
        for index in range(count)
    ]


def _context(bars: list[dict[str, Any]], **fields: Any) -> worker.Context:
    """Builds an indicator context advanced over every bar.

    Args:
        bars: Closed bars shown to the context in order.
        **fields: Bundle fields overriding the indicator defaults.

    Returns:
        A context whose current bar is the last one.
    """
    bundle: dict[str, Any] = {
        "kind": "indicator",
        "bars": bars,
        "timeframe": "1h",
        "instrument_id": "test:spot:AAA",
    }
    bundle.update(fields)
    context = worker.Context(bundle)
    for bar in bars:
        context.advance(bar)
    return context


def _series_bars() -> list[dict[str, Any]]:
    """Builds bars carrying an optional provider field.

    Returns:
        Three bars; the middle one lacks ``quote_turnover``.
    """
    bars = _bars(3)
    bars[0]["quote_turnover"] = 1000.0
    bars[2]["quote_turnover"] = 3000.0
    return bars


def _strategy_bundle(bars: list[dict[str, Any]]) -> dict[str, Any]:
    """Builds the host bundle of a strategy run.

    Args:
        bars: Closed bars of the run.

    Returns:
        A validated strategy bundle with default settings.
    """
    return {
        "kind": "strategy",
        "bars": bars,
        "timeframe": "1h",
        "inputs": {},
        "instrument_id": "test:spot:AAA",
        "strategy_settings": {"mintick": 0.01, "min_qty": 0.0},
    }


class FillMapper(joseph_script.Strategy):
    """Plots the effect code of the newest fill it has seen.

    Attributes:
        ID: Catalog id.
    """

    ID = "fill-mapper"

    def on_bar(self, ctx: worker.Context) -> None:
        """Enters long, then reverses short, plotting the newest effect.

        Args:
            ctx: Script context.
        """
        if ctx.bar_index == 0:
            ctx.strategy.entry("L", "long", 1)
        elif ctx.bar_index == 1:
            ctx.strategy.entry("S", "short", 1)
        codes = [EFFECTS[fill["effect"]] for fill in ctx.fills]
        ctx.plot("effect", codes[-1] if codes else None)
        ctx.plot("has_pending", 1.0 if ctx.pending else 0.0)
        ctx.plot("equity_positive", 1.0 if ctx.equity > 0 else 0.0)
        ctx.plot("cash_defined", 1.0 if ctx.cash is not None else 0.0)
        ctx.plot("closed_trades", float(len(ctx.strategy.closed_trades)))


def test_strategy_reversal_fills_mark_the_reversal_effect() -> None:
    """A reversing entry maps to the reversal fill effect."""
    result = worker.run_class(FillMapper, _strategy_bundle(_bars(3)))
    plots = {plot["name"]: plot["points"] for plot in result["plots"]}
    effects = [point["value"] for point in plots["effect"]]
    assert effects[-1] == 2
    assert 0 in effects


class FakeSession:
    """Records broker commands and answers the readers with fixed values.

    Attributes:
        sent: JSON command texts passed to ``send``.
        net_profit: Net profit of the closed trades.
        commission_paid: Commission paid so far.
        trades: Closed trade records.
        lots: Open trade records.
        pending: Waiting order records.
    """

    def __init__(self) -> None:
        """Initializes the fake with empty records and zero profit."""
        self.sent: list[str] = []
        self.net_profit = 5.5
        self.commission_paid = 1.25
        self.trades = [{"id": "T1"}]
        self.lots: list[dict[str, Any]] = []
        self.pending: list[dict[str, Any]] = []

    def send(self, text: str) -> None:
        """Records one command text.

        Args:
            text: JSON command text from the SDK.
        """
        self.sent.append(text)

    def read(self, name: str) -> str:
        """Returns the JSON records of one reader.

        Args:
            name: Reader name: ``lots``, ``trades`` or ``pending``.

        Returns:
            JSON text of the named records.
        """
        records = {
            "lots": self.lots,
            "trades": self.trades,
            "pending": self.pending,
        }[name]
        return json.dumps(records)


def _command_kinds(session: FakeSession) -> list[str]:
    """Lists the command names the fake session received, in order.

    Args:
        session: The fake broker session.

    Returns:
        One name per sent command; bare strings stay strings.
    """
    kinds = []
    for text in session.sent:
        command: Any = json.loads(text)
        kinds.append(
            next(iter(command)) if isinstance(command, dict) else command
        )
    return kinds


def test_input_enforces_bounds_and_options() -> None:
    """Input values honour their declared minimum, maximum and options."""
    context = _context(_bars(1), inputs={"n": 5, "mode": "fast"})
    assert context.input("n") == 5
    assert context.input("mode") == "fast"
    assert context.input("missing", 7) == 7
    with pytest.raises(ValueError, match="below its minimum"):
        context.input("n", minimum=10)
    with pytest.raises(ValueError, match="above its maximum"):
        context.input("n", maximum=4)
    with pytest.raises(ValueError, match="not an accepted option"):
        context.input("mode", options=["slow"])


def test_series_helpers_reject_unknown_fields() -> None:
    """Series readers take OHLCV fields only and keep absent values None."""
    context = _context(_series_bars())
    assert context.series() == [100.0, 101.0, 102.0]
    assert context.series("volume") == [10.0, 10.0, 10.0]
    assert context.optional_series("quote_turnover") == [1000.0, None, 3000.0]
    with pytest.raises(ValueError, match="unknown OHLCV field"):
        context.series("turnover")
    with pytest.raises(ValueError, match="unknown optional bar field"):
        context.optional_series("close")


def test_sma_bounds_its_length_and_field() -> None:
    """The moving average validates length and field and honours the window."""
    context = _context(_bars(3))
    assert context.sma() is None
    assert context.sma(length=2) == pytest.approx(101.5)
    assert context.sma(length=1) == pytest.approx(102.0)
    with pytest.raises(ValueError, match="between 1 and 2000"):
        context.sma(length=0)
    with pytest.raises(ValueError, match="unknown OHLCV field"):
        context.sma("turnover")


def test_request_reads_declared_series_only() -> None:
    """Cross-series requests need a declared alias and an OHLCV field."""
    bars = _bars(2)
    extra = {
        "OTHER": [
            {"time_ms": START, "end_ms": START + HOUR, "close": 1.0},
            {"time_ms": START + HOUR, "end_ms": START + 2 * HOUR, "close": 2.0},
        ]
    }
    context = _context(bars, extra_series=extra)
    assert context.request("OTHER") == [1.0, 2.0]
    assert context.request("OTHER", "close", intrabars=True) == [2.0]
    with pytest.raises(ValueError, match="declare the requested series"):
        context.request("NOPE")
    with pytest.raises(ValueError, match="declare the requested series"):
        context.request("OTHER", "turnover")


def test_intrabars_and_closed_bar_advance_their_cursors() -> None:
    """Intrabar and closed-bar readers cursor forward and reject bad aliases."""
    bars = _bars(2)
    extra = {
        "LOWER": [
            {"time_ms": START, "end_ms": START + 60_000, "close": 1.0},
            {
                "time_ms": START + 60_000,
                "end_ms": START + 2 * 60_000,
                "close": 2.0,
            },
            {
                "time_ms": START + HOUR,
                "end_ms": START + HOUR + 60_000,
                "close": 3.0,
            },
        ]
    }
    context = _context(bars, extra_series=extra)
    assert [bar["close"] for bar in context.intrabars("LOWER")] == [3.0]
    assert [bar["close"] for bar in context.intrabars("LOWER")] == [3.0]
    context.advance(
        {
            "time_ms": START + 2 * HOUR,
            "end_ms": START + 3 * HOUR,
            "is_final": True,
            "open": 103.0,
            "high": 104.0,
            "low": 102.0,
            "close": 103.0,
            "volume": 10.0,
        }
    )
    assert context.intrabars("LOWER") == []
    assert context.closed_bar("LOWER") == {
        "time_ms": START + HOUR,
        "end_ms": START + HOUR + 60_000,
        "close": 3.0,
    }
    with pytest.raises(ValueError, match="declare the requested series"):
        context.intrabars("NOPE")
    with pytest.raises(ValueError, match="declare the requested series"):
        context.closed_bar("NOPE")


def test_plot_guards_names_finiteness_and_style() -> None:
    """Plots refuse bad names, values, counts and styling."""
    context = _context(_bars(1))
    context.plot("A", 1.0)
    context.plot("A", 2.0)
    assert context.plots["A"] == [
        {"time_ms": START, "value": 2.0, "color": "#5cb8e6"}
    ]
    with pytest.raises(ValueError, match="at most sixty-four series"):
        context.plot("x" * 65, 1.0)
    with pytest.raises(ValueError, match="finite and bounded"):
        context.plot("B", math.inf)
    with pytest.raises(ValueError, match="invalid plot style"):
        context.plot("B", 1.0, style="dot")
    with pytest.raises(ValueError, match="invalid plot style"):
        context.plot("B", 1.0, width=0)
    with pytest.raises(ValueError, match="invalid plot style"):
        context.plot("B", 1.0, offset=501)
    with pytest.raises(ValueError, match="invalid plot style"):
        context.plot("B", 1.0, display="side")
    for index in range(62):
        context.plot(f"S{index}", 1.0)
    with pytest.raises(ValueError, match="at most sixty-four series"):
        context.plot("overflow", 1.0)


def test_alert_guards_role_text_and_severity() -> None:
    """Alerts validate role, text, name and severity, replacing per bar."""
    wrong_role = worker.Context({"kind": "widget", "bars": [], "timeframe": ""})
    wrong_role.advance(_bars(1)[0])
    with pytest.raises(ValueError, match="invalid alert"):
        wrong_role.alert("hi")
    context = _context(_bars(1))
    with pytest.raises(ValueError, match="invalid alert"):
        context.alert("")
    with pytest.raises(ValueError, match="invalid alert"):
        context.alert("x" * 501)
    with pytest.raises(ValueError, match="invalid alert"):
        context.alert("hi", name="")
    with pytest.raises(ValueError, match="invalid alert"):
        context.alert("hi", severity="PANIC")
    context.alert("first", name="cond", severity="WARNING")
    context.alert("second", name="cond", severity="CRITICAL")
    assert context.alerts == [
        {
            "name": "cond",
            "message": "second",
            "time_ms": START,
            "severity": "CRITICAL",
        }
    ]
    provisional = _context(
        [
            {
                "time_ms": START,
                "open": 1.0,
                "high": 1.0,
                "low": 1.0,
                "close": 1.0,
                "volume": 1.0,
                "is_final": False,
            }
        ]
    )
    provisional.alert("dropped")
    assert provisional.alerts == []


def test_visual_guards_categories_ids_and_limits() -> None:
    """Visuals validate their category, identifiers, sizes and counts."""
    context = _context(_bars(1))
    with pytest.raises(ValueError, match="unknown visual category"):
        context.visual("triangle")
    with pytest.raises(ValueError, match="id or object size limit"):
        context.visual("label", id="x" * 101)
    with pytest.raises(ValueError, match="id or object size limit"):
        context.visual("label", id="big", text="x" * 9000)
    context.polyline([[START, 1.0], [START + HOUR, 2.0]])
    with pytest.raises(ValueError, match="two through sixty-four"):
        context.polyline([[START, 1.0]])
    with pytest.raises(ValueError, match="two existing line objects"):
        context.linefill("missing", "also-missing")
    context.visual("line", id="ln1")
    context.visual("line", id="ln2")
    assert context.linefill("ln1", "ln2").startswith("linefill:")
    with pytest.raises(ValueError, match="tables support"):
        context.table("t", [[1] * 17])
    with pytest.raises(ValueError, match="tables support"):
        context.table("t", [["x"]] * 21)
    assert context.bgcolor("#123456") == f"bg:{START}"
    for index in range(496):
        context.visual("label", id=f"lbl{index}", text=str(index))
    with pytest.raises(ValueError, match="visual object limit"):
        context.visual("label", id="one-too-many", text="x")
    context.delete("lbl0")
    assert "lbl0" not in context.visuals


def test_when_false_skips_every_order_call() -> None:
    """A ``when=False`` call sends no broker command."""
    session = FakeSession()
    orders = worker.StrategyOrders(session)
    orders.entry("E", "long", 1, when=False)
    orders.order("A", "long", 1, when=False)
    orders.exit("X", "A", when=False)
    orders.close("A", when=False)
    orders.close_all(when=False)
    assert session.sent == []
    orders.entry("E", "long", 1)
    orders.order("A", "long", 1)
    orders.exit("X", "A")
    orders.close("A")
    orders.close_all()
    orders.cancel("A")
    orders.cancel_all()
    assert _command_kinds(session) == [
        "entry",
        "order",
        "exit",
        "close",
        "close_all",
        "cancel",
        "cancel_all",
    ]


def test_send_refuses_non_finite_numbers() -> None:
    """A command carrying a non-finite number fails before the session."""
    orders = worker.StrategyOrders(FakeSession())
    with pytest.raises(ValueError, match="finite numbers"):
        orders.send({"probe": math.nan})


def test_risk_rules_send_their_tagged_limits() -> None:
    """Risk rules convert money and percent limits into tagged commands."""
    session = FakeSession()
    orders = worker.StrategyOrders(session)
    orders.risk.allow_entry_in("long")
    orders.risk.max_drawdown(100.0, percent=True)
    orders.risk.max_intraday_loss(50)
    orders.risk.max_cons_loss_days(3)
    orders.risk.max_intraday_filled_orders(10)
    orders.risk.max_position_size(5)
    rules = [json.loads(text)["risk"] for text in session.sent]
    assert rules == [
        {"allow_entry_in": {"direction": "long"}},
        {"max_drawdown": {"limit": {"value": 100.0, "percent": True}}},
        {"max_intraday_loss": {"limit": {"value": 50.0, "percent": False}}},
        {"max_cons_loss_days": {"count": 3}},
        {"max_intraday_filled_orders": {"count": 10}},
        {"max_position_size": {"contracts": 5.0}},
    ]


def test_numeric_rules_refuse_bools_and_bad_directions() -> None:
    """Boolean numbers and unknown directions fail the argument guards."""
    orders = worker.StrategyOrders(FakeSession())
    with pytest.raises(ValueError, match="must be a number"):
        orders.risk.max_drawdown(True)
    with pytest.raises(ValueError, match="direction"):
        orders.risk.allow_entry_in("sideways")


def test_strategy_readers_mirror_the_session() -> None:
    """The order readers reflect the broker session's records."""
    orders = worker.StrategyOrders(FakeSession())
    assert orders.net_profit == 5.5
    assert orders.commission_paid == 1.25
    assert orders.closed_trades == [{"id": "T1"}]
    assert orders.open_trades == []
    assert orders.pending_orders == []


def test_indicator_account_readers_stay_flat() -> None:
    """An indicator context reports the starting equity and empty orders."""
    context = _context(_bars(2), initial_equity=5000)
    assert context.equity == 5000
    assert context.cash == 5000
    assert context.pending == []
    assert context.fills == []
    before = _context([])
    assert before.cash == before.equity


def test_strategy_account_readers_mark_the_broker() -> None:
    """A strategy reads the broker's equity, cash, orders and fills."""
    result = worker.run_class(FillMapper, _strategy_bundle(_bars(2)))
    plots = {plot["name"]: plot["points"] for plot in result["plots"]}
    assert plots["equity_positive"][0]["value"] == 1.0
    assert plots["cash_defined"][0]["value"] == 1.0
    assert result["backtest"]["fills"]
