# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Incremental indicator state for the classic strategy library.

Each class feeds one bar at a time and returns the indicator's value for
that bar, or ``None`` while it is still warm. The formulas mirror
TradingMCP's ``indicators_calc.py`` exactly -- SMA-seeded EMAs, Wilder
smoothing for RSI and ATR, population-standard-deviation Bollinger bands,
the band-adjusted Supertrend and the prior-window Donchian channel -- so a
ported strategy signals on the same bars as the TradingMCP backtest it is
porting. They are pure Python and standard-library only, like the built-in
strategies' own indicator helpers.
"""

from __future__ import annotations

import collections
import math


class WilderAverage:
    """Wilder's running average, seeded with the mean of its first values.

    Attributes:
        length: Smoothing length, at least one.
        value: The current average; None until ``length`` values arrived.
    """

    def __init__(self, length: int) -> None:
        """Starts without values.

        Args:
            length: Smoothing length, at least one.
        """
        self.length = int(length)
        self.value: float | None = None
        self._seed: list[float] = []

    def add(self, value: float) -> float | None:
        """Adds one value and returns the updated average.

        Args:
            value: The next value.

        Returns:
            The average, or None while still seeding.
        """
        if self.value is None:
            self._seed.append(value)
            if len(self._seed) == self.length:
                self.value = sum(self._seed) / self.length
                self._seed = []
            return self.value
        self.value += (value - self.value) / self.length
        return self.value


class Ema:
    """Exponential moving average seeded with the SMA of its first values.

    Mirrors TradingMCP's ``calc_ema``: the first ``period`` closes seed the
    average, and every later close updates it with
    ``close * k + previous * (1 - k)`` for ``k = 2 / (period + 1)``.

    Attributes:
        period: Seeding and smoothing length, at least one.
        value: The current EMA; None until ``period`` closes arrived.
    """

    def __init__(self, period: int) -> None:
        """Starts without closes.

        Args:
            period: Seeding and smoothing length, at least one.
        """
        self.period = int(period)
        self.value: float | None = None
        self._k = 2.0 / (self.period + 1)
        self._seed: list[float] = []

    def add(self, close: float) -> float | None:
        """Adds one close and returns the updated EMA.

        Args:
            close: The next closing price.

        Returns:
            The EMA, or None while still seeding.
        """
        if self.value is None:
            self._seed.append(close)
            if len(self._seed) == self.period:
                self.value = sum(self._seed) / self.period
                self._seed = []
            return self.value
        self.value = close * self._k + self.value * (1.0 - self._k)
        return self.value


class Sma:
    """Simple moving average of the last ``period`` closes.

    Attributes:
        period: Lookback length, at least one.
        value: The current mean; None until ``period`` closes arrived.
    """

    def __init__(self, period: int) -> None:
        """Starts empty.

        Args:
            period: Lookback length, at least one.
        """
        self.period = int(period)
        self._window: collections.deque[float] = collections.deque(
            maxlen=self.period
        )
        self.value: float | None = None

    def add(self, close: float) -> float | None:
        """Adds one close and returns the updated mean.

        Args:
            close: The next closing price.

        Returns:
            The mean, or None while the window is not yet full.
        """
        self._window.append(close)
        if len(self._window) < self.period:
            return None
        self.value = sum(self._window) / self.period
        return self.value


class Rsi:
    """Wilder's relative strength index of a close series.

    Mirrors TradingMCP's ``calc_rsi``: the first RSI appears once ``period``
    price changes have seeded the average gain and loss, then both smooth
    with Wilder's recursion.

    Attributes:
        value: The current RSI; None until ``period + 1`` closes arrived.
    """

    def __init__(self, period: int) -> None:
        """Starts without prices.

        Args:
            period: RSI length, at least one.
        """
        self._gains = WilderAverage(period)
        self._losses = WilderAverage(period)
        self._previous: float | None = None
        self.value: float | None = None

    def add(self, close: float) -> float | None:
        """Adds one close and returns the updated RSI.

        Args:
            close: The next closing price.

        Returns:
            The RSI, or None while still seeding.
        """
        if self._previous is not None:
            change = close - self._previous
            up = self._gains.add(max(change, 0.0))
            down = self._losses.add(max(-change, 0.0))
            if up is not None and down is not None:
                self.value = (
                    100.0 if down == 0 else 100.0 - 100.0 / (1.0 + up / down)
                )
        self._previous = close
        return self.value


class Atr:
    """Wilder's average true range, skipping the first bar.

    Mirrors TradingMCP's ``calc_atr``: the first true range needs a previous
    close, so bar zero contributes none, and the first ATR is the mean of
    the next ``period`` true ranges.

    Attributes:
        value: The current ATR; None until ``period + 1`` bars arrived.
    """

    def __init__(self, period: int) -> None:
        """Starts without bars.

        Args:
            period: ATR length, at least one.
        """
        self._average = WilderAverage(period)
        self._previous_close: float | None = None
        self.value: float | None = None

    def add(self, high: float, low: float, close: float) -> float | None:
        """Adds one bar and returns the updated ATR.

        Args:
            high: The bar high.
            low: The bar low.
            close: The bar close.

        Returns:
            The ATR, or None while still seeding.
        """
        if self._previous_close is None:
            self._previous_close = close
            return None
        true_range = high - low
        true_range = max(
            true_range,
            abs(high - self._previous_close),
            abs(low - self._previous_close),
        )
        self._previous_close = close
        self.value = self._average.add(true_range)
        return self.value


class Bollinger:
    """Bollinger bands over the last ``period`` closes.

    Mirrors TradingMCP's ``calc_bollinger``: the middle is the SMA and the
    bands sit ``mult`` population standard deviations from it.

    Attributes:
        period: Lookback length, at least one.
        mult: Band width in standard deviations.
        middle: The current middle band; None while warm.
        upper: The current upper band; None while warm.
        lower: The current lower band; None while warm.
    """

    def __init__(self, period: int, mult: float) -> None:
        """Starts empty.

        Args:
            period: Lookback length, at least one.
            mult: Band width in standard deviations.
        """
        self.period = int(period)
        self.mult = float(mult)
        self._window: collections.deque[float] = collections.deque(
            maxlen=self.period
        )
        self.middle: float | None = None
        self.upper: float | None = None
        self.lower: float | None = None

    def add(self, close: float) -> None:
        """Adds one close and updates the bands.

        Args:
            close: The next closing price.

        Returns:
            None; read ``middle``, ``upper`` and ``lower``.
        """
        self._window.append(close)
        if len(self._window) < self.period:
            self.middle = None
            self.upper = None
            self.lower = None
            return
        mean = sum(self._window) / self.period
        variance = sum((x - mean) ** 2 for x in self._window) / self.period
        spread = self.mult * math.sqrt(variance)
        self.middle = mean
        self.upper = mean + spread
        self.lower = mean - spread


class Macd:
    """Moving average convergence divergence with its signal line.

    Mirrors TradingMCP's ``calc_macd``: the MACD line is the fast EMA minus
    the slow EMA, and the signal is an SMA-seeded EMA of the MACD line over
    the bars where the line exists.

    Attributes:
        macd: The current MACD line; None until both EMAs are warm.
        signal: The current signal line; None until the signal EMA is warm.
        histogram: MACD minus signal; None until both exist.
    """

    def __init__(self, fast: int, slow: int, signal: int) -> None:
        """Starts without closes.

        Args:
            fast: Fast EMA length.
            slow: Slow EMA length.
            signal: Signal EMA length over the MACD line.
        """
        self._fast = Ema(fast)
        self._slow = Ema(slow)
        self._signal = Ema(signal)
        self.macd: float | None = None
        self.signal: float | None = None
        self.histogram: float | None = None

    def add(self, close: float) -> None:
        """Adds one close and updates the MACD line, signal and histogram.

        Args:
            close: The next closing price.

        Returns:
            None; read ``macd``, ``signal`` and ``histogram``.
        """
        fast = self._fast.add(close)
        slow = self._slow.add(close)
        self.macd = None
        self.signal = None
        self.histogram = None
        if fast is None or slow is None:
            return
        line = fast - slow
        self.macd = line
        signal = self._signal.add(line)
        self.signal = signal
        if signal is not None:
            self.histogram = line - signal


class Supertrend:
    """The Supertrend direction, ATR bands adjusted so they never widen.

    Mirrors TradingMCP's ``calc_supertrend``: the bands sit ``mult`` ATRs
    from the midpoint, clamped against the previous bands, and the direction
    flips when the close crosses a band.

    Attributes:
        direction: The current direction (1 bullish, -1 bearish), None while
            the ATR is still warm.
    """

    def __init__(self, atr_period: int, multiplier: float) -> None:
        """Starts without bars.

        Args:
            atr_period: ATR length feeding the bands.
            multiplier: Band width in ATRs.
        """
        self._atr = Atr(atr_period)
        self._mult = float(multiplier)
        self._prev_upper: float | None = None
        self._prev_lower: float | None = None
        self._prev_dir: int | None = None
        self._prev_close: float | None = None
        self.direction: int | None = None

    def add(self, high: float, low: float, close: float) -> int | None:
        """Adds one bar and returns the updated direction.

        Args:
            high: The bar high.
            low: The bar low.
            close: The bar close.

        Returns:
            The direction (1 or -1), or None while the ATR is warm.
        """
        atr = self._atr.add(high, low, close)
        direction: int | None = None
        if atr is not None:
            mid = (high + low) / 2.0
            upper = mid + self._mult * atr
            lower = mid - self._mult * atr
            if (
                self._prev_upper is not None
                and self._prev_lower is not None
                and self._prev_close is not None
            ):
                if self._prev_close < self._prev_upper:
                    upper = min(upper, self._prev_upper)
                if self._prev_close > self._prev_lower:
                    lower = max(lower, self._prev_lower)
            if self._prev_dir is None:
                direction = 1 if close > upper else -1
            elif self._prev_dir == 1:
                direction = 1 if close >= lower else -1
            else:
                direction = -1 if close <= upper else 1
            self._prev_upper = upper
            self._prev_lower = lower
            self._prev_dir = direction
        self._prev_close = close
        self.direction = direction
        return direction


class Donchian:
    """The Donchian channel of the ``period`` bars before the current one.

    Mirrors TradingMCP's breakout semantics: a bar is compared against the
    channel formed by the prior window, never its own bar (a value cannot
    exceed a maximum that contains it).

    Attributes:
        period: Channel length, at least one.
        upper: The prior window's highest high; None while warm.
        lower: The prior window's lowest low; None while warm.
    """

    def __init__(self, period: int) -> None:
        """Starts empty.

        Args:
            period: Channel length, at least one.
        """
        self.period = int(period)
        self._highs: collections.deque[float] = collections.deque(
            maxlen=self.period
        )
        self._lows: collections.deque[float] = collections.deque(
            maxlen=self.period
        )
        self.upper: float | None = None
        self.lower: float | None = None

    def add(self, high: float, low: float) -> None:
        """Adds one bar and updates the prior-window channel.

        Args:
            high: The current bar high.
            low: The current bar low.

        Returns:
            None; read ``upper`` and ``lower`` for the prior window.
        """
        full = len(self._highs) == self.period
        self.upper = max(self._highs) if full else None
        self.lower = min(self._lows) if full else None
        self._highs.append(high)
        self._lows.append(low)
