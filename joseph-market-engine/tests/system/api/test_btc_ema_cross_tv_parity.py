# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""System test: BTC 1h EMA-cross parity against the TradingView record.

Runs script ``ema-cross-10-20`` on ``binance:spot:BTCUSDT`` 1h bars from
2026-06-01 to 2026-12-10 through ``POST /v1/scripts/<id>/run`` on a live
engine process and locks the verified 319-trade multiset equality with
the TradingView strategy tester, recorded row by row in
``tv_btc_ema_cross_reference.json`` beside this file.

The engine must already listen on ``JOSEPH_ENGINE_URL`` (default
``http://127.0.0.1:8000``) and accept ``JOSEPH_ENGINE_TOKEN`` (default
``dev-engine-token``). Without a reachable engine the module skips
cleanly, so CI without one does not fail.
"""

from __future__ import annotations

import collections
import json
import os
import pathlib
from collections.abc import Iterator
from typing import Any
from typing import TypeAlias

import httpx
import pytest

TradeKey: TypeAlias = tuple[int, int, int | None, float, float | None, float]
"""The identity of one trade: direction, times, prices, quantity."""

NormalizedTrade: TypeAlias = tuple[TradeKey, float | None]
"""A normalized trade: its key plus PnL (``None`` while open)."""

SCRIPT_ID = "ema-cross-10-20"
"""The parity script's tenant slug."""

SCRIPT_SOURCE = (
    "//@version=6\n"
    'strategy("EMA 10/20 Cross", overlay=true, initial_capital=10000, '
    "default_qty_type=strategy.percent_of_equity, "
    "default_qty_value=100, pyramiding=0)\n"
    'fastLength = input.int(10, "Fast EMA length", minval=1)\n'
    'slowLength = input.int(20, "Slow EMA length", minval=2)\n'
    "fastEMA = ta.ema(close, fastLength)\n"
    "slowEMA = ta.ema(close, slowLength)\n"
    'plot(fastEMA, "EMA 10", color=color.teal)\n'
    'plot(slowEMA, "EMA 20", color=color.red)\n'
    "if ta.crossover(fastEMA, slowEMA)\n"
    '    strategy.entry("Long", strategy.long)\n'
    "if ta.crossunder(fastEMA, slowEMA)\n"
    '    strategy.entry("Short", strategy.short)'
)
"""The exact Pine source the parity record was captured from."""

WINDOW_END_MS = 1_796_860_800_000
"""The exclusive run-window end, 2026-12-10T00:00Z."""

RUN_REQUEST: dict[str, Any] = {
    "instrument_id": "binance:spot:BTCUSDT",
    "tf": "1h",
    "from_ms": 1_780_272_000_000,
    "to_ms": 1_796_860_800_000,
    "limit": 5000,
}
"""The verified window: BTCUSDT 1h from 2026-06-01 to 2026-12-10."""

EXPECTED_TRADES = 319
"""The trade count both the engine and the reference produce."""

EXPECTED_MARGIN_CALLS = 134
"""Margin-call exits recorded inside the reference list."""

PNL_TOLERANCE = 1e-4
"""Largest legal PnL gap: one unit in the fourth decimal place."""

PNL_SLACK = 1e-9
"""Binary float slack so an exact one-unit gap compares as within it."""

DIRECTIONS: dict[str, int] = {"LONG": 1, "SHORT": -1}
"""Engine direction labels mapped onto the fixture's signs."""

REFERENCE_PATH = pathlib.Path(__file__).with_name(
    "tv_btc_ema_cross_reference.json"
)
"""The committed TradingView record beside this test."""


@pytest.fixture(scope="module")
def engine() -> Iterator[httpx.Client]:
    """Yields an authenticated client for a reachable live engine.

    The module skips when nothing answers ``JOSEPH_ENGINE_URL``, so CI
    without a running engine does not fail.

    Yields:
        A client preset with the engine base URL and bearer token.
    """
    url = os.environ.get("JOSEPH_ENGINE_URL", "http://127.0.0.1:8000")
    token = os.environ.get("JOSEPH_ENGINE_TOKEN", "dev-engine-token")
    try:
        probe = httpx.get(f"{url}/health", timeout=5.0)
    except httpx.HTTPError as error:
        pytest.skip(f"no engine at {url}: {error}")
    if probe.status_code != 200:
        pytest.skip(f"engine at {url} answered {probe.status_code}")
    headers = {"Authorization": f"Bearer {token}"}
    with httpx.Client(base_url=url, headers=headers, timeout=120.0) as client:
        _ensure_script(client)
        yield client


def _ensure_script(client: httpx.Client) -> None:
    """Creates the parity script on the engine when it is missing.

    Args:
        client: Authenticated engine client.

    Raises:
        httpx.HTTPStatusError: When the engine rejects a script call.
    """
    found = client.get(f"/v1/scripts/{SCRIPT_ID}")
    if found.status_code == 404:
        client.post("/v1/scripts", json=_script_body()).raise_for_status()
        return
    found.raise_for_status()


def _script_body() -> dict[str, Any]:
    """Builds the create-script body for the parity script.

    Returns:
        The ``ScriptInput`` JSON body with the exact Pine source.
    """
    return {
        "script_id": SCRIPT_ID,
        "kind": "strategy",
        "name": "EMA 10/20 Cross",
        "source": SCRIPT_SOURCE,
        "overlay": True,
        "language": "pine",
    }


def _platform_trade(trade: dict[str, Any]) -> NormalizedTrade:
    """Normalizes one engine reply trade onto the fixture's shape.

    Args:
        trade: One entry of the run reply's ``trades`` array.

    Returns:
        The trade key and its PnL; an open trade carries ``None`` exit
        time, exit price and PnL.
    """
    direction = DIRECTIONS[str(trade["direction"])]
    entry_time = int(trade["entry_time_ms"])
    entry_price = round(float(trade["entry_price"]), 2)
    quantity = round(float(trade["quantity"]), 5)
    exit_time = trade["exit_time_ms"]
    if exit_time is None:
        key: TradeKey = (
            direction,
            entry_time,
            None,
            entry_price,
            None,
            quantity,
        )
        return (key, None)
    key = (
        direction,
        entry_time,
        int(exit_time),
        entry_price,
        round(float(trade["exit_price"]), 2),
        quantity,
    )
    return (key, round(float(trade["pnl"]), 4))


def _reference_trade(row: list[float]) -> NormalizedTrade:
    """Normalizes one recorded TradingView row onto the fixture's shape.

    Rows hold ``[entry_time_ms, exit_time_ms, direction, entry_price,
    exit_price, quantity, pnl, trade_number, is_margin_call]``. TradingView
    ends the window with the open position marked at the period end (exit
    time ``0`` on a truly open row, ``WINDOW_END_MS`` on the period-end
    mark) while the engine leaves it open, so both map to ``None`` exit
    fields.

    Args:
        row: One compact reference row.

    Returns:
        The trade key and its PnL.
    """
    direction = int(row[2])
    entry_time = int(row[0])
    entry_price = round(float(row[3]), 2)
    quantity = round(float(row[5]), 5)
    exit_time = row[1]
    if exit_time == 0 or exit_time >= WINDOW_END_MS:
        key: TradeKey = (
            direction,
            entry_time,
            None,
            entry_price,
            None,
            quantity,
        )
        return (key, None)
    key = (
        direction,
        entry_time,
        int(exit_time),
        entry_price,
        round(float(row[4]), 2),
        quantity,
    )
    return (key, round(float(row[6]), 4))


def _pnls_close(got: float | None, want: float | None) -> bool:
    """Reports whether two PnL values agree within the rounding band.

    TradingView and the engine total the same fills with independent
    float arithmetic and the fixture rounds PnL to four decimals, so two
    values of one trade can land on opposite sides of a rounding
    midpoint, so their rounded forms differ by exactly one unit in the
    fourth decimal; ``PNL_SLACK`` absorbs the binary float error of that
    exact gap (worst raw gap observed: 7.2e-05).

    Args:
        got: The engine's PnL for one trade.
        want: The reference's PnL for the same trade.

    Returns:
        True when both are ``None`` or within ``PNL_TOLERANCE``.
    """
    if got is None or want is None:
        return got is None and want is None
    return abs(got - want) <= PNL_TOLERANCE + PNL_SLACK


def test_btc_ema_cross_run_matches_tradingview_reference(
    engine: httpx.Client,
) -> None:
    """Locks the verified 319-trade BTC parity through the run path."""
    rows: list[list[float]] = json.loads(
        REFERENCE_PATH.read_text(encoding="utf-8")
    )
    assert len(rows) == EXPECTED_TRADES
    margin_calls = 0
    for row in rows:
        if row[8] == 1:
            margin_calls += 1
    assert margin_calls == EXPECTED_MARGIN_CALLS

    response = engine.post(f"/v1/scripts/{SCRIPT_ID}/run", json=RUN_REQUEST)
    assert response.status_code == 200, response.text
    trades: list[dict[str, Any]] = response.json()["trades"]
    assert len(trades) == EXPECTED_TRADES

    platform = [_platform_trade(trade) for trade in trades]
    recorded = [_reference_trade(row) for row in rows]
    platform_keys = collections.Counter(item[0] for item in platform)
    recorded_keys = collections.Counter(item[0] for item in recorded)
    assert platform_keys == recorded_keys, (
        f"engine-only trades: {(platform_keys - recorded_keys).most_common(3)}"
        f"; TV-only trades: {(recorded_keys - platform_keys).most_common(3)}"
    )

    recorded_pnl: dict[TradeKey, float | None] = {}
    for key, pnl in recorded:
        recorded_pnl[key] = pnl
    assert len(recorded_pnl) == len(recorded)
    mismatches: list[str] = []
    for key, pnl in platform:
        if not _pnls_close(pnl, recorded_pnl[key]):
            mismatches.append(f"{key}: engine {pnl} vs TV {recorded_pnl[key]}")
    assert not mismatches, (
        f"{len(mismatches)} pnl mismatches: {'; '.join(mismatches[:5])}"
    )
