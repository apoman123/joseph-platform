# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Parity of the classic indicators against TradingMCP's vectorized math.

Each incremental class in ``joseph.scripts.classic._indicators`` is checked
bar by bar against a direct port of TradingMCP's ``indicators_calc.py``
(the ``calc_*`` functions below), so a ported strategy signals on exactly
the bars the TradingMCP backtest it replaces would.
"""

from __future__ import annotations

import math
import random
from typing import Any

from joseph.scripts.classic import _indicators

TOL = 1e-9
"""Absolute tolerance for a parity comparison."""


def calc_ema(closes: list[float], period: int) -> list[float | None]:
    """Computes TradingMCP's SMA-seeded exponential moving average.

    Args:
        closes: The closing prices.
        period: Seeding and smoothing length.

    Returns:
        The EMA per bar, None while warm.
    """
    result: list[float | None] = [None] * len(closes)
    if len(closes) < period:
        return result
    k = 2 / (period + 1)
    result[period - 1] = sum(closes[:period]) / period
    for i in range(period, len(closes)):
        previous = result[i - 1]
        assert previous is not None
        result[i] = closes[i] * k + previous * (1 - k)
    return result


def calc_sma(closes: list[float], period: int) -> list[float | None]:
    """Computes TradingMCP's simple moving average.

    Args:
        closes: The closing prices.
        period: Lookback length.

    Returns:
        The mean per bar, None while warm.
    """
    result: list[float | None] = [None] * len(closes)
    for i in range(period - 1, len(closes)):
        result[i] = sum(closes[i - period + 1 : i + 1]) / period
    return result


def calc_rsi(closes: list[float], period: int) -> list[float | None]:
    """Computes TradingMCP's Wilder relative strength index.

    Args:
        closes: The closing prices.
        period: RSI length.

    Returns:
        The RSI per bar, None while warm.
    """
    result: list[float | None] = [None] * len(closes)
    if len(closes) < period + 1:
        return result
    gains = []
    losses = []
    for i in range(1, period + 1):
        diff = closes[i] - closes[i - 1]
        gains.append(max(diff, 0))
        losses.append(max(-diff, 0))
    avg_gain = sum(gains) / period
    avg_loss = sum(losses) / period
    result[period] = (
        100.0 if avg_loss == 0 else 100 - 100 / (1 + avg_gain / avg_loss)
    )
    for i in range(period + 1, len(closes)):
        diff = closes[i] - closes[i - 1]
        avg_gain = (avg_gain * (period - 1) + max(diff, 0)) / period
        avg_loss = (avg_loss * (period - 1) + max(-diff, 0)) / period
        result[i] = (
            100.0 if avg_loss == 0 else 100 - 100 / (1 + avg_gain / avg_loss)
        )
    return result


def calc_atr(
    highs: list[float], lows: list[float], closes: list[float], period: int
) -> list[float | None]:
    """Computes TradingMCP's Wilder average true range.

    Args:
        highs: The bar highs.
        lows: The bar lows.
        closes: The bar closes.
        period: ATR length.

    Returns:
        The ATR per bar, None while warm.
    """
    n = len(closes)
    result: list[float | None] = [None] * n
    if n < period + 1:
        return result
    trs = []
    for i in range(1, n):
        trs.append(
            max(
                highs[i] - lows[i],
                abs(highs[i] - closes[i - 1]),
                abs(lows[i] - closes[i - 1]),
            )
        )
    atr = sum(trs[:period]) / period
    result[period] = atr
    for i in range(period + 1, n):
        atr = (atr * (period - 1) + trs[i - 1]) / period
        result[i] = atr
    return result


def calc_bollinger(
    closes: list[float], period: int, mult: float
) -> dict[str, list[float | None]]:
    """Computes TradingMCP's population-standard-deviation Bollinger bands.

    Args:
        closes: The closing prices.
        period: Lookback length.
        mult: Band width in standard deviations.

    Returns:
        The middle, upper and lower bands per bar.
    """
    middle = calc_sma(closes, period)
    upper: list[float | None] = [None] * len(closes)
    lower: list[float | None] = [None] * len(closes)
    for i in range(period - 1, len(closes)):
        window = closes[i - period + 1 : i + 1]
        mean = middle[i]
        assert mean is not None
        variance = sum((x - mean) ** 2 for x in window) / period
        spread = mult * math.sqrt(variance)
        upper[i] = mean + spread
        lower[i] = mean - spread
    return {"upper": upper, "middle": middle, "lower": lower}


def calc_macd(
    closes: list[float], fast: int, slow: int, signal: int
) -> dict[str, list[float | None]]:
    """Computes TradingMCP's MACD line and signal line.

    Args:
        closes: The closing prices.
        fast: Fast EMA length.
        slow: Slow EMA length.
        signal: Signal EMA length over the MACD line.

    Returns:
        The MACD and signal lines per bar.
    """
    ema_fast = calc_ema(closes, fast)
    ema_slow = calc_ema(closes, slow)
    macd: list[float | None] = [None] * len(closes)
    for i in range(len(closes)):
        f_val = ema_fast[i]
        s_val = ema_slow[i]
        if f_val is not None and s_val is not None:
            macd[i] = f_val - s_val
    sig: list[float | None] = [None] * len(closes)
    values = [(i, v) for i, v in enumerate(macd) if v is not None]
    if len(values) >= signal:
        only = [v for _, v in values]
        seeded = calc_ema(only, signal)
        for j, (orig, _) in enumerate(values):
            sig[orig] = seeded[j]
    return {"macd": macd, "signal": sig}


def calc_supertrend(
    highs: list[float], lows: list[float], closes: list[float], period: int
) -> list[int | None]:
    """Computes TradingMCP's band-adjusted Supertrend direction.

    Args:
        highs: The bar highs.
        lows: The bar lows.
        closes: The bar closes.
        period: ATR length feeding the bands.

    Returns:
        The direction (1 or -1) per bar, None while warm.
    """
    atr = calc_atr(highs, lows, closes, period)
    direction: list[int | None] = [None] * len(closes)
    prev_upper: float | None = None
    prev_lower: float | None = None
    prev_dir: int | None = None
    for i in range(1, len(closes)):
        a = atr[i]
        if a is None:
            continue
        mid = (highs[i] + lows[i]) / 2.0
        upper = mid + 3.0 * a
        lower = mid - 3.0 * a
        if prev_upper is not None and prev_lower is not None:
            if closes[i - 1] < prev_upper:
                upper = min(upper, prev_upper)
            if closes[i - 1] > prev_lower:
                lower = max(lower, prev_lower)
        if prev_dir is None:
            direction[i] = 1 if closes[i] > upper else -1
        elif prev_dir == 1:
            direction[i] = 1 if closes[i] >= lower else -1
        else:
            direction[i] = -1 if closes[i] <= upper else 1
        prev_upper = upper
        prev_lower = lower
        prev_dir = direction[i]
    return direction


def calc_donchian_prior(
    highs: list[float], lows: list[float], period: int
) -> tuple[list[float | None], list[float | None]]:
    """Computes the prior-window Donchian channel a breakout compares to.

    Args:
        highs: The bar highs.
        lows: The bar lows.
        period: Channel length.

    Returns:
        Per bar, the previous window's upper and lower channel.
    """
    n = len(highs)
    upper: list[float | None] = [None] * n
    lower: list[float | None] = [None] * n
    for i in range(period - 1, n):
        upper[i] = max(highs[i - period + 1 : i + 1])
        lower[i] = min(lows[i - period + 1 : i + 1])
    prior_up: list[float | None] = [None, *upper[:-1]]
    prior_lo: list[float | None] = [None, *lower[:-1]]
    return prior_up, prior_lo


def _series(n: int, seed: int) -> list[tuple[float, float, float]]:
    """Builds a deterministic pseudo-random (high, low, close) series.

    Args:
        n: Number of bars.
        seed: Random seed.

    Returns:
        The bars, oldest first.
    """
    rnd = random.Random(seed)
    out: list[tuple[float, float, float]] = []
    price = 100.0
    for _ in range(n):
        price *= 1 + rnd.uniform(-0.03, 0.03)
        out.append((price * 1.01, price * 0.99, price))
    return out


def _close_eq(a: float | None, b: float | None) -> bool:
    """Tells whether two optional values match within tolerance.

    Args:
        a: The incremental value.
        b: The reference value.

    Returns:
        True when both are None or within ``TOL``.
    """
    if a is None and b is None:
        return True
    if a is None or b is None:
        return False
    return abs(a - b) < TOL


def _assert_close(
    got: list[float | None], want: list[float | None], label: str
) -> None:
    """Asserts two equal-length series match within tolerance.

    Args:
        got: The incremental values.
        want: The reference values.
        label: A name for the failure message.
    """
    assert all(_close_eq(g, w) for g, w in zip(got, want, strict=True)), label


def test_ema_parity() -> None:
    """The incremental EMA matches the SMA-seeded vectorized one."""
    for seed in (1, 2):
        for n in (5, 40):
            closes = [c for (_, _, c) in _series(n, seed)]
            for period in (5, 20):
                ema = _indicators.Ema(period)
                got = [ema.add(c) for c in closes]
                want = calc_ema(closes, period)
                _assert_close(got, want, f"ema {seed} {n} {period}")


def test_sma_parity() -> None:
    """The incremental SMA matches the rolling vectorized one."""
    closes = [c for (_, _, c) in _series(40, 3)]
    sma = _indicators.Sma(20)
    got = [sma.add(c) for c in closes]
    _assert_close(got, calc_sma(closes, 20), "sma")


def test_rsi_parity() -> None:
    """The incremental Wilder RSI matches the vectorized one."""
    closes = [c for (_, _, c) in _series(60, 4)]
    rsi = _indicators.Rsi(14)
    got = [rsi.add(c) for c in closes]
    _assert_close(got, calc_rsi(closes, 14), "rsi")


def test_atr_parity() -> None:
    """The incremental Wilder ATR matches the vectorized one."""
    bars = _series(60, 5)
    highs = [h for (h, _, _) in bars]
    lows = [lo for (_, lo, _) in bars]
    closes = [c for (_, _, c) in bars]
    atr = _indicators.Atr(14)
    got = [atr.add(h, lo, c) for (h, lo, c) in bars]
    _assert_close(got, calc_atr(highs, lows, closes, 14), "atr")


def test_bollinger_parity() -> None:
    """The incremental Bollinger bands match the population-std ones."""
    closes = [c for (_, _, c) in _series(60, 6)]
    bb = _indicators.Bollinger(20, 2.0)
    got: list[tuple[Any, Any, Any]] = []
    for c in closes:
        bb.add(c)
        got.append((bb.middle, bb.upper, bb.lower))
    want = calc_bollinger(closes, 20, 2.0)
    for i in range(len(closes)):
        assert _close_eq(got[i][0], want["middle"][i])
        assert _close_eq(got[i][1], want["upper"][i])
        assert _close_eq(got[i][2], want["lower"][i])


def test_macd_parity() -> None:
    """The incremental MACD line and signal match the vectorized ones."""
    closes = [c for (_, _, c) in _series(80, 7)]
    macd = _indicators.Macd(12, 26, 9)
    got_line: list[float | None] = []
    got_sig: list[float | None] = []
    for c in closes:
        macd.add(c)
        got_line.append(macd.macd)
        got_sig.append(macd.signal)
    want = calc_macd(closes, 12, 26, 9)
    _assert_close(got_line, want["macd"], "macd line")
    _assert_close(got_sig, want["signal"], "macd signal")


def test_supertrend_parity() -> None:
    """The incremental Supertrend direction matches the vectorized one."""
    bars = _series(80, 8)
    highs = [h for (h, _, _) in bars]
    lows = [lo for (_, lo, _) in bars]
    closes = [c for (_, _, c) in bars]
    st = _indicators.Supertrend(10, 3.0)
    got = [st.add(h, lo, c) for (h, lo, c) in bars]
    want = calc_supertrend(highs, lows, closes, 10)
    assert got == want


def test_donchian_prior_window_parity() -> None:
    """The Donchian channel is the prior window's, never the bar's own."""
    bars = _series(60, 9)
    highs = [h for (h, _, _) in bars]
    lows = [lo for (_, lo, _) in bars]
    don = _indicators.Donchian(20)
    got_up: list[float | None] = []
    got_lo: list[float | None] = []
    for h, lo, _ in bars:
        don.add(h, lo)
        got_up.append(don.upper)
        got_lo.append(don.lower)
    want_up, want_lo = calc_donchian_prior(highs, lows, 20)
    _assert_close(got_up, want_up, "upper")
    _assert_close(got_lo, want_lo, "lower")
