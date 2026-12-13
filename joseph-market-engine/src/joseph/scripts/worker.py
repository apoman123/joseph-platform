# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Container-only Python script SDK.

The application never imports user source through this module. Its image entry
point receives a bounded JSON bundle, runs it without host mounts or network,
and returns plots and, for strategies, the record of their orders. Strategies
trade on the platform's TradingView-style broker emulator (the
``joseph_backtest`` extension, the one Pine strategies use); the host replays
their orders and never trusts their fills. Indicators cannot submit orders.
"""

from __future__ import annotations

import base64
import builtins
import contextlib
import gzip
import importlib
import inspect
import io
import json
import math
import os
import pickle
import re
import signal
import struct
import sys
import types
from collections.abc import Callable
from collections.abc import Mapping
from typing import Any

import joseph_script

ALERT_LIMIT = 2000
"""Alert events kept per run; older events are dropped first."""

OPTIONAL_FIELDS = frozenset(
    {"quote_turnover", "trade_count", "taker_buy_volume"}
)
"""Optional numeric bar fields; absent values stay None, never zero."""


BACKTEST_MODULE = "joseph_backtest"
"""Import name of the broker emulator extension."""


def _backtest() -> Any:
    """Imports the broker emulator extension.

    Returns:
        The ``joseph_backtest`` module.

    Raises:
        RuntimeError: If the extension is not installed.
    """
    try:
        return importlib.import_module(BACKTEST_MODULE)
    except ImportError:
        raise RuntimeError(
            "strategies need the joseph_backtest extension (the Market"
            " engine's rust extra)"
        ) from None


def _command(name: str, args: Mapping[str, Any]) -> dict[str, Any]:
    """Builds one broker command, leaving out arguments that are None.

    Args:
        name: Command name, such as "entry".
        args: Its arguments.

    Returns:
        The externally tagged command mapping.
    """
    return {
        name: {key: value for key, value in args.items() if value is not None}
    }


def _float(value: float | None, name: str) -> float | None:
    """Converts an optional number argument to a float.

    Args:
        value: The argument.
        name: Its name, for the error.

    Returns:
        The float, or None.

    Raises:
        ValueError: If the value is not a finite number.
    """
    if value is None:
        return None
    if isinstance(value, bool):
        raise ValueError(f"{name} must be a number")
    number = float(value)
    if not math.isfinite(number):
        raise ValueError(f"{name} must be a finite number")
    return number


def _direction(direction: str, name: str = "direction") -> str:
    """Checks a trade direction.

    Args:
        direction: "long" or "short".
        name: Argument name, for the error.

    Returns:
        The direction.

    Raises:
        ValueError: If it is neither.
    """
    if direction not in {"long", "short"}:
        raise ValueError(f'{name} must be "long" or "short"')
    return direction


class RiskRules:
    """``ctx.strategy.risk``: the ``strategy.risk.*`` rules of a strategy.

    Each call sets one rule from the bar it runs on, as in Pine.
    """

    def __init__(self, orders: StrategyOrders) -> None:
        """Binds the rules to a strategy's order API.

        Args:
            orders: The strategy's ``ctx.strategy``.
        """
        self._orders = orders

    def _rule(self, rule: dict[str, Any]) -> None:
        """Sends one risk rule.

        Args:
            rule: The externally tagged rule.
        """
        self._orders.send({"risk": rule})

    def allow_entry_in(self, direction: str | None) -> None:
        """Allows entries one way only; entries the other way close instead.

        Args:
            direction: "long", "short", or None for both.
        """
        if direction is not None:
            _direction(direction)
        self._rule({"allow_entry_in": {"direction": direction}})

    def max_drawdown(self, value: float, percent: bool = False) -> None:
        """Stops trading for good after a drawdown from peak equity.

        Args:
            value: Loss limit in money, or percent when ``percent``.
            percent: Whether ``value`` is a percentage of peak equity.
        """
        limit = {"value": _float(value, "value"), "percent": bool(percent)}
        self._rule({"max_drawdown": {"limit": limit}})

    def max_intraday_loss(self, value: float, percent: bool = False) -> None:
        """Stops trading for the session after a loss from its peak equity.

        Args:
            value: Loss limit in money, or percent when ``percent``.
            percent: Whether ``value`` is a percentage of peak equity.
        """
        limit = {"value": _float(value, "value"), "percent": bool(percent)}
        self._rule({"max_intraday_loss": {"limit": limit}})

    def max_cons_loss_days(self, count: int) -> None:
        """Stops trading for good after losing days in a row.

        Args:
            count: Losing days.
        """
        self._rule({"max_cons_loss_days": {"count": int(count)}})

    def max_intraday_filled_orders(self, count: int) -> None:
        """Stops trading for the session after this many fills.

        Args:
            count: Fills per session.
        """
        self._rule({"max_intraday_filled_orders": {"count": int(count)}})

    def max_position_size(self, contracts: float) -> None:
        """Trims entries to keep the position at most this size.

        Args:
            contracts: Largest absolute position.
        """
        self._rule(
            {"max_position_size": {"contracts": _float(contracts, "contracts")}}
        )


class StrategyOrders:
    """``ctx.strategy``: the broker emulator's order API and readers.

    The calls and their arguments are Pine's ``strategy.*``, and the Rust
    SDK's ``ctx.strategy()``; orders fill as TradingView's broker emulator
    fills them. Readers reflect the bar being calculated: fills at this
    bar's open and along its path are in, orders placed now fill later.

    Attributes:
        risk: The ``strategy.risk.*`` rules.
    """

    def __init__(self, session: Any) -> None:
        """Wraps a broker session.

        Args:
            session: The run's ``joseph_backtest.Session``.
        """
        self._session = session
        self.risk = RiskRules(self)

    def send(self, command: dict[str, Any] | str) -> None:
        """Sends one broker command.

        Args:
            command: An externally tagged command, such as
                ``{"cancel": {"id": "L"}}`` or ``"cancel_all"``.

        Raises:
            ValueError: If the command is malformed or out of bounds.
        """
        try:
            text = json.dumps(command, allow_nan=False)
        except ValueError:
            raise ValueError("order arguments must be finite numbers") from None
        self._session.send(text)

    def _entry(self, kind: str, args: dict[str, Any]) -> None:
        """Sends an entry or order.

        Args:
            kind: "entry" or "order".
            args: The call's arguments: id, direction, qty, limit, stop,
                oca_name, oca_type, comment, alert_message and
                disable_alert.

        Raises:
            ValueError: For an unknown OCA type.
        """
        if args["oca_type"] not in {"none", "cancel", "reduce"}:
            raise ValueError('oca_type must be "none", "cancel" or "reduce"')
        self.send(
            _command(
                kind,
                {
                    "id": str(args["id"]),
                    "direction": _direction(args["direction"]),
                    "qty": _float(args["qty"], "qty"),
                    "limit": _float(args["limit"], "limit"),
                    "stop": _float(args["stop"], "stop"),
                    "oca_name": str(args["oca_name"]),
                    "oca_type": args["oca_type"],
                    "comment": str(args["comment"]),
                    "alert_message": str(args["alert_message"]),
                    "disable_alert": bool(args["disable_alert"]),
                },
            )
        )

    def entry(
        self,
        id: str,  # noqa: A002 - Pine's argument name.
        direction: str,
        qty: float | None = None,
        *,
        limit: float | None = None,
        stop: float | None = None,
        oca_name: str = "",
        oca_type: str = "none",
        comment: str = "",
        alert_message: str = "",
        disable_alert: bool = False,
        when: bool = True,
    ) -> None:
        """Enters a position (``strategy.entry``), reversing an opposite one.

        A market order without ``limit`` or ``stop``; a limit, stop or
        stop-limit order with them. Entries the same way follow
        ``pyramiding``.

        Args:
            id: Order id; an entry placed again with it replaces it.
            direction: "long" or "short".
            qty: Contracts, or None for the default order size.
            limit: Limit price.
            stop: Stop price.
            oca_name: One-cancels-all group.
            oca_type: "none", "cancel" or "reduce".
            comment: Fill comment; the id when empty.
            alert_message: The alert message the fills raise; the
                strategy's ``ALERT_MESSAGE`` template's
                ``{{strategy.order.alert_message}}`` placeholder renders
                it.
            disable_alert: The fills raise no alert.
            when: False skips the call entirely, as TradingView does.
        """
        if not when:
            return
        self._entry(
            "entry",
            {
                "id": id,
                "direction": direction,
                "qty": qty,
                "limit": limit,
                "stop": stop,
                "oca_name": oca_name,
                "oca_type": oca_type,
                "comment": comment,
                "alert_message": alert_message,
                "disable_alert": disable_alert,
            },
        )

    def order(
        self,
        id: str,  # noqa: A002 - Pine's argument name.
        direction: str,
        qty: float | None = None,
        *,
        limit: float | None = None,
        stop: float | None = None,
        oca_name: str = "",
        oca_type: str = "none",
        comment: str = "",
        alert_message: str = "",
        disable_alert: bool = False,
        when: bool = True,
    ) -> None:
        """Buys or sells (``strategy.order``), netting against the position.

        Args:
            id: Order id.
            direction: "long" (buy) or "short" (sell).
            qty: Contracts, or None for the default order size.
            limit: Limit price.
            stop: Stop price.
            oca_name: One-cancels-all group.
            oca_type: "none", "cancel" or "reduce".
            comment: Fill comment; the id when empty.
            alert_message: The alert message the fills raise.
            disable_alert: The fills raise no alert.
            when: False skips the call entirely, as TradingView does.
        """
        if not when:
            return
        self._entry(
            "order",
            {
                "id": id,
                "direction": direction,
                "qty": qty,
                "limit": limit,
                "stop": stop,
                "oca_name": oca_name,
                "oca_type": oca_type,
                "comment": comment,
                "alert_message": alert_message,
                "disable_alert": disable_alert,
            },
        )

    def exit(
        self,
        id: str,  # noqa: A002 - Pine's argument name.
        from_entry: str = "",
        *,
        qty: float | None = None,
        qty_percent: float | None = None,
        profit: float | None = None,
        limit: float | None = None,
        loss: float | None = None,
        stop: float | None = None,
        trail_price: float | None = None,
        trail_points: float | None = None,
        trail_offset: float | None = None,
        oca_name: str = "",
        comment: str = "",
        comment_profit: str = "",
        comment_loss: str = "",
        comment_trailing: str = "",
        alert_message: str = "",
        alert_profit: str = "",
        alert_loss: str = "",
        alert_trailing: str = "",
        disable_alert: bool = False,
        when: bool = True,
    ) -> None:
        """Places or replaces an exit bracket (``strategy.exit``).

        Args:
            id: Exit id.
            from_entry: Entry it closes; every entry when empty.
            qty: Contracts; wins over ``qty_percent``.
            qty_percent: Percent of the entered size (100 when None).
            profit: Target in ticks from the average entry price.
            limit: Target price.
            loss: Stop in ticks from the average entry price.
            stop: Stop price.
            trail_price: Price that activates the trailing stop.
            trail_points: Ticks into profit that activate it.
            trail_offset: Ticks the trailing stop follows the best price by.
            oca_name: One-cancels-all group.
            comment: Fill comment; the id when empty.
            comment_profit: Comment of a target fill.
            comment_loss: Comment of a stop fill.
            comment_trailing: Comment of a trailing-stop fill.
            alert_message: The alert message the fills raise.
            alert_profit: The target leg's alert message.
            alert_loss: The stop leg's alert message.
            alert_trailing: The trailing leg's alert message.
            disable_alert: The fills raise no alert.
            when: False skips the call entirely, as TradingView does.
        """
        if not when:
            return
        self.send(
            _command(
                "exit",
                {
                    "id": str(id),
                    "from_entry": str(from_entry),
                    "qty": _float(qty, "qty"),
                    "qty_percent": _float(qty_percent, "qty_percent"),
                    "profit": _float(profit, "profit"),
                    "limit": _float(limit, "limit"),
                    "loss": _float(loss, "loss"),
                    "stop": _float(stop, "stop"),
                    "trail_price": _float(trail_price, "trail_price"),
                    "trail_points": _float(trail_points, "trail_points"),
                    "trail_offset": _float(trail_offset, "trail_offset"),
                    "oca_name": str(oca_name),
                    "comment": str(comment),
                    "comment_profit": str(comment_profit),
                    "comment_loss": str(comment_loss),
                    "comment_trailing": str(comment_trailing),
                    "alert_message": str(alert_message),
                    "alert_profit": str(alert_profit),
                    "alert_loss": str(alert_loss),
                    "alert_trailing": str(alert_trailing),
                    "disable_alert": bool(disable_alert),
                },
            )
        )

    def close(
        self,
        id: str,  # noqa: A002 - Pine's argument name.
        *,
        comment: str = "",
        qty: float | None = None,
        qty_percent: float | None = None,
        immediately: bool = False,
        alert_message: str = "",
        disable_alert: bool = False,
        when: bool = True,
    ) -> None:
        """Closes an entry at market (``strategy.close``).

        Ignored when no entry ``id`` is open. Under ``close_entries_rule``
        FIFO the oldest entries close first.

        Args:
            id: Entry to close.
            comment: Fill comment.
            qty: Contracts; wins over ``qty_percent``.
            qty_percent: Percent of the open size (100 when None).
            immediately: Fill at this bar's close instead of the next open.
            alert_message: The alert the fill raises.
            disable_alert: The fill raises no alert.
            when: False skips the call entirely, as TradingView does.
        """
        if not when:
            return
        self.send(
            _command(
                "close",
                {
                    "id": str(id),
                    "comment": str(comment),
                    "qty": _float(qty, "qty"),
                    "qty_percent": _float(qty_percent, "qty_percent"),
                    "immediately": bool(immediately),
                    "alert_message": str(alert_message),
                    "disable_alert": bool(disable_alert),
                },
            )
        )

    def close_all(
        self,
        *,
        comment: str = "",
        immediately: bool = False,
        alert_message: str = "",
        disable_alert: bool = False,
        when: bool = True,
    ) -> None:
        """Closes the whole position at market (``strategy.close_all``).

        Args:
            comment: Fill comment.
            immediately: Fill at this bar's close instead of the next open.
            alert_message: The alert the fill raises.
            disable_alert: The fill raises no alert.
            when: False skips the call entirely, as TradingView does.
        """
        if not when:
            return
        self.send(
            _command(
                "close_all",
                {
                    "comment": str(comment),
                    "immediately": bool(immediately),
                    "alert_message": str(alert_message),
                    "disable_alert": bool(disable_alert),
                },
            )
        )

    def cancel(self, id: str) -> None:  # noqa: A002 - Pine's argument name.
        """Cancels waiting entries, orders and exits named ``id``.

        Args:
            id: Order id.
        """
        self.send({"cancel": {"id": str(id)}})

    def cancel_all(self) -> None:
        """Cancels every waiting entry, order and exit."""
        self.send("cancel_all")

    @property
    def position_size(self) -> float:
        """Signed position: positive long, negative short, zero flat."""
        return float(self._session.position_size)

    @property
    def position_avg_price(self) -> float | None:
        """Average entry price of the position, None when flat."""
        value = self._session.position_avg_price
        return None if value is None else float(value)

    @property
    def equity(self) -> float:
        """Capital plus closed and open profit, marked at the bar's close."""
        return float(self._session.equity)

    @property
    def open_profit(self) -> float:
        """Profit of the open trades, marked at the bar's close."""
        return float(self._session.open_profit)

    @property
    def net_profit(self) -> float:
        """Profit of the closed trades, after commission."""
        return float(self._session.net_profit)

    @property
    def commission_paid(self) -> float:
        """Commission paid so far."""
        return float(self._session.commission_paid)

    @property
    def initial_capital(self) -> float:
        """Starting capital of the run."""
        return float(self._session.initial_capital)

    @property
    def open_trades(self) -> list[dict[str, Any]]:
        """Open trades (entry lots), oldest first."""
        return list(json.loads(self._session.read("lots")))

    @property
    def closed_trades(self) -> list[dict[str, Any]]:
        """Closed trades, oldest first."""
        return list(json.loads(self._session.read("trades")))

    @property
    def pending_orders(self) -> list[dict[str, Any]]:
        """Orders waiting to fill."""
        return list(json.loads(self._session.read("pending")))

    @property
    def fills(self) -> list[dict[str, Any]]:
        """Every fill so far, oldest first."""
        return list(json.loads(self._session.read("fills")))

    @property
    def properties(self) -> dict[str, Any]:
        """The run's resolved strategy properties."""
        return dict(json.loads(self._session.read("props")))

    def default_qty(self, price: float) -> float:
        """Returns the default order size if an order filled at ``price``.

        Args:
            price: Fill price.

        Returns:
            Contracts from ``default_qty_type`` and ``default_qty_value``.
        """
        return float(self._session.default_qty(float(price)))

    def default_entry_qty(self, price: float) -> float:
        """Returns the default entry size at ``price`` (Pine's name).

        Args:
            price: Fill price.

        Returns:
            The same contracts as ``default_qty``.
        """
        return float(self._session.default_entry_qty(float(price)))

    def convert_to_account(self, value: float) -> float:
        """Converts ``value`` from the symbol's currency to the account's.

        Args:
            value: Amount quoted in the symbol's currency.

        Returns:
            The amount in the account currency
            (``strategy.convert_to_account``).
        """
        return float(self._session.convert_to_account(float(value)))

    def convert_to_symbol(self, value: float) -> float:
        """Converts ``value`` from the account's currency to the symbol's.

        Args:
            value: Amount quoted in the account currency.

        Returns:
            The amount in the symbol's currency
            (``strategy.convert_to_symbol``).
        """
        return float(self._session.convert_to_symbol(float(value)))

    @property
    def account_currency(self) -> str:
        """The run's account currency; empty when none is declared."""
        return str(self._session.account_currency)

    @property
    def position_entry_name(self) -> str:
        """The id of the entry that opened the position; empty when flat."""
        return str(self._session.position_entry_name)

    @property
    def avg_trade(self) -> float | None:
        """Average profit of the closed trades; None when there are none."""
        value = self._session.avg_trade
        return None if value is None else float(value)

    @property
    def avg_trade_percent(self) -> float | None:
        """``avg_trade`` in percent of the entry values."""
        value = self._session.avg_trade_percent
        return None if value is None else float(value)

    @property
    def avg_winning_trade(self) -> float | None:
        """Average profit of the winning trades; None when there are none."""
        value = self._session.avg_winning_trade
        return None if value is None else float(value)

    @property
    def avg_winning_trade_percent(self) -> float | None:
        """``avg_winning_trade`` in percent of the entry values."""
        value = self._session.avg_winning_trade_percent
        return None if value is None else float(value)

    @property
    def avg_losing_trade(self) -> float | None:
        """Average profit of the losing trades; None when there are none."""
        value = self._session.avg_losing_trade
        return None if value is None else float(value)

    @property
    def avg_losing_trade_percent(self) -> float | None:
        """``avg_losing_trade`` in percent of the entry values."""
        value = self._session.avg_losing_trade_percent
        return None if value is None else float(value)

    @property
    def gross_profit(self) -> float:
        """Sum of the winning trades' profits."""
        return float(self._session.gross_profit)

    @property
    def gross_profit_percent(self) -> float:
        """``gross_profit`` as a percent of the initial capital."""
        return float(self._session.gross_profit_percent)

    @property
    def gross_loss(self) -> float:
        """Sum of the losing trades' losses, as a positive amount."""
        return float(self._session.gross_loss)

    @property
    def gross_loss_percent(self) -> float:
        """``gross_loss`` as a percent of the initial capital."""
        return float(self._session.gross_loss_percent)

    @property
    def win_trades(self) -> int:
        """Number of closed trades with a positive profit."""
        return int(self._session.win_trades)

    @property
    def loss_trades(self) -> int:
        """Number of closed trades with a negative profit."""
        return int(self._session.loss_trades)

    @property
    def even_trades(self) -> int:
        """Number of closed trades with a zero profit."""
        return int(self._session.even_trades)

    @property
    def max_runup(self) -> float:
        """Largest close-to-close run-up of equity so far."""
        return float(self._session.max_runup)

    @property
    def max_runup_percent(self) -> float:
        """``max_runup`` as a percentage of the trough it rose from."""
        return float(self._session.max_runup_percent)

    @property
    def max_drawdown(self) -> float:
        """Largest close-to-close drawdown of equity so far."""
        return float(self._session.max_drawdown)

    @property
    def max_drawdown_percent(self) -> float:
        """``max_drawdown`` as a percentage of the peak it fell from."""
        return float(self._session.max_drawdown_percent)

    @property
    def margin_liquidation_price(self) -> float | None:
        """Price that would liquidate the position; None when flat."""
        value = self._session.margin_liquidation_price
        return None if value is None else float(value)

    @property
    def max_contracts_held_all(self) -> float:
        """Most contracts held at once, long plus short."""
        return float(self._session.max_contracts_held_all)

    @property
    def max_contracts_held_long(self) -> float:
        """Most contracts held long at once."""
        return float(self._session.max_contracts_held_long)

    @property
    def max_contracts_held_short(self) -> float:
        """Most contracts held short at once."""
        return float(self._session.max_contracts_held_short)


class Context:
    """Exposes closed-bar history, plots, state.

    Exposes closed-bar history, plots, state and a simulated strategy account.

    Attributes:
        kind: Indicator or strategy role; order methods require strategy.
        inputs: JSON input values fixed for this run.
        state: Mutable user dictionary retained across bars of this run.
        history: Closed OHLCV dictionaries visible through the current bar.
        plots: Named scalar series with UTC millisecond timestamps.
        initial_equity: Starting simulated capital of a run without a
            broker (roles other than strategy).
        position_stop: Protective stop of the open simulated position, if
            the ``entry`` that opened it declared one.
        position_target: Profit target of the open simulated position, if
            the ``entry`` that opened it declared one.
        overlay: Whether plots belong on the price pane.
        instrument_id: Canonical instrument currently being evaluated.
        timeframe: Current source resolution.
        alerts: Matched plain-text condition events, bounded to source bars.
        visuals: Declarative drawing objects keyed by stable script-local ids.
        plot_styles: Per-series visual settings.
        snapshot: Actual available market metrics for a filter candidate.
        instrument: Source instrument metadata; absent fields remain
            unavailable.
        extra_series: Declared additional symbol/resolution histories.
        bar_visuals: Separately bounded per-bar symbols, colors and OHLC plots.
        total_bars: Number of source bars in the current isolated run.
        periods: Host-computed [start, next start] calendar period bounds
            per source bar, by period resolution.
        provisional_alerts: Whether ``alert`` keeps events on the
            provisional bar (live alert jobs).
    """

    def __init__(
        self,
        bundle: dict[str, Any],
        properties: Mapping[str, Any] | None = None,
    ) -> None:
        """Initializes a fresh isolated run.

        Initializes a fresh isolated run without side effects outside the
        process. A strategy run starts its broker session here.

        Args:
            bundle: Host-validated source, role, inputs and simulation settings.
            properties: A strategy's declared ``PROPERTIES``.

        Raises:
            ValueError: If the strategy's properties are refused.
        """
        self.kind = str(bundle["kind"])
        self.total_bars = len(bundle.get("bars", []))
        self.inputs: dict[str, Any] = dict(bundle.get("inputs", {}))
        self.state: dict[str, Any] = {}
        self.history: list[dict[str, Any]] = []
        self.plots: dict[str, list[dict[str, Any]]] = {}
        self.initial_equity = float(bundle.get("initial_equity", 10000))
        self.position_stop: float | None = None
        self.position_target: float | None = None
        self.overlay = bool(bundle.get("overlay", True))
        self.instrument_id = str(bundle.get("instrument_id", ""))
        self.timeframe = str(bundle.get("timeframe", ""))
        self.alerts: list[dict[str, Any]] = []
        self.visuals: dict[str, dict[str, Any]] = {}
        self.plot_styles: dict[str, dict[str, Any]] = {}
        self.snapshot: dict[str, Any] = dict(bundle.get("snapshot", {}))
        self.instrument: dict[str, Any] = dict(bundle.get("instrument", {}))
        self.extra_series: dict[str, list[dict[str, Any]]] = dict(
            bundle.get("extra_series", {})
        )
        self.bar_visuals: dict[str, dict[str, Any]] = {}
        self.periods: dict[str, list[list[int]]] = dict(
            bundle.get("periods", {})
        )
        self.provisional_alerts = bool(bundle.get("provisional_alerts"))
        self._cursors: dict[str, int] = {}
        self._closed: dict[str, int] = {}
        self._session: Any = None
        self._orders: StrategyOrders | None = None
        self._sessions: list[bool] = []
        self._intrabars: list[Any] = []
        self._rates_json: str | None = None
        self._fx_rate_at: Any = None
        self._levels: dict[str, tuple[float | None, float | None]] = {}
        self._held = 0.0
        if self.kind == "strategy":
            self._start(bundle, dict(properties or {}))

    def _start(
        self, bundle: Mapping[str, Any], declared: dict[str, Any]
    ) -> None:
        """Starts the broker session of a strategy run.

        Args:
            bundle: The run bundle with its ``strategy_settings``.
            declared: The strategy's declared properties.

        Raises:
            ValueError: If the properties are refused.
        """
        backtest = _backtest()
        settings = bundle.get("strategy_settings") or {
            "initial_equity": float(bundle.get("initial_equity", 10000)),
            "commission_bps": float(bundle.get("commission_bps", 0)),
            "slippage_bps": float(bundle.get("slippage_bps", 0)),
            "mintick": 0.01,
            "min_qty": 0.0,
        }
        bars = bundle.get("bars") or []
        first_open = float(bars[0]["open"]) if bars else math.nan
        declared_json = json.dumps(declared, allow_nan=False)
        props = backtest.script_props(
            declared_json, json.dumps(settings, allow_nan=False), first_open
        )
        self._sessions = list(
            backtest.new_sessions(
                [int(bar["time_ms"]) for bar in bars],
                str(bundle.get("timeframe", "")),
                settings.get("timezone"),
            )
        )
        self._session = backtest.Session(props, declared_json)
        self._orders = StrategyOrders(self._session)
        self._intrabars = list(bundle.get("intrabars") or [])
        rates = settings.get("currency_rates")
        if rates:
            self._rates_json = json.dumps(rates)
            self._fx_rate_at = backtest.fx_rate_at

    @property
    def bar(self) -> dict[str, Any]:
        """The current visible OHLCV bar, without future-bar access.

        Returns:
            Current bar with time_ms/open/high/low/close/volume fields.
        """
        return self.history[-1]

    @property
    def strategy(self) -> StrategyOrders:
        """The broker emulator's order API and readers (strategies only).

        Returns:
            ``ctx.strategy``.

        Raises:
            ValueError: If the script is not a strategy.
        """
        if self._orders is None:
            raise ValueError("only strategy scripts can place orders")
        return self._orders

    @property
    def position_size(self) -> float:
        """Signed simulated position: positive long, negative short.

        Returns:
            The broker's position; zero for other roles.
        """
        if self._session is None:
            return 0.0
        return float(self._session.position_size)

    @property
    def equity(self) -> float:
        """Marks the simulated account at the current bar's close.

        Returns:
            Capital plus closed and open profit; the starting equity for
            other roles.
        """
        if self._session is None:
            return self.initial_equity
        return float(self._session.equity)

    @property
    def cash(self) -> float:
        """Simulated cash: equity minus the position marked at the close.

        Returns:
            Equity less the signed position value.
        """
        if self._session is None or not self.history:
            return self.equity
        return self.equity - self.position_size * float(self.bar["close"])

    @property
    def pending(self) -> list[dict[str, Any]]:
        """Orders waiting to fill.

        Returns:
            The broker's waiting orders; empty for other roles.
        """
        if self._orders is None:
            return []
        return self._orders.pending_orders

    @property
    def fills(self) -> list[dict[str, Any]]:
        """Fills so far, in the result's fill shape.

        Returns:
            ``time_ms``, ``side``, ``quantity``, ``price``, ``fee`` and
            ``effect`` (entry, exit or reversal) of each fill.
        """
        if self._orders is None:
            return []
        found = []
        for fill in self._orders.fills:
            effect = "entry"
            if fill["exit"]:
                effect = "exit"
            elif fill.get("reversal_close") is not None:
                effect = "reversal"
            found.append(
                {
                    "time_ms": fill["time_ms"],
                    "side": "buy" if fill["qty"] > 0 else "sell",
                    "quantity": abs(fill["qty"]),
                    "price": fill["price"],
                    "fee": fill.get("commission", 0.0),
                    "effect": effect,
                }
            )
        return found

    @property
    def bar_index(self) -> int:
        """The zero-based index of the currently visible source bar.

        Returns:
            Visible history length minus one; minus one before any bar exists.
        """
        return len(self.history) - 1

    @property
    def is_first(self) -> bool:
        """Whether this is the first visible source bar.

        Returns:
            True only at zero-based bar index zero.
        """
        return self.bar_index == 0

    @property
    def is_last(self) -> bool:
        """Whether this is the final currently available source bar.

        Returns:
            True on the last confirmed or explicitly requested provisional bar.
        """
        return len(self.history) == self.total_bars

    @property
    def is_confirmed(self) -> bool:
        """Whether the current source bar is closed and confirmed.

        Returns:
            Actual source finality, never inferred from an unfinished price bar.
        """
        return bool(self.bar.get("is_final", True))

    def request(
        self, alias: str, field: str = "close", *, intrabars: bool = False
    ) -> list[float]:
        """Reads a declared other timeframe/symbol without future-bar leakage.

        Args:
            alias: Source alias declared in the immutable script version.
            field: OHLCV numeric field, default close.
            intrabars: Restrict to closed lower-timeframe bars inside this bar.

        Returns:
            Values of source bars already closed at the current bar's close.

        Raises:
            ValueError: If the alias or requested field was not declared.
        """
        if alias not in self.extra_series or field not in {
            "open",
            "high",
            "low",
            "close",
            "volume",
        }:
            raise ValueError(
                "declare the requested series alias and use an OHLCV field"
            )
        end = self.bar.get("end_ms", self.bar["time_ms"])
        start = self.bar["time_ms"]
        return [
            float(bar[field])
            for bar in self.extra_series[alias]
            if bar["end_ms"] <= end
            and (not intrabars or bar["time_ms"] >= start)
        ]

    def intrabars(self, alias: str) -> list[dict[str, Any]]:
        """Reads the declared lower-timeframe bars inside the current bar.

        Successive bars advance a cursor, so a whole run reads each intrabar
        once.

        Args:
            alias: Intrabar request alias declared by the script.

        Returns:
            Closed intrabars that start at or after the current bar's start
            and end by its close, oldest first; empty where the host fetched
            none.

        Raises:
            ValueError: If the alias was not declared.
        """
        if alias not in self.extra_series:
            raise ValueError("declare the requested series alias")
        series = self.extra_series[alias]
        start = self.bar["time_ms"]
        end = self.bar.get("end_ms", start)
        index = self._cursors.get(alias, 0)
        while index < len(series) and series[index]["time_ms"] < start:
            index += 1
        self._cursors[alias] = index
        found = []
        while index < len(series) and series[index]["end_ms"] <= end:
            found.append(series[index])
            index += 1
        return found

    def closed_bar(self, alias: str) -> dict[str, Any] | None:
        """Reads the latest declared-series bar closed by the current close.

        Args:
            alias: Request alias declared by the script.

        Returns:
            That bar's OHLCV dictionary, or None before the first one.

        Raises:
            ValueError: If the alias was not declared.
        """
        if alias not in self.extra_series:
            raise ValueError("declare the requested series alias")
        series = self.extra_series[alias]
        end = self.bar.get("end_ms", self.bar["time_ms"])
        index = self._closed.get(alias, -1)
        while index + 1 < len(series) and series[index + 1]["end_ms"] <= end:
            index += 1
        self._closed[alias] = index
        return series[index] if index >= 0 else None

    def period(self, tf: str) -> tuple[int, int]:
        """Reads the calendar period containing the current bar.

        Args:
            tf: A period the script declares in ``PERIODS``.

        Returns:
            UTC millisecond start of the period and of the next one, on the
            instrument's session calendar (UTC days, ISO weeks and months on
            24x7 markets; sessions, their weeks and months on exchanges).

        Raises:
            ValueError: If the host computed no bounds for that period.
        """
        bounds = self.periods.get(tf)
        if bounds is None or len(bounds) < len(self.history):
            raise ValueError("declare the period in PERIODS")
        start, following = bounds[len(self.history) - 1]
        return int(start), int(following)

    def input(
        self,
        name: str,
        default: Any = None,
        *,
        minimum: float | None = None,
        maximum: float | None = None,
        options: list[Any] | None = None,
    ) -> Any:
        """Reads and bounds a user-configurable scalar or structured input.

        Args:
            name: Versioned input name shown in chart settings.
            default: Optional fallback when neither run nor version provides it.
            minimum: Optional inclusive numeric lower bound.
            maximum: Optional inclusive numeric upper bound.
            options: Optional list of accepted JSON values.

        Returns:
            Selected JSON value after range and option checks.

        Raises:
            ValueError: If an input falls outside its declared constraints.
        """
        value = self.inputs.get(name, default)
        if minimum is not None and (
            not isinstance(value, (int, float)) or value < minimum
        ):
            raise ValueError(f"{name} is below its minimum")
        if maximum is not None and (
            not isinstance(value, (int, float)) or value > maximum
        ):
            raise ValueError(f"{name} is above its maximum")
        if options is not None and value not in options:
            raise ValueError(f"{name} is not an accepted option")
        return value

    def series(self, field: str = "close") -> list[float]:
        """Reads one OHLCV field through the current closed bar.

        Args:
            field: OHLCV numeric field, default close.

        Returns:
            Visible values in chronological order.

        Raises:
            ValueError: If the field is not an OHLCV series.
        """
        if field not in {"open", "high", "low", "close", "volume"}:
            raise ValueError("unknown OHLCV field")
        return [float(bar[field]) for bar in self.history]

    def optional_series(self, field: str) -> list[float | None]:
        """Reads an optional provider field through the current closed bar.

        Args:
            field: quote_turnover, trade_count or taker_buy_volume.

        Returns:
            Visible values in chronological order; None where the source
            published no value for that bar.

        Raises:
            ValueError: If the field is not an optional bar field.
        """
        if field not in OPTIONAL_FIELDS:
            raise ValueError("unknown optional bar field")
        return [
            None if bar.get(field) is None else float(bar[field])
            for bar in self.history
        ]

    def sma(self, field: str = "close", length: int = 20) -> float | None:
        """Computes a simple moving average using visible closed bars only.

        Args:
            field: OHLCV numeric field, default close.
            length: Positive integer lookback, maximum two thousand bars.

        Returns:
            Mean, or None while fewer than length bars are available.

        Raises:
            ValueError: If the length is outside the supported bounds or the
                field is not an OHLCV series.
        """
        if not isinstance(length, int) or not 1 <= length <= 2000:
            raise ValueError("length must be an integer between 1 and 2000")
        if field not in {"open", "high", "low", "close", "volume"}:
            raise ValueError("unknown OHLCV field")
        if len(self.history) < length:
            return None
        # Only the last ``length`` bars: O(length) per call, not O(history).
        return sum(float(bar[field]) for bar in self.history[-length:]) / length

    def plot(
        self,
        name: str,
        value: float | None,
        *,
        color: str = "#5cb8e6",
        style: str = "line",
        width: int = 2,
        offset: int = 0,
        display: str = "all",
    ) -> None:
        """Appends or replaces a named plot value on the current bar.

        Args:
            name: Nonempty display/series name, at most sixty-four characters.
            value: Finite numeric value or None during warm-up.
            color: CSS hex color, default the chart's blue information color.
            style: line, step, area, histogram, columns, circles or crosses.
            width: Pixel width from one through five, default two.
            offset: Display offset in bars, from minus five hundred through five
                hundred.
            display: "all" draws the series; "data_window" only lists its
                values in the legend and data window.

        Returns:
            None after updating the named output series.

        Raises:
            ValueError: If the name, output count or numeric value is invalid.
        """
        if (
            not isinstance(name, str)
            or not 1 <= len(name) <= 64
            or (name not in self.plots and len(self.plots) >= 64)
        ):
            raise ValueError(
                "plots need a short name and at most sixty-four series"
            )
        if value is not None:
            value = float(value)
            if not math.isfinite(value) or abs(value) > 1e15:
                raise ValueError("plot values must be finite and bounded")
        points = self.plots.setdefault(name, [])
        if (
            style
            not in {
                "line",
                "step",
                "area",
                "histogram",
                "columns",
                "circles",
                "crosses",
            }
            or not 1 <= width <= 5
            or not -500 <= offset <= 500
            or display not in {"all", "data_window"}
        ):
            raise ValueError("invalid plot style, width, offset or display")
        styling: dict[str, Any] = {
            "color": color,
            "style": style,
            "width": width,
            "offset": offset,
        }
        if display != "all":
            styling["display"] = display
        self.plot_styles[name] = styling
        point = {"time_ms": self.bar["time_ms"], "value": value, "color": color}
        if points and points[-1]["time_ms"] == point["time_ms"]:
            points[-1] = point
        else:
            points.append(point)

    def alert(
        self, message: str, *, name: str = "alert", severity: str = "INFO"
    ) -> None:
        """Records a preview condition.

        Records a preview condition for durable host-controlled notification
        routing.

        Args:
            message: Plain text, one through five hundred characters.
            name: Stable condition id, one through sixty-four characters.
            severity: INFO, WARNING, ENTRY or CRITICAL notification priority.

        Returns:
            None after recording at most one named event for this bar
            (closed bars only, unless a live alert job asked for the
            provisional bar too); beyond ALERT_LIMIT events the oldest are
            dropped.

        Raises:
            ValueError: For unsupported roles or invalid text/priority.
        """
        if (
            self.kind not in {"indicator", "strategy", "alert"}
            or not 1 <= len(message) <= 500
            or not 1 <= len(name) <= 64
            or severity not in {"INFO", "WARNING", "ENTRY", "CRITICAL"}
        ):
            raise ValueError("invalid alert role, name, message or severity")
        if not self.bar.get("is_final", True) and not self.provisional_alerts:
            return
        event = {
            "name": name,
            "message": message,
            "time_ms": self.bar["time_ms"],
            "severity": severity,
        }
        if (
            self.alerts
            and self.alerts[-1]["name"] == name
            and self.alerts[-1]["time_ms"] == event["time_ms"]
        ):
            self.alerts[-1] = event
        else:
            self.alerts.append(event)
            # Keep the newest events: alert jobs and previews act on the
            # latest bars, so a long history must not fail the run.
            if len(self.alerts) > ALERT_LIMIT:
                del self.alerts[0]

    def visual(self, kind: str, *, id: str | None = None, **data: Any) -> str:  # noqa: A002 - Public drawing and OHLC parameter names match their SDK fields.
        """Creates or replaces a bounded declarative visual object.

        Args:
            kind: Supported line, polyline, box, label, table, fill, hline,
                barcolor, bgcolor, shape, candle or bar category.
            id: Optional stable object id; an omitted id allocates one.
            **data: JSON coordinates, color, text and style for this category.

        Returns:
            Stable object identifier, reusable for later updates or deletion.

        Raises:
            ValueError: For unknown categories or oversized object/output
                limits.
        """
        if kind not in {
            "line",
            "polyline",
            "box",
            "label",
            "table",
            "fill",
            "hline",
            "linefill",
            "barcolor",
            "bgcolor",
            "shape",
            "candle",
            "bar",
        }:
            raise ValueError("unknown visual category")
        visual_id = id or f"{kind}-{len(self.visuals) + len(self.bar_visuals)}"
        if (
            len(visual_id) > 100
            or len(json.dumps(data, allow_nan=False)) > 8192
        ):
            raise ValueError("visual id or object size limit exceeded")
        target = (
            self.bar_visuals
            if kind in {"bgcolor", "barcolor", "shape", "candle", "bar"}
            else self.visuals
        )
        maximum = 16000 if target is self.bar_visuals else 500
        if visual_id not in target and len(target) >= maximum:
            raise ValueError("visual object limit exceeded")
        target[visual_id] = {"id": visual_id, "kind": kind, "data": data}
        return visual_id

    def delete(self, id: str) -> None:  # noqa: A002 - Public drawing and OHLC parameter names match their SDK fields.
        """Removes a script-owned visual.

        Removes a script-owned visual without modifying manual chart drawings.

        Args:
            id: Identifier previously returned by a visual method.

        Returns:
            None after removing the object when present.
        """
        self.visuals.pop(id, None)
        self.bar_visuals.pop(id, None)

    def line(
        self,
        from_ms: int,
        from_price: float,
        to_ms: int,
        to_price: float,
        *,
        id: str | None = None,  # noqa: A002 - Public drawing and OHLC parameter names match their SDK fields.
        color: str = "#5cb8e6",
        width: int = 1,
        style: str = "solid",
        extend: str = "none",
    ) -> str:
        """Draws or updates a script-owned segment, ray or extended line.

        Args:
            from_ms: First UTC millisecond anchor.
            from_price: First numeric price anchor.
            to_ms: Second UTC millisecond anchor.
            to_price: Second numeric price anchor.
            id: Optional stable id to replace an existing line.
            color: Hex stroke color.
            width: Stroke width in CSS pixels.
            style: solid, dashed or dotted stroke.
            extend: none, left, right or both endpoint extension.

        Returns:
            Script-owned visual id for updates or deletion.
        """
        return self.visual(
            "line",
            id=id,
            from_ms=from_ms,
            from_price=from_price,
            to_ms=to_ms,
            to_price=to_price,
            color=color,
            width=width,
            style=style,
            extend=extend,
        )

    def polyline(
        self,
        points: list[list[float]],
        *,
        id: str | None = None,  # noqa: A002 - Public drawing and OHLC parameter names match their SDK fields.
        color: str = "#5cb8e6",
        closed: bool = False,
        fill: str | None = None,
    ) -> str:
        """Draws connected time/price anchors, optionally closing.

        Draws connected time/price anchors, optionally closing and filling them.

        Args:
            points: Two through sixty-four [UTC milliseconds, price] pairs.
            id: Optional stable id for replacing the object.
            color: Hex stroke color.
            closed: Whether to connect the final anchor back to the first.
            fill: Optional hex polygon fill color.

        Returns:
            Script-owned polyline id.

        Raises:
            ValueError: If the anchor count is outside its supported bounds.
        """
        if not 2 <= len(points) <= 64:
            raise ValueError("polylines need two through sixty-four anchors")
        return self.visual(
            "polyline",
            id=id,
            points=points,
            color=color,
            closed=closed,
            fill=fill,
        )

    def box(
        self,
        from_ms: int,
        to_ms: int,
        lower: float,
        upper: float,
        *,
        id: str | None = None,  # noqa: A002 - Public drawing and OHLC parameter names match their SDK fields.
        color: str = "#5cb8e6",
        opacity: float = 0.15,
        text: str = "",
    ) -> str:
        """Draws or updates a rectangular price/time zone.

        Args:
            from_ms: Left UTC millisecond anchor.
            to_ms: Right UTC millisecond anchor.
            lower: Lower numeric price.
            upper: Upper numeric price.
            id: Optional stable object id.
            color: Hex border/fill color.
            opacity: Fill alpha from zero through one.
            text: Optional plain-text label.

        Returns:
            Script-owned box id.
        """
        return self.visual(
            "box",
            id=id,
            from_ms=from_ms,
            to_ms=to_ms,
            lower=lower,
            upper=upper,
            color=color,
            opacity=opacity,
            text=text[:300],
        )

    def label(
        self,
        text: str,
        *,
        time_ms: int | None = None,
        price: float | None = None,
        id: str | None = None,  # noqa: A002 - Public drawing and OHLC parameter names match their SDK fields.
        color: str = "#e4edf1",
        position: str = "at",
    ) -> str:
        """Places an editable script-owned text annotation on a source bar.

        Args:
            text: Plain text, displayed up to three hundred characters.
            time_ms: Optional UTC millisecond anchor, default current bar.
            price: Optional numeric price, default current close.
            id: Optional stable id for updating an existing label.
            color: Hex text color.
            position: at, above or below the selected price anchor.

        Returns:
            Script-owned label id.
        """
        return self.visual(
            "label",
            id=id,
            text=text[:300],
            time_ms=self.bar["time_ms"] if time_ms is None else time_ms,
            price=float(self.bar["close"]) if price is None else price,
            color=color,
            position=position,
        )

    def table(
        self,
        name: str,
        rows: list[list[Any]],
        *,
        position: str = "top_right",
        color: str = "#e4edf1",
        background: str = "#122431",
    ) -> str:
        """Displays a fixed-position table independent of chart pan and zoom.

        Args:
            name: Stable table id, reused to update its contents.
            rows: At most ``joseph_script.TABLE_MAX_ROWS`` rows of
                ``joseph_script.TABLE_MAX_COLUMNS`` plain-text cells each.
            position: One of nine top/middle/bottom and left/center/right
                anchors.
            color: Hex text color.
            background: Hex cell background color.

        Returns:
            Script-owned table id.

        Raises:
            ValueError: If the table dimensions exceed supported bounds.
        """
        if len(rows) > joseph_script.TABLE_MAX_ROWS or any(
            len(row) > joseph_script.TABLE_MAX_COLUMNS for row in rows
        ):
            raise ValueError(
                f"tables support {joseph_script.TABLE_MAX_ROWS} rows and "
                f"{joseph_script.TABLE_MAX_COLUMNS} columns"
            )
        cells = [[str(cell)[:120] for cell in row] for row in rows]
        return self.visual(
            "table",
            id=name,
            rows=cells,
            position=position,
            color=color,
            background=background,
        )

    def hline(
        self,
        name: str,
        price: float,
        *,
        color: str = "#8fa5b3",
        style: str = "dashed",
    ) -> str:
        """Draws or updates a named horizontal level.

        Args:
            name: Stable level id and display label.
            price: Finite numeric level.
            color: Hex stroke color.
            style: solid, dashed or dotted line style.

        Returns:
            Script-owned horizontal-level id.
        """
        return self.visual(
            "hline", id=name, price=price, color=color, style=style, text=name
        )

    def fill(
        self,
        first: str,
        second: str,
        *,
        color: str = "#5cb8e6",
        opacity: float = 0.15,
        id: str | None = None,  # noqa: A002 - Public drawing and OHLC parameter names match their SDK fields.
    ) -> str:
        """Shades the area between two named plots or horizontal levels.

        Args:
            first: First plot/level name.
            second: Second plot/level name.
            color: Hex fill color.
            opacity: Fill alpha from zero through one.
            id: Optional stable fill id, default derived from both names.

        Returns:
            Script-owned fill id.
        """
        return self.visual(
            "fill",
            id=id or f"fill:{first}:{second}",
            first=first,
            second=second,
            color=color,
            opacity=opacity,
        )

    def linefill(
        self,
        first: str,
        second: str,
        *,
        color: str = "#5cb8e6",
        opacity: float = 0.15,
    ) -> str:
        """Fills the overlapping interval between two script-owned lines.

        Args:
            first: Existing first line object identifier.
            second: Existing second line object identifier.
            color: Literal hex fill color.
            opacity: Fill alpha from zero through one.

        Returns:
            Stable fill identifier, updated when either source line changes.

        Raises:
            ValueError: If either reference is absent or not a line object.
        """
        if any(
            self.visuals.get(name, {}).get("kind") != "line"
            for name in (first, second)
        ):
            raise ValueError("linefill requires two existing line objects")
        return self.visual(
            "linefill",
            id=f"linefill:{first}:{second}",
            first=first,
            second=second,
            color=color,
            opacity=opacity,
        )

    def bgcolor(self, color: str, *, opacity: float = 0.15) -> str:
        """Colors the current bar's chart background.

        Colors the current bar's chart background without changing source
        prices.

        Args:
            color: Hex background color.
            opacity: Fill alpha from zero through one.

        Returns:
            Current bar's background visual id.
        """
        return self.visual(
            "bgcolor",
            id=f"bg:{self.bar['time_ms']}",
            time_ms=self.bar["time_ms"],
            color=color,
            opacity=opacity,
        )

    def barcolor(self, color: str) -> str:
        """Overrides the current source candle's display color.

        Args:
            color: Hex candle body/wick color.

        Returns:
            Current bar's candle-color visual id.
        """
        return self.visual(
            "barcolor",
            id=f"bar:{self.bar['time_ms']}",
            time_ms=self.bar["time_ms"],
            color=color,
            open=self.bar["open"],
            high=self.bar["high"],
            low=self.bar["low"],
            close=self.bar["close"],
        )

    def plotshape(
        self,
        shape: str = "circle",
        *,
        text: str = "",
        position: str = "below",
        color: str = "#5cb8e6",
        id: str | None = None,  # noqa: A002 - Public drawing and OHLC parameter names match their SDK fields.
    ) -> str:
        """Marks the current candle.

        Marks the current candle with a shape, character or directional arrow.

        Args:
            shape: circle, square, diamond, cross, arrow_up or arrow_down.
            text: Optional plain-text character or caption.
            position: above, below or at the source close.
            color: Hex marker/text color.
            id: Optional stable marker id.

        Returns:
            Script-owned marker id anchored to the actual current candle.
        """
        return self.visual(
            "shape",
            id=id,
            shape=shape,
            text=text[:80],
            position=position,
            color=color,
            time_ms=self.bar["time_ms"],
            price=self.bar["close"],
            high=self.bar["high"],
            low=self.bar["low"],
        )

    def plotchar(
        self, character: str, *, color: str = "#5cb8e6", position: str = "below"
    ) -> str:
        """Places a plain-text character on the current bar.

        Args:
            character: Text truncated to eighty characters.
            color: Hex text color.
            position: above, below or at the source close.

        Returns:
            Script-owned marker identifier.
        """
        return self.plotshape(
            "character", text=character, color=color, position=position
        )

    def plotarrow(self, value: float, *, color: str = "#5cb8e6") -> str | None:
        """Marks positive values upward and negative values downward.

        Args:
            value: Signed numeric direction; zero draws no marker.
            color: Hex arrow color.

        Returns:
            Marker identifier, or None for a zero value.
        """
        if not value:
            return None
        return self.plotshape(
            "arrow_up" if value > 0 else "arrow_down",
            color=color,
            position="below" if value > 0 else "above",
        )

    def plotcandle(
        self,
        name: str,
        open: float,  # noqa: A002 - Public drawing and OHLC parameter names match their SDK fields.
        high: float,
        low: float,
        close: float,
        *,
        color: str = "#5cb8e6",
        bars: bool = False,
    ) -> str:
        """Plots synthetic candles or OHLC bars.

        Plots synthetic candles or OHLC bars while retaining source provenance.

        Args:
            name: Stable custom series name, at most sixty-four characters.
            open: Finite opening value.
            high: Finite high, at least all other values.
            low: Finite low, at most all other values.
            close: Finite closing value.
            color: Hex candle or bar color.
            bars: True for OHLC bars, False for candle bodies and wicks.

        Returns:
            Current bar's custom OHLC visual identifier.

        Raises:
            ValueError: For an invalid name or inconsistent/nonfinite OHLC
                values.
        """
        values = [open, high, low, close]
        if (
            not 1 <= len(name) <= 64
            or any(
                not math.isfinite(value) or abs(value) > 1e15
                for value in values
            )
            or high < max(values)
            or low > min(values)
        ):
            raise ValueError("custom OHLC values must be finite and consistent")
        return self.visual(
            "bar" if bars else "candle",
            id=f"{name}:{self.bar['time_ms']}",
            time_ms=self.bar["time_ms"],
            name=name,
            open=open,
            high=high,
            low=low,
            close=close,
            color=color,
        )

    def plotbar(
        self,
        name: str,
        open_value: float,
        high: float,
        low: float,
        close: float,
        *,
        color: str = "#5cb8e6",
    ) -> str:
        """Plots a named OHLC bar instead of a filled candle body.

        Args:
            name: Stable custom series name, at most sixty-four characters.
            open_value: Finite opening value within the declared high/low.
            high: Finite highest value.
            low: Finite lowest value.
            close: Finite closing value within the declared high/low.
            color: Literal hex body and wick color.

        Returns:
            Current source bar's custom OHLC visual identifier.

        Raises:
            ValueError: If the name or OHLC bounds are inconsistent.
        """
        return self.plotcandle(
            name, open_value, high, low, close, color=color, bars=True
        )

    def alertcondition(
        self,
        condition: bool,
        title: str,
        message: str,
        *,
        severity: str = "INFO",
    ) -> None:
        """Publishes a confirmed-bar condition when its predicate matches.

        Args:
            condition: Explicit boolean result of the user's Python predicate.
            title: Stable condition name, one through sixty-four characters.
            message: Plain-text notification, at most five hundred characters.
            severity: INFO, WARNING, ENTRY or CRITICAL priority.

        Returns:
            None after recording a matching confirmed-bar event for host
            routing.

        Raises:
            ValueError: If the predicate is not boolean or alert fields are
                invalid.
        """
        if not isinstance(condition, bool):
            raise ValueError("alertcondition requires a boolean predicate")
        if condition:
            self.alert(message, name=title, severity=severity)

    def entry(
        self,
        side: str,
        quantity: float = 1.0,
        *,
        stop: float | None = None,
        target: float | None = None,
        comment: str = "",
    ) -> None:
        """Targets a long or short position from the next bar's open.

        The original order call, kept for existing strategies: a broker
        ``strategy.entry`` named after the side (``"long"`` or
        ``"short"``), which reverses an opposite position. The last of
        ``entry`` and ``close`` on a bar wins. The stop and target are
        protective levels, not orders: live activations forward them with
        entry signals (the execution engine places them as venue-held
        stop-loss and take-profit orders), while the simulation leaves
        exits to the strategy, which reads them back through
        ``position_stop`` and ``position_target``. Use ``ctx.strategy``
        for limit, stop and bracket orders.

        Args:
            side: long or short; any other value is rejected.
            quantity: Positive finite base-asset quantity, maximum one billion.
            stop: Optional protective stop, below the current close for a
                long entry and above it for a short entry.
            target: Optional profit target, above the current close for a
                long entry and below it for a short entry.
            comment: Optional plain-text reason, at most 120 characters.

        Returns:
            None after replacing this bar's earlier entry or close.

        Raises:
            ValueError: If used by an indicator or with an invalid side,
                quantity, stop, target or comment.
        """
        if self.kind != "strategy" or side not in {"long", "short"}:
            raise ValueError("only strategy scripts can enter long or short")
        quantity = float(quantity)
        if not math.isfinite(quantity) or not 0 < quantity <= 1e9:
            raise ValueError("quantity must be finite and positive")
        close = float(self.bar["close"])
        sign = 1 if side == "long" else -1
        levels: dict[str, float | None] = {}
        for name, given, direction in (
            ("stop", stop, -sign),
            ("target", target, sign),
        ):
            if given is None:
                levels[name] = None
                continue
            value = float(given)
            if not math.isfinite(value) or value <= 0:
                raise ValueError(f"{name} must be a finite positive price")
            if (value - close) * direction <= 0:
                raise ValueError(
                    f"{name} is on the wrong side of the close for a "
                    f"{side} entry"
                )
            levels[name] = value
        self._target(
            side, quantity, levels["stop"], levels["target"], str(comment)
        )

    def close(self, comment: str = "") -> None:
        """Closes the simulated position from the next bar's open.

        The original call, kept for existing strategies: a broker
        ``strategy.close_all``; it also withdraws an entry placed earlier
        on the same bar.

        Args:
            comment: Optional plain-text reason, at most 120 characters.

        Returns:
            None after replacing this bar's earlier entry.

        Raises:
            ValueError: If called from an indicator script or with an
                overlong comment.
        """
        if self.kind != "strategy":
            raise ValueError("only strategy scripts can close positions")
        self._target(None, 0.0, None, None, str(comment))

    def cancel(self) -> bool:
        """Withdraws the original-API entries still waiting.

        The original call, kept for existing strategies: cancels the
        ``long`` and ``short`` entries ``entry`` placed on this bar that
        have not filled yet, and drops their protective levels. A close
        can't be withdrawn.

        Returns:
            Whether an original-API entry was waiting to be withdrawn.

        Raises:
            ValueError: If called from an indicator script.
        """
        if self.kind != "strategy":
            raise ValueError("only strategy scripts can cancel orders")
        return bool(self._session.cancel_original())

    def _target(
        self,
        side: str | None,
        quantity: float,
        stop: float | None,
        target: float | None,
        comment: str,
    ) -> None:
        """Sends the original entry or close to the broker.

        Args:
            side: long, short, or None to close.
            quantity: Absolute quantity; zero when closing.
            stop: Protective stop, if any.
            target: Profit target, if any.
            comment: Plain-text reason.

        Returns:
            None after sending the orders.

        Raises:
            ValueError: If the comment exceeds 120 characters.
        """
        if len(comment) > 120:
            raise ValueError("order comments are limited to 120 characters")
        if side is not None:
            self._levels[side] = (stop, target)
        self._session.send_target(side, quantity, comment, stop, target)

    def advance(self, bar: dict[str, Any]) -> None:
        """Shows the script one more closed bar.

        A strategy's broker first fills what was ordered before the bar,
        at its open and along its path; with the bar magnifier declared,
        the path walks the bar's lower-timeframe rows too. A run whose
        account currency differs from the symbol's converts at the rate
        in effect at the bar's open.

        Args:
            bar: Next chronological closed OHLCV dictionary.

        Returns:
            None after the bar is visible.
        """
        index = len(self.history)
        self.history.append(dict(bar))
        if self._session is None:
            return
        new_session = (
            self._sessions[index] if index < len(self._sessions) else False
        )
        args: list[Any] = [
            index,
            int(bar["time_ms"]),
            float(bar["open"]),
            float(bar["high"]),
            float(bar["low"]),
            float(bar["close"]),
            float(bar.get("volume") or 0.0),
            bool(new_session),
        ]
        intrabar = (
            self._intrabars[index] if index < len(self._intrabars) else ()
        )
        if self._rates_json is not None and self._fx_rate_at is not None:
            # Keep the intrabar slot filled so fx_rate stays in its place.
            args.append(json.dumps(list(intrabar)) if intrabar else "[]")
            rate = self._fx_rate_at(self._rates_json, int(bar["time_ms"]))
            args.append(1.0 if rate is None else rate)
        elif intrabar:
            args.append(json.dumps(list(intrabar)))
        self._session.begin_bar(*args)
        self._track_levels(index)
        self._raise_order_fill_alerts()

    def _track_levels(self, index: int) -> None:
        """Moves the protective levels to a position an entry just opened.

        Args:
            index: The bar being calculated.
        """
        size = self.position_size
        held = self._held
        self._held = size
        if size == 0:
            self.position_stop = self.position_target = None
            return
        if held != 0 and (held > 0) == (size > 0):
            return
        side = "long" if size > 0 else "short"
        opened = any(
            fill["bar"] == index and not fill["exit"] and fill["id"] == side
            for fill in json.loads(self._session.read("fills"))
        )
        stop, target = self._levels.get(side, (None, None))
        self.position_stop, self.position_target = (
            (stop, target) if opened else (None, None)
        )

    def next_stage(self) -> str | None:
        """Advances a strategy's session to where the script runs next.

        Returns:
            The stage, or None once the bar has closed.
        """
        if self._session is None:
            return None
        stage: str | None = self._session.next_stage()
        self._raise_order_fill_alerts()
        return stage

    def _configure_order_alerts(self, template: str | None) -> None:
        """Sets the alert-message template the strategy's order fills raise.

        Args:
            template: The script's ``ALERT_MESSAGE``, or None for
                TradingView's default.
        """
        if self._session is None:
            return
        ticker = self.instrument_id.rsplit(":", 1)[-1]
        self._session.configure_fill_alerts(template, ticker)

    def _raise_order_fill_alerts(self) -> None:
        """Appends the order-fill alerts of the fills made since the last check.

        One alert per order, as TradingView does. A reversal raises one
        alert for both of its legs; an order with ``disable_alert`` raises
        none; the alerts render the run's ``ALERT_MESSAGE`` template.
        """
        if self._session is None:
            return
        if not self.bar.get("is_final", True) and not self.provisional_alerts:
            return
        for alert in json.loads(self._session.fill_alerts()):
            event = {
                "name": "order fill",
                # TradingView clips the message to five hundred characters
                # and falls back to the alert's name when empty.
                "message": (str(alert["message"]) or "order fill")[:500],
                "time_ms": int(alert["time_ms"]),
                "severity": "INFO",
            }
            # Keep the first event per name and time, as the Pine host's
            # result mapping does.
            if any(
                seen["name"] == event["name"]
                and seen["time_ms"] == event["time_ms"]
                for seen in self.alerts
            ):
                continue
            self.alerts.append(event)
            # Keep the newest events: alert jobs and previews act on the
            # latest bars, so a long history must not fail the run.
            if len(self.alerts) > ALERT_LIMIT:
                del self.alerts[0]

    def finish(self) -> dict[str, Any] | None:
        """Ends a strategy's broker session.

        Returns:
            The record the host verifies (declared properties, the order
            tape, the fills seen and protective levels); None for other
            roles.
        """
        if self._session is None:
            return None
        record: dict[str, Any] = json.loads(self._session.finish())
        self._session = None
        self._orders = None
        return record


class _Modules:
    """Helper modules bundled with a script, imported by their own names.

    Packages are the bundled names that prefix another one; a package
    without its own source is an empty namespace. A module runs once per
    container, registered in ``sys.modules`` as Python would, so
    ``dataclasses`` and pickling-free introspection see it.

    Attributes:
        sources: Source text by dotted module name.
        packages: Every package name, bundled or implied.
        tops: Top-level names the bundle provides.
        loaded: Modules loaded so far, by name.
    """

    def __init__(self, sources: Mapping[str, str]) -> None:
        """Indexes the bundle.

        Args:
            sources: Source text by dotted module name.
        """
        self.sources = dict(sources)
        self.packages: set[str] = set()
        for name in self.sources:
            parts = name.split(".")
            self.packages.update(
                ".".join(parts[:end]) for end in range(1, len(parts))
            )
        self.tops = {name.split(".")[0] for name in self.sources}
        self.loaded: dict[str, types.ModuleType] = {}

    def provides(self, name: str) -> bool:
        """Tells whether a dotted name is a bundled module or package.

        Args:
            name: Absolute dotted module name.

        Returns:
            True when the bundle holds it.
        """
        return name in self.sources or name in self.packages

    def load(self, name: str, hook: Any) -> types.ModuleType:
        """Loads a bundled module and its parent packages, once each.

        Args:
            name: Absolute dotted module name the bundle provides.
            hook: Import function given to every bundled module.

        Returns:
            The module.

        Raises:
            ImportError: If the bundle lacks the module.
        """
        parts = name.split(".")
        module = None
        for end in range(1, len(parts) + 1):
            current = ".".join(parts[:end])
            module = self.loaded.get(current)
            if module is None:
                if not self.provides(current):
                    raise ImportError(f"No module named {current!r}")
                module = types.ModuleType(current)
                package = current in self.packages
                if package:
                    module.__path__ = []
                module.__package__ = (
                    current if package else current.rpartition(".")[0]
                )
                module.__dict__["__builtins__"] = hook.allowed
                self.loaded[current] = module
                sys.modules[current] = module
                source = self.sources.get(current)
                if source is not None:
                    exec(  # noqa: S102 - Bundled source runs only inside the restricted runner container.
                        compile(
                            source, f"{current.replace('.', '/')}.py", "exec"
                        ),
                        module.__dict__,
                    )
                if end > 1:
                    setattr(
                        self.loaded[".".join(parts[: end - 1])],
                        parts[end - 1],
                        module,
                    )
        if module is None:
            raise ImportError(f"No module named {name!r}")
        return module


class _Importer:
    """The ``__import__`` of user source inside the runner.

    It resolves, in order, the pinned tenant libraries (``libraries``),
    the bundled helper modules (also through relative imports) and then
    the standard Python import.

    Attributes:
        libraries: Pinned library bundles by alias.
        modules: Bundled helper modules.
        cache: Loaded libraries by content hash.
        allowed: Builtins given to user modules, with this importer.
    """

    def __init__(
        self,
        libraries: Mapping[str, Any],
        modules: _Modules,
        cache: dict[str, types.ModuleType],
    ) -> None:
        """Binds the import sources of one script.

        Args:
            libraries: Pinned library bundles by alias.
            modules: Bundled helper modules.
            cache: Loaded libraries by content hash.
        """
        self.libraries = libraries
        self.modules = modules
        self.cache = cache
        self.allowed = dict(vars(builtins))
        self.allowed["__import__"] = self

    def __call__(
        self,
        name: str,
        globals_: Mapping[str, Any] | None = None,
        locals_: Mapping[str, Any] | None = None,
        fromlist: tuple[str, ...] | None = (),
        level: int = 0,
    ) -> Any:
        """Imports a module for user source.

        Args:
            name: Python module name supplied by the import statement.
            globals_: Importing module globals, optional.
            locals_: Importing scope locals, optional.
            fromlist: Requested public imported names, optional.
            level: Relative-import level, default absolute.

        Returns:
            Library namespace, bundled module or standard import result.

        Raises:
            ValueError: If an undeclared library alias is requested.
            ImportError: If a module is unavailable.
        """
        fromlist = tuple(fromlist or ())
        if level:
            package = str((globals_ or {}).get("__package__") or "")
            parts = package.split(".") if package else []
            if level - 1 >= len(parts):
                raise ImportError("attempted relative import beyond package")
            base = ".".join(parts[: len(parts) - level + 1])
            name = f"{base}.{name}" if name else base
        if name == "libraries" or name.startswith("libraries."):
            return self._library(name, fromlist)
        if name.split(".")[0] in self.modules.tops:
            module = self.modules.load(name, self)
            for item in fromlist:
                if (
                    item != "*"
                    and not hasattr(module, item)
                    and self.modules.provides(f"{name}.{item}")
                ):
                    self.modules.load(f"{name}.{item}", self)
            if fromlist:
                return module
            return self.modules.loaded[name.split(".")[0]]
        if level:
            raise ImportError(f"No module named {name!r}")
        return builtins.__import__(name, globals_, locals_, fromlist, 0)  # noqa: GPY037 - Container-only hook resolves immutable pinned imports.

    def _library(self, name: str, fromlist: tuple[str, ...]) -> Any:
        """Resolves only the importing script's pinned library aliases.

        Args:
            name: ``libraries`` or ``libraries.<alias>``.
            fromlist: Requested aliases for ``from libraries import ...``.

        Returns:
            Library namespace.

        Raises:
            ValueError: If an undeclared library alias is requested.
        """
        if name == "libraries":
            module = types.ModuleType("libraries")
            for alias in fromlist:
                if alias not in self.libraries:
                    raise ValueError("undeclared library alias")
                setattr(module, alias, _load(self.libraries[alias], self.cache))
            return module
        alias = name.split(".")[1]
        if alias not in self.libraries:
            raise ValueError("undeclared library alias")
        return _load(self.libraries[alias], self.cache)


def _load(
    bundle: dict[str, Any],
    cache: dict[str, types.ModuleType],
    modules: _Modules | None = None,
) -> types.ModuleType:
    """Loads one source module.

    Loads one source module, its bundled helper modules and its pinned
    library graph inside the container.

    Args:
        bundle: Source module with recursively resolved dependency bundles.
        cache: Modules indexed by immutable content hash, local to this run.
        modules: Helper modules shared with other scripts of the same
            container; the bundle's own ``modules`` when None.

    Returns:
        Loaded module; library objects expose their declared __all__ names.

    Raises:
        ValueError: If a library export is absent or an alias is undeclared.
        Exception: If user source fails while loading inside the container.
    """
    key = str(bundle["source_hash"])
    if key in cache:
        return cache[key]
    namespace = types.ModuleType(f"joseph_user_{key}")
    sys.modules[namespace.__name__] = namespace
    if modules is None:
        modules = _Modules(bundle.get("modules") or {})
    importer = _Importer(bundle.get("libraries", {}), modules, cache)
    namespace.__dict__["__builtins__"] = importer.allowed
    module_name = str(bundle.get("module") or "")
    namespace.__package__ = module_name.rpartition(".")[0]
    exec(  # noqa: S102 - User source runs only inside the restricted runner container.
        compile(bundle["source"], f"{bundle['script_id']}.py", "exec"),
        namespace.__dict__,
    )
    cls = _script_class(namespace, str(bundle["kind"]))
    instance = cls()
    namespace.__dict__["__script_instance__"] = instance
    if bundle["kind"] == "library":
        exports = instance.exports()
        if (
            not isinstance(exports, Mapping)
            or not exports
            or any(
                not isinstance(name, str)
                or not name.isidentifier()
                or name.startswith("_")
                for name in exports
            )
        ):
            raise ValueError(
                "library exports must map public "
                "identifiers to reusable objects"
            )
        exported = types.ModuleType(namespace.__name__)
        for name, value in exports.items():
            setattr(exported, name, value)
        namespace = exported
    cache[key] = namespace
    return namespace


def _script_class(namespace: types.ModuleType, kind: str) -> type:
    """Finds the one concrete script class a loaded source defines.

    Args:
        namespace: Loaded source module.
        kind: Declared script role.

    Returns:
        The class.

    Raises:
        ValueError: If the source defines no or several concrete subclasses
            of the role base.
    """
    base = getattr(joseph_script, kind.title())
    classes = [
        value
        for value in namespace.__dict__.values()
        if isinstance(value, type)
        and value.__module__ == namespace.__name__
        and issubclass(value, base)
        and value is not base
    ]
    if len(classes) != 1 or inspect.isabstract(classes[0]):
        raise ValueError(
            "implement exactly one concrete subclass of the selected"
            " script base"
        )
    return classes[0]


def describe(bundle: Mapping[str, Any]) -> dict[str, Any]:
    """Reads the class declarations of imported scripts without a run.

    Every script loads (module code runs, ``on_bar`` does not) with the
    shared helper modules, and its class's declarations are read with
    ``joseph_script.declarations``; the host validates them.

    Args:
        bundle: ``modules`` shared by all scripts and ``scripts``, each with
            ``script_id``, ``kind``, ``source`` and optional ``module``.

    Returns:
        ``scripts``: per script, ``declarations`` or an ``error``.
    """
    modules = _Modules(bundle.get("modules") or {})
    cache: dict[str, types.ModuleType] = {}
    described: list[dict[str, Any]] = []
    for index, script in enumerate(bundle.get("scripts") or []):
        try:
            loaded = _load(
                {**script, "source_hash": f"describe_{index}"}, cache, modules
            )
            cls = type(loaded.__dict__["__script_instance__"])
            described.append(
                {"declarations": joseph_script.declarations(cls), "error": None}
            )
        except Exception as exc:  # noqa: BLE001 - One script's failure is reported, the others still load.
            described.append(
                {
                    "declarations": None,
                    "error": f"{type(exc).__name__}: {str(exc)[:300]}",
                }
            )
    return {"scripts": described}


def evaluate(bundle: dict[str, Any]) -> dict[str, Any]:
    """Runs closed bars in order and returns display data.

    Runs closed bars in order and returns display data and simulated results.

    Args:
        bundle: Validated source/dependency bundle, closed bars and inputs.

    Returns:
        Plot series, simulated fills/equity and reproducibility statistics.

    Raises:
        Exception: If source code or its declared entry point fails.
    """
    if "describe" in bundle:
        return describe(bundle["describe"])
    if "symbols" in bundle:
        results = []
        for symbol in bundle["symbols"]:
            try:
                result = evaluate(
                    {
                        key: value
                        for key, value in bundle.items()
                        if key != "symbols"
                    }
                    | symbol
                )
                results.append(
                    {
                        "instrument_id": symbol["instrument_id"],
                        "matched": result["matched"],
                        "error": None,
                    }
                )
            except joseph_script.Unavailable as exc:
                results.append(
                    {
                        "instrument_id": symbol["instrument_id"],
                        "matched": False,
                        "error": str(exc)[:300] or "required data unavailable",
                        "unavailable": True,
                    }
                )
            except Exception as exc:  # noqa: BLE001 - One user filter failure must not discard other symbols.
                results.append(
                    {
                        "instrument_id": symbol["instrument_id"],
                        "matched": False,
                        "error": f"{type(exc).__name__}: {str(exc)[:300]}",
                    }
                )
        return {"results": results}
    module = _load(bundle, {})
    return run_instance(module.__dict__["__script_instance__"], bundle)


def run_class(cls: type, bundle: dict[str, Any]) -> dict[str, Any]:
    """Runs a trusted, already imported script class on one bundle.

    The host uses this for built-in and operator-installed plugin scripts,
    which are platform code rather than tenant source; it never executes
    source text.

    Args:
        cls: Concrete subclass of the bundle's joseph_script role.
        bundle: Kind, closed bars, inputs and simulation settings.

    Returns:
        The same result mapping as an isolated container run.

    Raises:
        ValueError: If the class does not implement the bundle's role.
    """
    base = getattr(joseph_script, str(bundle["kind"]).title())
    if (
        not isinstance(cls, type)
        or not issubclass(cls, base)
        or inspect.isabstract(cls)
    ):
        raise ValueError("script class does not implement the selected role")
    if "symbols" in bundle:
        results = []
        for symbol in bundle["symbols"]:
            try:
                result = run_class(
                    cls,
                    {
                        key: value
                        for key, value in bundle.items()
                        if key != "symbols"
                    }
                    | symbol,
                )
                results.append(
                    {
                        "instrument_id": symbol["instrument_id"],
                        "matched": result["matched"],
                        "error": None,
                    }
                )
            except joseph_script.Unavailable as exc:
                results.append(
                    {
                        "instrument_id": symbol["instrument_id"],
                        "matched": False,
                        "error": str(exc)[:300] or "required data unavailable",
                        "unavailable": True,
                    }
                )
            except Exception as exc:  # noqa: BLE001 - One filter failure must not discard other symbols.
                results.append(
                    {
                        "instrument_id": symbol["instrument_id"],
                        "matched": False,
                        "error": f"{type(exc).__name__}: {str(exc)[:300]}",
                    }
                )
        return {"results": results}
    return run_instance(cls(), bundle)


def _snapshot(state: tuple[Any, ...], *, raw: bool) -> str | bytes | None:
    """Serializes a resumable run state, or gives up on unsupported state.

    Args:
        state: Script instance, context, equity peak and drawdown.
        raw: True for trusted in-process runs, which keep plain pickle bytes
            in host memory; False for sandbox text sent back to the host.

    Returns:
        Raw pickle bytes, base64 gzip text, or None when the state cannot
        be pickled or exceeds four MB.
    """
    try:
        frozen = pickle.dumps(state, protocol=5)
    except Exception:  # noqa: BLE001 - Non-serializable user state remains runnable through full recomputation.
        return None
    if len(frozen) > 4_000_000:
        return None
    if raw:
        return frozen
    return base64.b64encode(gzip.compress(frozen)).decode()


def _restore(
    instance: Any, bundle: dict[str, Any], *, raw: bool
) -> tuple[Any, Context, float, float, str | bytes] | None:
    """Restores a checkpoint whose history is a prefix of the bundle's bars.

    Trusted in-process catalog runs exchange raw pickle bytes with the
    host's memory-only cache; sandboxes exchange base64 gzip text. Each side
    decodes only its own form, so sandbox output is never unpickled on the
    host.

    Args:
        instance: Fresh script instance; the snapshot must be of its class.
        bundle: Run input with the optional opaque ``_checkpoint``.
        raw: True to accept only raw bytes, False to accept only text.

    Returns:
        Restored instance, context, equity peak, drawdown and the token
        itself; None for no, foreign, stale or undecodable checkpoints.
    """
    token = bundle.get("_checkpoint")
    if not token or not isinstance(token, bytes if raw else str):
        return None
    try:
        frozen = (
            token
            if isinstance(token, bytes)
            else gzip.decompress(base64.b64decode(token))
        )
        restored = pickle.loads(frozen)  # noqa: S301 - Raw bytes come only from this process's trusted catalog runs; text only inside a disposable, network-isolated user-code container.
        old_instance, old_context, old_peak, old_drawdown = restored
    except Exception:  # noqa: BLE001 - Unsupported or stale checkpoints fall back to a fresh evaluation.
        return None
    if (
        type(old_instance) is not type(instance)
        or not isinstance(old_context, Context)
        or old_context.history != bundle["bars"][: len(old_context.history)]
    ):
        return None
    old_context.total_bars = len(bundle["bars"])
    old_context.extra_series = dict(bundle.get("extra_series", {}))
    old_context.periods = dict(bundle.get("periods", {}))
    old_context.provisional_alerts = bool(bundle.get("provisional_alerts"))
    return old_instance, old_context, old_peak, old_drawdown, token


def run_instance(instance: Any, bundle: dict[str, Any]) -> dict[str, Any]:
    """Evaluates one script instance over the bundle's bars in order.

    Incremental indicators explicitly opt in with INCREMENTAL=True. Their
    checkpoint precedes the last bar, so a provisional last bar is replayed
    from its prior state. Sandbox pickles are created and restored only in
    the isolated worker; trusted catalog runs (``_checkpoint_enabled`` set
    to "raw") keep raw pickle bytes in host memory instead. Unsupported
    state falls back to full recomputation.

    A strategy trades on the broker emulator; its result carries the record
    of its orders as ``backtest`` and leaves the fills, orders, equity and
    metrics to the host, which replays the orders on its own bars.

    Args:
        instance: Fresh concrete script instance for this run.
        bundle: Kind, full closed/open bars, inputs, simulation settings and
            optional opaque _checkpoint supplied by the host's private cache.

    Returns:
        Plot series, a strategy's ``backtest`` record, reproducibility
        statistics, optional opaque _checkpoint and _evaluated_bars for
        host accounting.

    Raises:
        ValueError: If a filter returns a non-boolean.
    """
    context = Context(bundle, getattr(type(instance), "PROPERTIES", None))
    peak = context.initial_equity
    drawdown = 0.0
    incremental = (
        context.kind == "indicator"
        and getattr(instance, "INCREMENTAL", False) is True
    )
    raw = bundle.get("_checkpoint_enabled") == "raw"
    resumed = _restore(instance, bundle, raw=raw) if incremental else None
    restored_token = None
    if resumed is not None:
        instance, context, peak, drawdown, restored_token = resumed
    run: Callable[[Context], None] = getattr(instance, "on_bar", lambda _: None)
    context._configure_order_alerts(
        getattr(type(instance), "ALERT_MESSAGE", None)
    )
    start = len(context.history)
    checkpoint = None
    for index in range(start, len(bundle["bars"])):
        bar = bundle["bars"][index]
        if incremental and index == len(bundle["bars"]) - 1:
            if index == start and restored_token is not None:
                # Only the last bar is new: the restored state already is
                # the snapshot before it.
                checkpoint = restored_token
            else:
                checkpoint = _snapshot(
                    (instance, context, peak, drawdown), raw=raw
                )
        context.advance(bar)
        if context.kind != "strategy":
            run(context)
            continue
        while context.next_stage() is not None:
            run(context)
    record = context.finish()
    initial = context.initial_equity
    matched = None
    if context.kind == "filter":
        matched = instance.matches(context)
        if not isinstance(matched, bool):
            raise ValueError("Filter.matches must return a boolean")
    diagnostics: dict[str, Any] = {}
    if bundle.get("_checkpoint_enabled"):
        diagnostics = {
            "_checkpoint": checkpoint,
            "_evaluated_bars": len(bundle["bars"]) - start,
        }
    metrics: dict[str, Any] = {}
    if record is not None:
        diagnostics["backtest"] = record
    else:
        metrics = {
            "initial_equity": initial,
            "final_equity": initial,
            "net_profit": 0.0,
            "return_pct": 0.0,
            "max_drawdown_pct": drawdown,
            "fill_count": 0,
            "fees": 0,
            "unfilled_intents": 0,
            "rejected_orders": 0,
        }
    return {
        **diagnostics,
        "plots": [
            {"name": name, "points": points}
            for name, points in context.plots.items()
        ],
        "fills": [],
        "orders": [],
        "position_size": 0.0,
        "matched": matched,
        "alerts": context.alerts,
        "visuals": list(context.visuals.values()),
        "bar_visuals": list(context.bar_visuals.values()),
        "plot_styles": context.plot_styles,
        "equity_curve": [],
        "metrics": metrics,
    }


CONSOLE_LINES = 200
"""Most lines a run's console keeps."""

CONSOLE_BYTES = 16_384
"""Most UTF-8 bytes, line breaks included, a run's console keeps."""

CONSOLE_LINE_CHARS = 2_000
"""Most characters one console line keeps."""


def _clean(text: str) -> str:
    """Replaces text that is not valid UTF-8, such as lone surrogates.

    Args:
        text: Any Python string.

    Returns:
        The string with unencodable characters replaced by ``?``, so every
        JSON parser accepts it.
    """
    return text.encode("utf-8", "replace").decode("utf-8")


class Console(io.TextIOBase):
    """Bounded capture of what a script prints during one run.

    The first limit reached (two hundred lines, sixteen KiB or two thousand
    characters in one line) cuts the output there and marks it truncated;
    everything printed later is dropped.

    Attributes:
        lines: Complete lines kept so far, without line breaks.
        truncated: Whether output was dropped at a limit.
    """

    def __init__(self) -> None:
        """Starts an empty console."""
        super().__init__()
        self.lines: list[str] = []
        self.truncated = False
        self._partial = ""
        self._bytes = 0

    def writable(self) -> bool:
        """Reports that the console accepts writes.

        Returns:
            Always True.
        """
        return True

    def write(self, text: str) -> int:
        """Keeps printed text within the limits.

        Args:
            text: Text the script printed.

        Returns:
            The length of ``text``: dropped output still counts as written.
        """
        if self.truncated:
            return len(text)
        *complete, self._partial = (self._partial + text).split("\n")
        for line in complete:
            self._keep(line)
        if len(self._partial) > CONSOLE_LINE_CHARS:
            self._keep(self._partial)
            self._partial = ""
        return len(text)

    def _keep(self, line: str) -> None:
        """Appends one line, or cuts the output at the first limit it hits.

        Args:
            line: One printed line without its line break.
        """
        if self.truncated:
            return
        if len(self.lines) == CONSOLE_LINES:
            self.truncated = True
            return
        line = _clean(line.removesuffix("\r"))
        if len(line) > CONSOLE_LINE_CHARS:
            line = line[:CONSOLE_LINE_CHARS]
            self.truncated = True
        encoded = line.encode()
        room = CONSOLE_BYTES - self._bytes - 1
        if len(encoded) > room:
            line = encoded[: max(room, 0)].decode(errors="ignore")
            self.truncated = True
        if room >= 0:
            self.lines.append(line)
            self._bytes += len(line.encode()) + 1

    def snapshot(self) -> dict[str, Any]:
        """Returns the ``ScriptConsole`` of everything printed so far.

        Returns:
            ``lines``, including an unfinished last line, and ``truncated``.
        """
        if self._partial and not self.truncated:
            self._keep(self._partial)
            self._partial = ""
        return {"lines": list(self.lines), "truncated": self.truncated}


def _error_text(exc: BaseException, limit: int = 400) -> str:
    """Formats an exception the way script errors are reported.

    Args:
        exc: The exception.
        limit: Most characters of its message kept.

    Returns:
        ``Type: message``.
    """
    return _clean(f"{type(exc).__name__}: {str(exc)[:limit]}")


def _character_column(line: str | None, offset: int | None) -> int:
    """Converts a 0-based UTF-8 byte offset into a 1-based character column.

    Args:
        line: Source line, or None when it is unknown.
        offset: 0-based byte offset on it, or None.

    Returns:
        The 1-based column; 1 without an offset.
    """
    if offset is None or offset < 0:
        return 1
    if line is None:
        return offset + 1
    return len(line.encode()[:offset].decode(errors="ignore")) + 1


def _entry_line(bundle: Mapping[str, Any], filename: str) -> int | None:
    """Finds the first line of the loaded script's entry method.

    Args:
        bundle: The run's bundle.
        filename: File name the script source was compiled with.

    Returns:
        The line of ``on_bar``, ``matches`` or ``exports``, or None when the
        script did not load or the method is not in its source.
    """
    module = sys.modules.get(f"joseph_user_{bundle.get('source_hash')}")
    instance = getattr(module, "__script_instance__", None)
    method = {"library": "exports", "filter": "matches"}.get(
        str(bundle.get("kind")), "on_bar"
    )
    code = getattr(getattr(type(instance), method, None), "__code__", None)
    if instance is None or code is None or code.co_filename != filename:
        return None
    return int(code.co_firstlineno)


def _innermost(
    tb: types.TracebackType | None, filename: str
) -> tuple[int, int | None, int | None, int | None] | None:
    """Finds the innermost traceback frame running a given source file.

    Reads positions from the code objects, as ``traceback`` does, without
    looking up source files on disk.

    Args:
        tb: The exception's traceback.
        filename: File name the script source was compiled with.

    Returns:
        Line, end line, start and end 0-based UTF-8 byte offsets of the
        instruction that failed (unknown parts None), or None when no frame
        runs the file.
    """
    found = None
    while tb is not None:
        code = tb.tb_frame.f_code
        if code.co_filename == filename:
            index = tb.tb_lasti // 2
            positions = list(code.co_positions())
            _, end, start_offset, end_offset = (
                positions[index]
                if 0 <= index < len(positions)
                else (None, None, None, None)
            )
            found = (tb.tb_lineno, end, start_offset, end_offset)
        tb = tb.tb_next
    return found


def diagnose(exc: BaseException, bundle: Mapping[str, Any]) -> dict[str, Any]:
    """Locates a failed run's error in the script's own source.

    A syntax error is reported where the parser stopped. Any other error
    is reported at the innermost traceback frame in the script's source, so
    a failure inside a library or the SDK points at the script line that
    called it; without such a frame, at the script's entry method, else at
    line 1.

    Args:
        exc: The run's exception.
        bundle: The run's bundle with ``script_id`` and ``source``.

    Returns:
        One ``ScriptDiagnostic`` object whose message is the error text.
    """
    filename = f"{bundle.get('script_id')}.py"
    lines = re.split("\r\n|\r|\n", str(bundle.get("source") or ""))

    def text(number: int | None) -> str | None:
        """Returns source line ``number``, or None outside the source.

        Args:
            number: 1-based line number.

        Returns:
            The line without its line break.
        """
        if number is None or not 1 <= number <= len(lines):
            return None
        return lines[number - 1]

    line: int | None = None
    column = 1
    end_line: int | None = None
    end_column: int | None = None
    if isinstance(exc, SyntaxError) and exc.filename == filename:
        line = exc.lineno
        column = exc.offset if exc.offset and exc.offset > 0 else 1
        if (exc.end_lineno or 0) >= (line or 1) and (exc.end_offset or 0) > 0:
            end_line, end_column = exc.end_lineno, exc.end_offset
    else:
        position = _innermost(exc.__traceback__, filename)
        if position is None:
            line = _entry_line(bundle, filename)
        else:
            line, end, start_offset, end_offset = position
            column = _character_column(text(line), start_offset)
            if end is not None and end_offset is not None:
                end_line = end
                end_column = _character_column(text(end), end_offset)
    if line is None or line < 1:
        line, column, end_line, end_column = 1, 1, None, None
    if end_line is not None and (end_line, end_column or 0) <= (line, column):
        end_line = end_column = None
    return {
        "severity": "error",
        "message": _error_text(exc)[:1000],
        "line": line,
        "column": column,
        "end_line": end_line,
        "end_column": end_column,
        "code": type(exc).__name__[:64],
    }


def respond(bundle: dict[str, Any]) -> dict[str, Any]:
    """Evaluates one bundle and builds the worker's reply.

    What the script prints goes to a bounded console instead of the
    protocol. A failed tenant run (a bundle with ``source``, not a
    description or scan) replies with the console so far and a diagnostic
    at the failing line of the script, and ``error`` repeats the
    diagnostic's message. A successful one returns its console with the
    result only when the host asks with ``_console``, because hosts that
    predate the console refuse unknown result fields.

    Args:
        bundle: Decoded run, describe or scan bundle.

    Returns:
        ``{"ok": True, "result"}`` or ``{"ok": False, "error"}`` with
        ``diagnostics`` and ``console`` for tenant runs.
    """
    console = Console()
    run = (
        isinstance(bundle.get("source"), str)
        and "describe" not in bundle
        and "symbols" not in bundle
    )
    try:
        with (
            contextlib.redirect_stdout(console),
            contextlib.redirect_stderr(console),
        ):
            result = evaluate(bundle)
    except Exception as exc:  # noqa: BLE001 - The container boundary reports user errors as data.
        if not run:
            return {"ok": False, "error": _error_text(exc)}
        diagnostic = diagnose(exc, bundle)
        return {
            "ok": False,
            "error": diagnostic["message"],
            "diagnostics": [diagnostic],
            "console": console.snapshot(),
        }
    if run and bundle.get("_console") is True:
        result["console"] = console.snapshot()
    return {"ok": True, "result": result}


def main() -> int:  # noqa: GPY013 - Container validation failures become a bounded JSON error reply.
    """Reads one bounded stdin frame or legacy environment bundle.

    Stdin workers wait at most five minutes for a lease before exiting.

    Returns:
        Zero with JSON output, or one with a bounded user-source error. No
        host credentials, files or execution-service connections are available.
    """
    try:
        if "--stdin" in sys.argv:
            # Idle prewarmed workers exit after five minutes if the host dies.
            signal.alarm(300)
            header = sys.stdin.buffer.read(4)
            if len(header) != 4:
                raise ValueError("missing script input frame")
            size = struct.unpack("!I", header)[0]
            if size > 8_000_000:
                raise ValueError("script input exceeds eight MB")
            data = sys.stdin.buffer.read(size)
            signal.alarm(0)
            if len(data) != size:
                raise ValueError("truncated script input frame")
        else:
            pieces = [
                os.environ.pop(f"JOSEPH_SCRIPT_INPUT_{index}")
                for index in range(
                    int(os.environ.pop("JOSEPH_SCRIPT_INPUT_COUNT"))
                )
            ]
            data = gzip.decompress(base64.b64decode("".join(pieces)))
            if len(data) > 8_000_000:
                raise ValueError("script input exceeds eight MB")
        # The console keeps user output out of the JSON protocol and bounds
        # host logs.
        reply = respond(json.loads(data))
        output = json.dumps(reply, allow_nan=False)
        if len(output.encode()) > 16_000_000:
            raise ValueError("script output exceeds sixteen megabytes")
        sys.stdout.write(output)
        return 0 if reply["ok"] else 1
    except Exception as exc:  # noqa: BLE001 - Container boundary returns user errors, never a host traceback.
        sys.stdout.write(
            json.dumps(
                {
                    "ok": False,
                    "error": f"{type(exc).__name__}: {str(exc)[:400]}",
                }
            )
        )
        return 1


if __name__ == "__main__":
    sys.exit(main())
