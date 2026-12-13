# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Host-side verification of strategy runs against authoritative candles.

Python and Rust SDK strategies trade on the broker emulator of
``joseph-backtest`` wherever their code runs, and report the record of their
orders (``backtest``): their declared properties, the tape of every command,
the fills they saw and their entries' protective levels. The host never
trusts that record's balances. ``joseph_backtest.verify``, the function the
Rust Market service calls directly, checks the tape, replays it over the
host's own bars with the properties the host resolves, refuses a run whose
fills do not reproduce, and returns the Strategy Report with the result's
summary fields. A script therefore cannot fake a fill.
"""

from __future__ import annotations

import importlib
import json
import math
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any

from joseph.domain import errors
from joseph.scripts import models

MODULE = "joseph_backtest"
"""Import name of the broker emulator extension."""

UNAVAILABLE = (
    "strategies need the joseph_backtest extension (the market engine's "
    "rust extra); install it with `uv sync --extra rust`"
)
"""Message of a strategy run without the extension."""

SUMMARY_FIELDS = (
    "fills",
    "trades",
    "orders",
    "position_size",
    "equity_curve",
    "metrics",
)
"""Result fields the host's replay fills."""


def _engine() -> Any:
    """Imports the broker emulator extension.

    Returns:
        The ``joseph_backtest`` module.

    Raises:
        errors.UnsupportedError: If the extension is not installed.
    """
    try:
        return importlib.import_module(MODULE)
    except ImportError:
        raise errors.UnsupportedError(UNAVAILABLE) from None


def magnifier_tf(chart_seconds: int) -> tuple[int, str] | None:
    """Returns the bar magnifier's timeframe of a chart bar length.

    Args:
        chart_seconds: The chart bar's length in seconds.

    Returns:
        ``(count, unit)`` with the unit one of ``"s"``, ``"m"``, ``"h"``
        or ``"d"``, as TradingView picks it; None when the chart is
        already at one second.
    """
    picked = _engine().magnifier_tf(chart_seconds)
    if picked is None:
        return None
    count, unit = picked
    return int(count), str(unit)


def run_settings(
    instrument: Mapping[str, Any], request: models.ScriptRun
) -> dict[str, Any]:
    """Resolves the broker settings of a strategy run.

    The instrument gives the tick size and minimum quantity a Pine strategy
    on it gets; the request gives its ``strategy_properties`` and the
    original ``initial_equity``, ``commission_bps``, ``slippage_bps`` and
    ``currency_rates``.

    Args:
        instrument: Contract instrument of the run.
        request: The run request.

    Returns:
        The ``strategy_settings`` sent to the script and used to verify it.
    """
    document = {
        "instrument": dict(instrument),
        "strategy_properties": request.strategy_properties,
        "initial_equity": request.initial_equity,
        "commission_bps": request.commission_bps,
        "slippage_bps": request.slippage_bps,
        "currency_rates": request.currency_rates,
    }
    return dict(json.loads(_engine().run_settings(json.dumps(document))))


def input_text(value: Any) -> str:
    """Formats an input value for the report's Properties tab.

    Args:
        value: JSON input value.

    Returns:
        Strings as they are, other values as compact JSON.
    """
    if isinstance(value, str):
        return value
    return json.dumps(value, separators=(",", ":"))


def verify(
    record: object,
    *,
    settings: Mapping[str, Any],
    bars: Sequence[Mapping[str, Any]],
    timeframe: str,
    symbol: str,
    inputs: Mapping[str, Any],
    intrabars: Sequence[Sequence[Mapping[str, Any]]] = (),
    benchmark: Mapping[str, Any] | None = None,
) -> dict[str, Any]:
    """Replays a strategy's record on the host's bars.

    Args:
        record: The ``backtest`` record the script reported.
        settings: The ``strategy_settings`` the script ran with.
        bars: Authoritative chronological OHLCV input dictionaries.
        timeframe: Bar resolution, such as "1h".
        symbol: Instrument of the run, for the Properties tab.
        inputs: Effective input values, for the Properties tab.
        intrabars: Lower-timeframe bars inside each chart bar when the
            run used the bar magnifier; empty otherwise.
        benchmark: The benchmark symbol the run names (its instrument and
            closes aligned one per bar), for the report's benchmark
            analytics; None when the run names no benchmark.

    Returns:
        ``{"strategy": <Strategy Report contract>, "summary": <fills,
        trades, orders, position_size, equity_curve and metrics>}``.

    Raises:
        errors.ValidationFailedError: If the record is missing or
            malformed, breaks the order bounds, or its fills do not
            reproduce on the host's bars.
    """
    if not isinstance(record, Mapping):
        raise errors.ValidationFailedError(
            "the strategy did not report its orders; rebuild the script "
            "runner image"
        )
    benchmark_context: dict[str, Any] | None = None
    if benchmark is not None:
        benchmark_context = {
            "instrument": str(benchmark["instrument"]),
            "closes": [float(close) for close in benchmark["closes"]],
        }
    request: dict[str, Any] = {
        "settings": dict(settings),
        "bars": [
            {
                "time_ms": int(bar["time_ms"]),
                "open": float(bar["open"]),
                "high": float(bar["high"]),
                "low": float(bar["low"]),
                "close": float(bar["close"]),
                "volume": float(bar.get("volume") or 0.0),
            }
            for bar in bars
        ],
        "timeframe": timeframe,
        "record": dict(record),
        "context": {
            "symbol": symbol,
            "timeframe": timeframe,
            "inputs": [
                {"name": name, "value": input_text(value)}
                for name, value in sorted(inputs.items())
            ],
            "benchmark": benchmark_context,
        },
    }
    if intrabars:
        request["intrabars"] = [
            [
                {
                    "time_ms": int(candle["time_ms"]),
                    "open": float(candle["open"]),
                    "high": float(candle["high"]),
                    "low": float(candle["low"]),
                    "close": float(candle["close"]),
                    "volume": float(candle.get("volume") or 0.0),
                }
                for candle in row
            ]
            for row in intrabars
        ]
    try:
        text = json.dumps(request, allow_nan=False)
    except ValueError:
        raise errors.ValidationFailedError(
            "the strategy record holds numbers that are not finite"
        ) from None
    try:
        reply = _engine().verify(text)
    except ValueError as exc:
        raise errors.ValidationFailedError(str(exc)[:500]) from None
    return dict(json.loads(reply))


def reconcile(
    result: models.ScriptResult,
    record: object,
    bars: Sequence[Mapping[str, Any]],
    request: models.ScriptRun,
    *,
    settings: Mapping[str, Any],
    inputs: Mapping[str, Any],
    intrabars: Sequence[Sequence[Mapping[str, Any]]] = (),
    benchmark: Mapping[str, Any] | None = None,
) -> models.ScriptResult:
    """Replaces a strategy result's performance with the host's replay.

    Other roles pass through unchanged.

    Args:
        result: Structurally validated script output.
        record: The ``backtest`` record the strategy reported.
        bars: Authoritative chronological OHLCV input dictionaries.
        request: The run request.
        settings: The ``strategy_settings`` the strategy ran with.
        inputs: Effective input values.
        intrabars: Lower-timeframe bars inside each chart bar when the
            run used the bar magnifier; empty otherwise.
        benchmark: The benchmark symbol the run names (its instrument and
            closes aligned one per bar), for the report's benchmark
            analytics; None when the run names no benchmark.

    Returns:
        The result with the host's fills, trades, orders, position,
        equity, metrics and Strategy Report (``strategy``).

    Raises:
        errors.ValidationFailedError: If the record does not verify or the
            replay breaks the result contract.
    """
    if result.kind != "strategy":
        return result
    outcome = verify(
        record,
        settings=settings,
        bars=bars,
        timeframe=request.tf.value,
        symbol=request.instrument_id,
        inputs=inputs,
        intrabars=intrabars,
        benchmark=benchmark,
    )
    summary = outcome["summary"]
    metrics = {
        name: float(value)
        for name, value in summary["metrics"].items()
        if math.isfinite(float(value))
    }
    try:
        update = models.ScriptResult.model_validate(
            {
                **result.model_dump(),
                **{field: summary[field] for field in SUMMARY_FIELDS},
                "metrics": metrics,
                "strategy": outcome["strategy"],
            }
        )
    except Exception as exc:  # noqa: BLE001 - Any contract break of the replay is the run's error.
        raise errors.ValidationFailedError(
            f"the strategy's replay does not fit the result contract: {exc}"[
                :500
            ]
        ) from None
    return update
