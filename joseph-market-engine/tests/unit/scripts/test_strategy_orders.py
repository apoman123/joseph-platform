# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Every order type of the Python SDK on the broker emulator."""

from __future__ import annotations

import math
from collections.abc import Callable
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any
from typing import ClassVar
from typing import TypeAlias

import pytest

import joseph_script
from joseph.scripts import accounting
from joseph.scripts import worker

START = 1_767_225_600_000
"""2026-01-01 00:00 UTC."""

HOUR = 3_600_000
"""One hour in milliseconds."""

FLAT = (100.0, 101.0, 99.0, 100.0)
"""A quiet bar."""


def _bars(*ohlc: tuple[float, float, float, float]) -> list[dict[str, Any]]:
    """Builds hourly bars.

    Args:
        *ohlc: Open, high, low and close of each bar.

    Returns:
        Bar dictionaries, oldest first.
    """
    return [
        {
            "time_ms": START + index * HOUR,
            "open": o,
            "high": h,
            "low": low,
            "close": c,
            "volume": 10.0,
        }
        for index, (o, h, low, c) in enumerate(ohlc)
    ]


Script: TypeAlias = Callable[[Any], object]
"""A strategy body: receives the context on each bar."""


def _strategy(
    body: Script,
    properties: Mapping[str, Any] | None = None,
    alert_message: str | None = None,
) -> type:
    """Builds a strategy class around a body.

    Args:
        body: Called with the context on every bar.
        properties: Declared ``PROPERTIES``.
        alert_message: Declared ``ALERT_MESSAGE`` template.

    Returns:
        The strategy class.
    """

    class Probe(joseph_script.Strategy):
        """Runs the test body.

        Attributes:
            PROPERTIES: The declared properties.
            ALERT_MESSAGE: The declared alert-message template.
        """

        ID = "probe"
        PROPERTIES: ClassVar[dict[str, Any]] = dict(properties or {})
        ALERT_MESSAGE: ClassVar[str | None] = alert_message

        def on_bar(self, ctx: Any) -> None:
            """Runs the body.

            Args:
                ctx: Script context.
            """
            body(ctx)

    return Probe


def _run(
    body: Script,
    bars: list[dict[str, Any]],
    *,
    properties: Mapping[str, Any] | None = None,
    overrides: Mapping[str, Any] | None = None,
    mintick: float = 0.01,
    rates: Sequence[tuple[int, float]] | None = None,
    alert_message: str | None = None,
) -> dict[str, Any]:
    """Runs a strategy body in the worker and verifies it as the host does.

    Args:
        body: Strategy body.
        bars: Chart bars.
        properties: Declared ``PROPERTIES``.
        overrides: The run's ``strategy_properties``.
        mintick: Instrument tick size.
        rates: Account currency rate feed: ``(time_ms, rate)`` pairs of the
            pair's previous daily closes, as the host's ``currency_rates``.
        alert_message: Declared ``ALERT_MESSAGE`` template.

    Returns:
        The host's outcome: ``strategy`` and ``summary``, plus the run's
        ``alerts``.
    """
    settings: dict[str, Any] = {
        "strategy_properties": dict(overrides) if overrides else None,
        "mintick": mintick,
        "min_qty": 0.0,
    }
    if rates is not None:
        settings["currency_rates"] = [list(pair) for pair in rates]
    bundle = {
        "kind": "strategy",
        "bars": bars,
        "timeframe": "1h",
        "inputs": {},
        "instrument_id": "test:spot:AAA",
        "strategy_settings": settings,
    }
    raw = worker.run_class(_strategy(body, properties, alert_message), bundle)
    assert raw["fills"] == [] and raw["metrics"] == {}
    outcome = accounting.verify(
        raw["backtest"],
        settings=settings,
        bars=bars,
        timeframe="1h",
        symbol="test:spot:AAA",
        inputs={},
    )
    outcome["alerts"] = raw["alerts"]
    return outcome


def _fills(outcome: Mapping[str, Any]) -> list[tuple[int, float, float]]:
    """Lists the broker fills as bar, price and signed quantity.

    Args:
        outcome: Host outcome.

    Returns:
        One tuple per fill.
    """
    return [
        (fill["bar"], fill["price"], fill["qty"])
        for fill in outcome["strategy"]["fills"]
    ]


def _alert_messages(outcome: Mapping[str, Any]) -> list[str]:
    """Lists the run's alert messages in order.

    Args:
        outcome: Host outcome.

    Returns:
        One message per alert.
    """
    return [alert["message"] for alert in outcome["alerts"]]


def _on(index: int, action: Script) -> Script:
    """Returns a body that runs ``action`` on bar ``index`` only.

    Args:
        index: Bar index.
        action: What to do there.

    Returns:
        The body.
    """

    def body(ctx: Any) -> None:
        """Runs the action on its bar.

        Args:
            ctx: Script context.
        """
        if ctx.bar_index == index:
            action(ctx)

    return body


def _enter_then_close(ctx: Any) -> None:
    """Enters long on the first bar and closes on the second.

    Args:
        ctx: Script context.
    """
    if ctx.bar_index == 0:
        ctx.strategy.entry("L", "long", 2)
    elif ctx.bar_index == 1:
        ctx.strategy.close("L")


def _limit_stop_entries(ctx: Any) -> None:
    """Places the three entry types on the first bar.

    Args:
        ctx: Script context.
    """
    if ctx.bar_index == 0:
        orders = ctx.strategy
        orders.entry("Lim", "long", 1, limit=97.5)
        orders.order("Stp", "long", 1, stop=105.0)
        orders.order("SL", "long", 1, stop=104.0, limit=103.5)


def _oca_group(kind: str) -> Script:
    """Places two stop entries in one OCA group.

    Args:
        kind: OCA type.

    Returns:
        The body.
    """

    def body(ctx: Any) -> None:
        """Places the group on the first bar.

        Args:
            ctx: Script context.
        """
        if ctx.bar_index == 0:
            ctx.strategy.order(
                "Up", "long", 2, stop=102, oca_name="g", oca_type=kind
            )
            ctx.strategy.order(
                "Down", "short", 2, stop=98.5, oca_name="g", oca_type=kind
            )

    return body


def _pyramid_then_close(ctx: Any) -> None:
    """Enters three times, then closes the second entry.

    Args:
        ctx: Script context.
    """
    if ctx.bar_index in {0, 1, 2}:
        ctx.strategy.entry(f"E{ctx.bar_index}", "long", 1)
    if ctx.bar_index == 4:
        ctx.strategy.close("E1")


def _cancel_then_close_all(ctx: Any) -> None:
    """Enters, places limits, cancels them and closes everything.

    Args:
        ctx: Script context.
    """
    orders = ctx.strategy
    if ctx.bar_index == 0:
        orders.entry("L", "long", 1)
        orders.order("A", "long", 1, limit=50)
        orders.order("B", "long", 1, limit=50)
        orders.cancel("A")
        assert [o["id"] for o in orders.pending_orders] == ["L", "B"]
    if ctx.bar_index == 1:
        orders.cancel_all()
        assert orders.pending_orders == []
        orders.close_all(comment="flat")


def _risk_rules(ctx: Any) -> None:
    """Sets the rules, enters long, then tries to go short.

    Args:
        ctx: Script context.
    """
    if ctx.bar_index == 0:
        ctx.strategy.risk.max_position_size(3)
        ctx.strategy.risk.allow_entry_in("long")
        ctx.strategy.entry("L", "long", 5)
    if ctx.bar_index == 1:
        ctx.strategy.entry("S", "short", 5)


def test_market_entries_fill_at_the_next_open() -> None:
    """A market entry placed on a close fills at the next bar's open."""
    bars = _bars(FLAT, (102, 103, 101, 102), FLAT)
    outcome = _run(_on(0, lambda ctx: ctx.strategy.entry("L", "long", 2)), bars)
    assert _fills(outcome) == [(1, 102.0, 2.0)]
    assert outcome["summary"]["position_size"] == 2.0


def test_limit_stop_and_stop_limit_entries() -> None:
    """Limits fill at their price, stops at theirs, stop-limits after both."""
    bars = _bars(
        FLAT,
        (100, 101, 97, 98),
        (98, 106, 98, 105),
        (105, 105.5, 103, 104),
        FLAT,
    )

    outcome = _run(_limit_stop_entries, bars, properties={"pyramiding": 3})
    by_id = {
        fill["id"]: (fill["bar"], fill["price"])
        for fill in outcome["strategy"]["fills"]
    }
    assert by_id["Lim"] == (1, 97.5)
    assert by_id["Stp"] == (2, 105.0)
    assert by_id["SL"] == (3, 103.5)


def test_exit_brackets_with_ticks_and_a_trailing_stop() -> None:
    """Profit and loss in ticks close at their levels; a trail follows."""
    bars = _bars(FLAT, (100, 101, 99, 100), (100, 106, 99.5, 105), FLAT)
    target = _run(
        _on(
            0,
            lambda ctx: (
                ctx.strategy.entry("L", "long", 1),
                ctx.strategy.exit("X", "L", profit=5, loss=5),
            ),
        ),
        bars,
        mintick=1.0,
    )
    assert _fills(target)[-1] == (2, 105.0, -1.0)
    assert target["strategy"]["fills"][-1]["leg"] == "target"
    falling = _bars(FLAT, (100, 104, 99, 103), (103, 103, 96, 97), FLAT)
    trail = _run(
        _on(
            0,
            lambda ctx: (
                ctx.strategy.entry("L", "long", 1),
                ctx.strategy.exit("T", "L", trail_points=2, trail_offset=1),
            ),
        ),
        falling,
        mintick=1.0,
    )
    exit_fill = trail["strategy"]["fills"][-1]
    assert exit_fill["leg"] == "trail"
    assert exit_fill["price"] == 103.0


def test_oca_groups_cancel_and_reduce() -> None:
    """A filled order cancels or shrinks the rest of its group."""
    bars = _bars(FLAT, (100, 103, 99, 102), (102, 104, 98, 99), FLAT)

    cancelled = _run(_oca_group("cancel"), bars)
    assert [fill["id"] for fill in cancelled["strategy"]["fills"]] == ["Up"]
    reduced = _run(_oca_group("reduce"), bars)
    assert [fill["id"] for fill in reduced["strategy"]["fills"]] == ["Up"]
    assert reduced["strategy"]["pending"] == []


def test_pyramiding_and_named_entries_close_fifo() -> None:
    """Pyramiding caps same-way entries; close names an entry, FIFO."""
    bars = _bars(FLAT, FLAT, FLAT, FLAT, FLAT, FLAT)

    outcome = _run(_pyramid_then_close, bars, properties={"pyramiding": 2})
    trades = outcome["strategy"]["report"]["trades"]
    assert [trade["entry_id"] for trade in trades] == ["E0", "E1"]
    closed = [trade for trade in trades if not trade["open"]]
    assert [trade["entry_id"] for trade in closed] == ["E0"]


def test_close_all_cancel_and_cancel_all() -> None:
    """close_all flattens; cancel and cancel_all withdraw waiting orders."""
    bars = _bars(FLAT, FLAT, FLAT, FLAT)

    outcome = _run(_cancel_then_close_all, bars)
    assert [fill["comment"] for fill in outcome["strategy"]["fills"]] == [
        "L",
        "flat",
    ]
    assert outcome["summary"]["position_size"] == 0


def test_order_size_types_commission_and_slippage() -> None:
    """Default sizes come from the properties; costs follow their type."""
    bars = _bars(FLAT, (100, 101, 99, 100), FLAT)
    entry = _on(0, lambda ctx: ctx.strategy.entry("L", "long"))
    percent = _run(
        entry,
        bars,
        properties={
            "initial_capital": 1000,
            "default_qty_type": "percent_of_equity",
            "default_qty_value": 50,
        },
    )
    assert percent["strategy"]["fills"][0]["qty"] == pytest.approx(5.0)
    cash = _run(
        entry,
        bars,
        properties={
            "default_qty_type": "cash",
            "default_qty_value": 300,
            "commission_type": "cash_per_order",
            "commission_value": 2,
            "slippage": 3,
        },
    )
    fill = cash["strategy"]["fills"][0]
    assert fill["price"] == pytest.approx(100.03)
    assert fill["qty"] == pytest.approx(300 / 100)
    assert fill["commission"] == 2.0


def test_margin_calls_liquidate_a_leveraged_position() -> None:
    """With 20% margin a deep fall triggers a margin call."""
    bars = _bars(FLAT, FLAT, (100, 100, 40, 45), FLAT)
    outcome = _run(
        _on(0, lambda ctx: ctx.strategy.entry("L", "long", 400)),
        bars,
        properties={"initial_capital": 10000, "margin_long": 20},
    )
    ids = [fill["id"] for fill in outcome["strategy"]["fills"]]
    assert "Margin call" in ids
    assert outcome["strategy"]["report"]["margin_calls"] >= 1


def test_risk_rules_trim_and_redirect_entries() -> None:
    """max_position_size trims; allow_entry_in turns shorts into closes."""
    bars = _bars(FLAT, FLAT, FLAT, FLAT)

    outcome = _run(_risk_rules, bars)
    assert _fills(outcome)[0] == (1, 100.0, 3.0)
    assert outcome["summary"]["position_size"] == 0


def test_close_fills_and_the_fill_limits_assumption() -> None:
    """process_orders_on_close fills at the close; limits need extra ticks."""
    bars = _bars(FLAT, (100, 101, 98, 99), (99, 100, 97.99, 99), FLAT)
    on_close = _run(
        _on(0, lambda ctx: ctx.strategy.entry("L", "long", 1)),
        bars,
        properties={"process_orders_on_close": True},
    )
    assert _fills(on_close) == [(0, 100.0, 1.0)]
    limit = _on(0, lambda ctx: ctx.strategy.entry("L", "long", 1, limit=98))
    assumed = _run(
        limit,
        bars,
        properties={"backtest_fill_limits_assumption": 2},
        mintick=0.01,
    )
    assert _fills(assumed) == []
    plain = _run(limit, bars)
    assert _fills(plain) == [(1, 98.0, 1.0)]


def test_run_properties_override_the_declared_ones() -> None:
    """A run's strategy_properties replace the class's PROPERTIES."""
    bars = _bars(FLAT, FLAT, FLAT)
    entry = _on(0, lambda ctx: ctx.strategy.entry("L", "long"))
    declared = {"default_qty_type": "fixed", "default_qty_value": 2}
    outcome = _run(
        entry, bars, properties=declared, overrides={"default_qty_value": 7}
    )
    assert _fills(outcome) == [(1, 100.0, 7.0)]
    props = outcome["strategy"]["report"]["properties"]["props"]
    assert props["qty_value"] == 7


def test_currency_rates_convert_the_runs_account() -> None:
    """A converted run converts its account numbers; fills stay price-based."""
    bars = _bars(FLAT, (100, 101, 99, 100), (110, 111, 109, 110))
    rates = [(START, 1.1), (START + 2 * HOUR, 1.2)]
    converted = _run(
        _enter_then_close, bars, overrides={"currency": "EUR"}, rates=rates
    )
    plain = _run(_enter_then_close, bars)
    # The entry fills on bar 1 and the close on bar 2, both at the open:
    # the fills are prices, the same in every currency.
    assert (
        _fills(converted)
        == _fills(plain)
        == [(1, 100.0, 2.0), (2, 110.0, -2.0)]
    )
    # The close realizes on bar 2 at the 1.2 rate: (110 - 100) * 2 * 1.2.
    assert converted["summary"]["trades"][0]["pnl"] == pytest.approx(24.0)
    assert plain["summary"]["trades"][0]["pnl"] == pytest.approx(20.0)
    props = converted["strategy"]["report"]["properties"]["props"]
    assert props["currency"] == "EUR"


def test_a_converted_run_without_rates_stays_in_the_symbol_currency() -> None:
    """Without a feed the worker falls back to a rate of one."""
    bars = _bars(FLAT, (100, 101, 99, 100), (110, 111, 109, 110))
    outcome = _run(_enter_then_close, bars, overrides={"currency": "EUR"})
    assert outcome["summary"]["trades"][0]["pnl"] == pytest.approx(20.0)


def test_malformed_orders_are_refused() -> None:
    """Malformed orders raise before they reach the broker."""
    bars = _bars(FLAT, FLAT)
    for bad in (
        lambda ctx: ctx.strategy.entry("L", "up"),
        lambda ctx: ctx.strategy.entry("L", "long", math.nan),
        lambda ctx: ctx.strategy.entry("", "long"),
        lambda ctx: ctx.strategy.exit("X", qty_percent=150, profit=1),
        lambda ctx: ctx.strategy.entry("L", "long", oca_type="all"),
    ):
        with pytest.raises(ValueError):
            _run(_on(0, bad), bars)


def test_the_four_sdk_properties_run_and_verify() -> None:
    """A strategy may declare the properties the SDK engine accepts."""
    bars = _bars(FLAT, FLAT, FLAT)
    outcome = _run(
        lambda ctx: None,
        bars,
        properties={
            "calc_on_order_fills": True,
            "calc_on_every_tick": True,
            "use_bar_magnifier": True,
            "currency": "EUR",
        },
    )
    props = outcome["strategy"]["report"]["properties"]["props"]
    assert props["calc_on_order_fills"] is True
    assert props["calc_on_every_tick"] is True
    assert props["use_bar_magnifier"] is True


def test_readers_follow_the_broker() -> None:
    """Position, equity, trades and properties read the live broker."""
    bars = _bars(
        FLAT, (100, 101, 99, 100), (110, 111, 109, 110), (110, 111, 109, 110)
    )
    seen: dict[int, tuple[float, float | None, float, int]] = {}

    def body(ctx: Any) -> None:
        """Records the readers and trades once.

        Args:
            ctx: Script context.
        """
        orders = ctx.strategy
        seen[ctx.bar_index] = (
            orders.position_size,
            orders.position_avg_price,
            orders.equity,
            len(orders.open_trades),
        )
        if ctx.bar_index == 0:
            orders.entry("L", "long", 2)
        if ctx.bar_index == 2:
            assert orders.open_profit == pytest.approx(20.0)
            assert orders.initial_capital == 10000
            assert orders.default_qty(50) == 1
            assert orders.properties["initial_capital"] == 10000
            orders.close("L")

    outcome = _run(body, bars)
    assert seen[0] == (0.0, None, 10000.0, 0)
    assert seen[2] == (2.0, 100.0, 10020.0, 1)
    assert outcome["summary"]["trades"][0]["pnl"] == pytest.approx(20.0)


def test_aggregate_readers_follow_the_broker() -> None:
    """The Pine-named aggregates read the live broker's trade statistics."""
    bars = _bars(
        FLAT,
        (100, 101, 99, 100),
        (110, 111, 109, 110),
        (110, 111, 109, 110),
        FLAT,
    )
    seen: dict[int, dict[str, Any]] = {}

    def body(ctx: Any) -> None:
        """Trades one winning round trip and records the aggregates.

        Args:
            ctx: Script context.
        """
        orders = ctx.strategy
        if ctx.bar_index == 0:
            orders.entry("L", "long", 2)
        if ctx.bar_index == 2:
            orders.close("L")
        if ctx.bar_index == 3:
            seen[3] = {
                "win": orders.win_trades,
                "loss": orders.loss_trades,
                "even": orders.even_trades,
                "gross_profit": orders.gross_profit,
                "gross_profit_percent": orders.gross_profit_percent,
                "gross_loss": orders.gross_loss,
                "gross_loss_percent": orders.gross_loss_percent,
                "avg_trade": orders.avg_trade,
                "avg_trade_percent": orders.avg_trade_percent,
                "avg_winning": orders.avg_winning_trade,
                "avg_winning_percent": orders.avg_winning_trade_percent,
                "avg_losing": orders.avg_losing_trade,
                "avg_losing_percent": orders.avg_losing_trade_percent,
                "currency": orders.account_currency,
                "entry_name": orders.position_entry_name,
                "held_all": orders.max_contracts_held_all,
                "held_long": orders.max_contracts_held_long,
                "held_short": orders.max_contracts_held_short,
                "runup": orders.max_runup,
                "runup_percent": orders.max_runup_percent,
                "drawdown": orders.max_drawdown,
                "drawdown_percent": orders.max_drawdown_percent,
                "liquidation": orders.margin_liquidation_price,
                "convert_account": orders.convert_to_account(100.0),
                "convert_symbol": orders.convert_to_symbol(100.0),
                "default_qty": orders.default_entry_qty(100.0),
            }

    outcome = _run(body, bars)
    after = seen[3]
    # The round trip bought 2 at 100 (bar 1's open) and closed at 110
    # (bar 3's open): one winning trade of 20, flat and unleveraged now.
    assert after["win"] == 1
    assert after["loss"] == 0
    assert after["even"] == 0
    assert after["gross_profit"] == pytest.approx(20.0)
    assert after["gross_profit_percent"] == pytest.approx(0.2)
    assert after["gross_loss"] == 0.0
    assert after["gross_loss_percent"] == 0.0
    assert after["avg_trade"] == pytest.approx(20.0)
    assert after["avg_trade_percent"] == pytest.approx(10.0)
    assert after["avg_winning"] == pytest.approx(20.0)
    assert after["avg_winning_percent"] == pytest.approx(10.0)
    assert after["avg_losing"] is None
    assert after["avg_losing_percent"] is None
    assert after["currency"] == ""
    assert after["entry_name"] == ""
    assert after["held_all"] == pytest.approx(2.0)
    assert after["held_long"] == pytest.approx(2.0)
    assert after["held_short"] == 0.0
    assert after["runup"] == pytest.approx(20.0)
    assert after["runup_percent"] == pytest.approx(0.2)
    assert after["drawdown"] == 0.0
    assert after["drawdown_percent"] == 0.0
    assert after["liquidation"] is None
    assert after["convert_account"] == pytest.approx(100.0)
    assert after["convert_symbol"] == pytest.approx(100.0)
    assert after["default_qty"] == pytest.approx(1.0)
    assert outcome["summary"]["trades"][0]["pnl"] == pytest.approx(20.0)


def test_aggregate_readers_split_wins_and_losses() -> None:
    """A losing trade counts in losstrades, grossloss and avg_losing_trade."""
    bars = _bars(FLAT, (100, 101, 99, 100), (90, 91, 89, 90), FLAT)
    seen: dict[str, Any] = {}

    def body(ctx: Any) -> None:
        """Buys at bar 1's open and closes at bar 2's open, at a loss.

        Args:
            ctx: Script context.
        """
        orders = ctx.strategy
        if ctx.bar_index == 0:
            orders.entry("L", "long", 2)
        if ctx.bar_index == 1:
            orders.close("L")
        if ctx.bar_index == 3:
            seen.update(
                {
                    "win": orders.win_trades,
                    "loss": orders.loss_trades,
                    "even": orders.even_trades,
                    "gross_profit": orders.gross_profit,
                    "gross_loss": orders.gross_loss,
                    "gross_loss_percent": orders.gross_loss_percent,
                    "avg_trade": orders.avg_trade,
                    "avg_winning": orders.avg_winning_trade,
                    "avg_losing": orders.avg_losing_trade,
                    "avg_losing_percent": orders.avg_losing_trade_percent,
                    "entry_name": orders.position_entry_name,
                }
            )

    _run(body, bars)
    # Bought 2 at 100 and closed at 90: one losing trade of -20.
    assert seen["win"] == 0
    assert seen["loss"] == 1
    assert seen["even"] == 0
    assert seen["gross_profit"] == 0.0
    assert seen["gross_loss"] == pytest.approx(20.0)
    assert seen["gross_loss_percent"] == pytest.approx(0.2)
    assert seen["avg_trade"] == pytest.approx(-20.0)
    assert seen["avg_winning"] is None
    assert seen["avg_losing"] == pytest.approx(-20.0)
    # The trade's profit over its 200 entry value: -10%.
    assert seen["avg_losing_percent"] == pytest.approx(-10.0)
    assert seen["entry_name"] == ""


def test_original_calls_keep_their_meaning() -> None:
    """entry/close: last call wins, levels follow the opening entry."""
    bars = _bars(FLAT, (100, 101, 99, 100), (101, 102, 100, 101), FLAT, FLAT)
    levels: dict[int, tuple[float | None, float | None, float]] = {}

    def body(ctx: Any) -> None:
        """Places and replaces original calls.

        Args:
            ctx: Script context.
        """
        levels[ctx.bar_index] = (
            ctx.position_stop,
            ctx.position_target,
            ctx.cash,
        )
        if ctx.bar_index == 0:
            ctx.entry("short", 1)
            ctx.entry("long", 2, stop=95, target=110, comment="go")
        if ctx.bar_index == 2:
            ctx.close("done")
            assert ctx.equity == pytest.approx(10002.0)

    outcome = _run(body, bars)
    assert _fills(outcome) == [(1, 100.0, 2.0), (3, 100.0, -2.0)]
    assert levels[1][:2] == (95.0, 110.0)
    assert levels[1][2] == pytest.approx(10000.0 - 2 * 100.0)
    assert levels[3][:2] == (None, None)
    assert [fill["effect"] for fill in outcome["summary"]["fills"]] == [
        "entry",
        "exit",
    ]


def test_only_strategies_get_the_order_api() -> None:
    """Indicators have no ctx.strategy."""
    context = worker.Context({"kind": "indicator", "bars": []})
    with pytest.raises(ValueError, match="only strategy"):
        _ = context.strategy
    assert context.position_size == 0.0
    assert context.fills == []


TEMPLATE = (
    "{{strategy.order.action}} {{strategy.order.contracts}} "
    "{{strategy.order.id}} msg={{strategy.order.alert_message}} "
    "pos={{strategy.position_size}} "
    "{{strategy.prev_market_position}}>{{strategy.market_position}} "
    "size={{strategy.market_position_size}} "
    "was={{strategy.prev_market_position_size}} "
    "@ {{strategy.order.price}} on {{ticker}} c={{strategy.order.comment}}"
)
"""TradingView's placeholder set minus the exchange name."""


def test_order_alerts_render_the_message_template() -> None:
    """Every fill raises one templated alert; a reversal is one order."""
    bars = _bars(*([FLAT] * 6))

    def body(ctx: Any) -> None:
        """Enters, reverses, flattens, then enters silently.

        Args:
            ctx: Script context.
        """
        if ctx.bar_index == 0:
            ctx.strategy.entry("L", "long", 2, alert_message="go long")
        if ctx.bar_index == 1:
            ctx.strategy.entry(
                "S", "short", 1, alert_message="go short", comment="rev"
            )
        if ctx.bar_index == 2:
            ctx.strategy.close_all(alert_message="flat")
        if ctx.bar_index == 3:
            ctx.strategy.entry("Q", "long", 1, disable_alert=True)

    outcome = _run(body, bars, alert_message=TEMPLATE)
    # The fills are unchanged by the alerts: long 2, the reversal's two
    # legs, the close, then the silent entry.
    assert _fills(outcome) == [
        (1, 100.0, 2.0),
        (2, 100.0, -2.0),
        (2, 100.0, -1.0),
        (3, 100.0, 1.0),
        (4, 100.0, 1.0),
    ]
    assert _alert_messages(outcome) == [
        "buy 2 L msg=go long pos=2 flat>long size=2 was=0 @ 100.00 on AAA c=L",
        "sell 3 S msg=go short pos=-1 long>short size=1 was=2 "
        "@ 100.00 on AAA c=rev",
        "buy 1 Close entry(s) order all msg=flat pos=0 short>flat size=0 "
        "was=1 @ 100.00 on AAA c=",
    ]
    for alert in outcome["alerts"]:
        assert alert["name"] == "order fill"
        assert alert["severity"] == "INFO"


def test_disable_alert_and_when_leave_the_fills_alone() -> None:
    """A disabled fill stays silent; ``when=False`` places no order."""
    bars = _bars(*([FLAT] * 4))

    def body(ctx: Any) -> None:
        """Enters silently and skips an entry, then flattens.

        Args:
            ctx: Script context.
        """
        if ctx.bar_index == 0:
            ctx.strategy.entry(
                "Q", "long", 1, disable_alert=True, alert_message="quiet"
            )
            ctx.strategy.entry("W", "long", 1, when=False)
        if ctx.bar_index == 1:
            ctx.strategy.close_all()

    outcome = _run(body, bars)
    # The skipped entry never fills; the disabled one does, silently.
    assert _fills(outcome) == [(1, 100.0, 1.0), (2, 100.0, -1.0)]
    # Without an ALERT_MESSAGE the default template renders.
    assert _alert_messages(outcome) == [
        "Order sell @ 1 filled on AAA. New strategy position is 0"
    ]


def test_exit_legs_raise_their_own_alerts() -> None:
    """Renders the order-fill alerts of the entry and the stop leg.

    The default template renders both fills; a leg's own alert
    message wins when one was set.
    """
    bars = _bars(FLAT, (100, 101, 99, 100), (100, 106, 99, 105), FLAT)

    def body(ctx: Any) -> None:
        """Enters with a profit/loss bracket on the first bar.

        Args:
            ctx: Script context.
        """
        if ctx.bar_index == 0:
            ctx.strategy.entry("L", "long")
            ctx.strategy.exit(
                "X",
                "L",
                profit=500,
                loss=500,
                alert_profit="took profit",
                alert_loss="stopped",
            )

    plain = _run(body, bars)
    assert _fills(plain)[-1] == (2, 105.0, -1.0)
    assert plain["strategy"]["fills"][-1]["leg"] == "target"
    # Without an ALERT_MESSAGE the default template renders both fills.
    assert _alert_messages(plain) == [
        "Order buy @ 1 filled on AAA. New strategy position is 1",
        "Order sell @ 1 filled on AAA. New strategy position is 0",
    ]

    def legged(ctx: Any) -> None:
        """Enters with a message and a bracket whose legs carry one.

        Args:
            ctx: Script context.
        """
        if ctx.bar_index == 0:
            ctx.strategy.entry("L", "long", alert_message="in")
            ctx.strategy.exit(
                "X",
                "L",
                profit=500,
                alert_profit="took profit",
                alert_loss="stopped",
            )

    own = _run(legged, bars, alert_message="{{strategy.order.alert_message}}")
    assert _alert_messages(own) == ["in", "took profit"]
