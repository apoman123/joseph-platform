# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The nine classic TradingMCP strategies as platform strategy scripts.

Each class ports one TradingMCP backtest strategy's entry and exit rules
exactly -- same indicator formulas (see :mod:`._indicators`), same
thresholds, same warmup -- onto the platform's broker emulator through
``ctx.strategy``. They are long-only and trade one position at a time:
they enter while flat on the entry signal and close while long on the
exit signal, mirroring TradingMCP's ``position is None`` state machine.

The broker fills a queued order on the next bar's open (TradingView's
rule), where TradingMCP priced the signal bar's own close; the signal bars
are identical, the fill prices differ by that one bar. Costs are run
settings, not declared here: the compare and walk-forward services pass
TradingMCP's commission and slippage defaults.

Strategy ids carry a ``classic_`` prefix so they never collide with a
built-in; the mapping from the TradingMCP keys is documented in
:mod:`.``__init__``.
"""

from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING
from typing import Any
from typing import ClassVar

import joseph_script
from joseph.scripts.classic import _indicators

if TYPE_CHECKING:
    from joseph.scripts import worker


class _ClassicLong:
    """Long-only position handling shared by the classic strategies.

    The position flag mirrors TradingMCP's ``position is not None`` check,
    so the strategies signal on the same bars as the backtests they port;
    the broker fills the queued orders. Sizing is percent of equity so a
    run compounds like TradingMCP's full-capital trades, and the broker
    leaves room for the entry commission. This is a plain mixin: each
    classic strategy pairs it with ``joseph_script.Strategy``.

    Attributes:
        in_position: Whether the strategy believes it is long, set when an
            entry is queued and cleared when a close is.
        PROPERTIES: The broker properties every classic strategy runs
            with: full-equity sizing, TradingMCP's 10,000 capital and no
            margin check, so a run never rejects an entry the way a
            gap-up fill against a 100% margin would.
    """

    in_position: bool = False

    PROPERTIES: ClassVar[Mapping[str, Any]] = {
        "default_qty_type": "percent_of_equity",
        "default_qty_value": 100.0,
        "initial_capital": 10000.0,
        "margin_long": 0.0,
        "margin_short": 0.0,
    }

    def _open(self, ctx: worker.Context, comment: str) -> None:
        """Queues the long entry and marks the position open.

        Args:
            ctx: Script context.
            comment: Fill comment naming the entry signal.
        """
        self.in_position = True
        ctx.strategy.entry("Long", "long", comment=comment)

    def _close(self, ctx: worker.Context, comment: str) -> None:
        """Queues the close and marks the strategy flat.

        Args:
            ctx: Script context.
            comment: Fill comment naming the exit signal.
        """
        self.in_position = False
        ctx.strategy.close_all(comment=comment)


class ClassicRsi(_ClassicLong, joseph_script.Strategy):
    """RSI oversold/overbought reversal, ported from TradingMCP ``rsi``.

    Enters while flat when the RSI falls below the oversold threshold and
    closes while long when it rises above the overbought threshold.

    Attributes:
        rsi: The Wilder RSI of closes; None until the first bar builds it.
    """

    ID = "classic_rsi"
    TITLE = "Classic RSI Reversal"
    SHORT_TITLE = "Classic RSI"
    DESCRIPTION = (
        "TradingMCP rsi port: long when RSI drops below oversold, flat "
        "when it rises above overbought."
    )
    CATEGORY = "Classic"
    INPUTS: ClassVar[Mapping[str, joseph_script.Input]] = {
        "period": joseph_script.Input(
            14,
            title="RSI period",
            minimum=2,
            maximum=200,
            step=1,
            kind="int",
        ),
        "oversold": joseph_script.Input(
            40,
            title="Oversold",
            minimum=0,
            maximum=100,
            kind="float",
        ),
        "overbought": joseph_script.Input(
            60,
            title="Overbought",
            minimum=0,
            maximum=100,
            kind="float",
        ),
    }

    def __init__(self) -> None:
        """Starts without an RSI."""
        super().__init__()
        self.rsi: _indicators.Rsi | None = None

    def on_bar(self, ctx: worker.Context) -> None:
        """Trades the RSI rule on this closed bar.

        Args:
            ctx: Script context.
        """
        if self.rsi is None:
            self.rsi = _indicators.Rsi(int(ctx.input("period")))
        value = self.rsi.add(float(ctx.bar["close"]))
        if value is None:
            return
        oversold = float(ctx.input("oversold"))
        overbought = float(ctx.input("overbought"))
        if not self.in_position and value < oversold:
            self._open(ctx, f"RSI {value:.1f} below {oversold:.0f}")
        elif self.in_position and value > overbought:
            self._close(ctx, f"RSI {value:.1f} above {overbought:.0f}")


class ClassicBollinger(_ClassicLong, joseph_script.Strategy):
    """Bollinger band mean reversion, ported from TradingMCP ``bollinger``.

    Enters while flat when the close drops below the lower band and closes
    while long when it rises above the middle band.

    Attributes:
        bb: The Bollinger bands of closes; None until the first bar builds
            them.
    """

    ID = "classic_bollinger"
    TITLE = "Classic Bollinger Reversion"
    SHORT_TITLE = "Classic BB"
    DESCRIPTION = (
        "TradingMCP bollinger port: long below the lower band, flat above "
        "the middle band."
    )
    CATEGORY = "Classic"
    INPUTS: ClassVar[Mapping[str, joseph_script.Input]] = {
        "period": joseph_script.Input(
            20,
            title="Period",
            minimum=2,
            maximum=200,
            step=1,
            kind="int",
        ),
        "std_mult": joseph_script.Input(
            2.0,
            title="Std mult",
            minimum=0.1,
            maximum=10.0,
            kind="float",
        ),
    }

    def __init__(self) -> None:
        """Starts without bands."""
        super().__init__()
        self.bb: _indicators.Bollinger | None = None

    def on_bar(self, ctx: worker.Context) -> None:
        """Trades the Bollinger rule on this closed bar.

        Args:
            ctx: Script context.
        """
        if self.bb is None:
            self.bb = _indicators.Bollinger(
                int(ctx.input("period")), float(ctx.input("std_mult"))
            )
        close = float(ctx.bar["close"])
        self.bb.add(close)
        if self.bb.lower is None or self.bb.middle is None:
            return
        if not self.in_position and close < self.bb.lower:
            self._open(ctx, "close below lower band")
        elif self.in_position and close > self.bb.middle:
            self._close(ctx, "close above middle band")


class ClassicMacd(_ClassicLong, joseph_script.Strategy):
    """MACD crossover, ported from TradingMCP ``macd``.

    Enters while flat when the MACD line crosses above its signal and
    closes while long when it crosses below.

    Attributes:
        macd: The MACD indicator; None until the first bar builds it.
        prev_macd: The previous bar's MACD line; None while warm.
        prev_signal: The previous bar's signal line; None while warm.
    """

    ID = "classic_macd"
    TITLE = "Classic MACD Cross"
    SHORT_TITLE = "Classic MACD"
    DESCRIPTION = (
        "TradingMCP macd port: long on a MACD bull cross, flat on a bear cross."
    )
    CATEGORY = "Classic"
    INPUTS: ClassVar[Mapping[str, joseph_script.Input]] = {
        "fast": joseph_script.Input(
            12,
            title="Fast EMA",
            minimum=1,
            maximum=200,
            step=1,
            kind="int",
        ),
        "slow": joseph_script.Input(
            26,
            title="Slow EMA",
            minimum=2,
            maximum=400,
            step=1,
            kind="int",
        ),
        "signal": joseph_script.Input(
            9,
            title="Signal EMA",
            minimum=1,
            maximum=200,
            step=1,
            kind="int",
        ),
    }

    def __init__(self) -> None:
        """Starts without a MACD."""
        super().__init__()
        self.macd: _indicators.Macd | None = None
        self.prev_macd: float | None = None
        self.prev_signal: float | None = None

    def on_bar(self, ctx: worker.Context) -> None:
        """Trades the MACD cross rule on this closed bar.

        Args:
            ctx: Script context.
        """
        if self.macd is None:
            self.macd = _indicators.Macd(
                int(ctx.input("fast")),
                int(ctx.input("slow")),
                int(ctx.input("signal")),
            )
        self.macd.add(float(ctx.bar["close"]))
        current, signal = self.macd.macd, self.macd.signal
        prev, prev_signal = self.prev_macd, self.prev_signal
        self.prev_macd, self.prev_signal = current, signal
        if (
            current is None
            or signal is None
            or prev is None
            or prev_signal is None
        ):
            return
        bull = prev < prev_signal and current >= signal
        bear = prev > prev_signal and current <= signal
        if not self.in_position and bull:
            self._open(ctx, "MACD bull cross")
        elif self.in_position and bear:
            self._close(ctx, "MACD bear cross")


class ClassicEmaCross(_ClassicLong, joseph_script.Strategy):
    """EMA golden/death cross, ported from TradingMCP ``ema_cross``.

    Enters while flat when the fast EMA crosses above the slow one and
    closes while long when it crosses below.

    Attributes:
        ema_fast: The fast EMA; None until the first bar builds it.
        ema_slow: The slow EMA; None until the first bar builds it.
        prev_fast: The previous bar's fast EMA; None while warm.
        prev_slow: The previous bar's slow EMA; None while warm.
    """

    ID = "classic_ema_cross"
    TITLE = "Classic EMA Cross"
    SHORT_TITLE = "Classic EMACross"
    DESCRIPTION = (
        "TradingMCP ema_cross port: long on a fast/slow golden cross, flat "
        "on a death cross."
    )
    CATEGORY = "Classic"
    INPUTS: ClassVar[Mapping[str, joseph_script.Input]] = {
        "fast_period": joseph_script.Input(
            20,
            title="Fast EMA",
            minimum=1,
            maximum=500,
            step=1,
            kind="int",
        ),
        "slow_period": joseph_script.Input(
            50,
            title="Slow EMA",
            minimum=2,
            maximum=1000,
            step=1,
            kind="int",
        ),
    }

    def __init__(self) -> None:
        """Starts without EMAs."""
        super().__init__()
        self.ema_fast: _indicators.Ema | None = None
        self.ema_slow: _indicators.Ema | None = None
        self.prev_fast: float | None = None
        self.prev_slow: float | None = None

    def on_bar(self, ctx: worker.Context) -> None:
        """Trades the EMA cross rule on this closed bar.

        Args:
            ctx: Script context.
        """
        if self.ema_fast is None:
            self.ema_fast = _indicators.Ema(int(ctx.input("fast_period")))
        if self.ema_slow is None:
            self.ema_slow = _indicators.Ema(int(ctx.input("slow_period")))
        close = float(ctx.bar["close"])
        fast = self.ema_fast.add(close)
        slow = self.ema_slow.add(close)
        prev_fast, prev_slow = self.prev_fast, self.prev_slow
        self.prev_fast, self.prev_slow = fast, slow
        if (
            fast is None
            or slow is None
            or prev_fast is None
            or prev_slow is None
        ):
            return
        bull = prev_fast < prev_slow and fast >= slow
        bear = prev_fast > prev_slow and fast <= slow
        if not self.in_position and bull:
            self._open(ctx, "EMA golden cross")
        elif self.in_position and bear:
            self._close(ctx, "EMA death cross")


class ClassicSupertrend(_ClassicLong, joseph_script.Strategy):
    """Supertrend direction flips, ported from TradingMCP ``supertrend``.

    Enters while flat when the direction flips from bearish to bullish and
    closes while long when it flips the other way.

    Attributes:
        supertrend: The Supertrend indicator; None until the first bar
            builds it.
        prev_dir: The previous bar's direction; None while warm.
    """

    ID = "classic_supertrend"
    TITLE = "Classic Supertrend"
    SHORT_TITLE = "Classic SuperTrend"
    DESCRIPTION = (
        "TradingMCP supertrend port: long on a bullish flip, flat on a "
        "bearish flip."
    )
    CATEGORY = "Classic"
    INPUTS: ClassVar[Mapping[str, joseph_script.Input]] = {
        "atr_period": joseph_script.Input(
            10,
            title="ATR period",
            minimum=1,
            maximum=200,
            step=1,
            kind="int",
        ),
        "multiplier": joseph_script.Input(
            3.0,
            title="Multiplier",
            minimum=0.1,
            maximum=20.0,
            kind="float",
        ),
    }

    def __init__(self) -> None:
        """Starts without a Supertrend."""
        super().__init__()
        self.supertrend: _indicators.Supertrend | None = None
        self.prev_dir: int | None = None

    def on_bar(self, ctx: worker.Context) -> None:
        """Trades the Supertrend flip rule on this closed bar.

        Args:
            ctx: Script context.
        """
        if self.supertrend is None:
            self.supertrend = _indicators.Supertrend(
                int(ctx.input("atr_period")), float(ctx.input("multiplier"))
            )
        direction = self.supertrend.add(
            float(ctx.bar["high"]),
            float(ctx.bar["low"]),
            float(ctx.bar["close"]),
        )
        previous = self.prev_dir
        self.prev_dir = direction
        if direction is None or previous is None:
            return
        if not self.in_position and previous == -1 and direction == 1:
            self._open(ctx, "supertrend bullish flip")
        elif self.in_position and previous == 1 and direction == -1:
            self._close(ctx, "supertrend bearish flip")


class ClassicDonchian(_ClassicLong, joseph_script.Strategy):
    """Donchian channel breakout, ported from TradingMCP ``donchian``.

    Enters while flat when the high breaks the prior window's upper channel
    and closes while long when the low breaks its lower channel.

    Attributes:
        donchian: The prior-window Donchian channel; None until the first
            bar builds it.
    """

    ID = "classic_donchian"
    TITLE = "Classic Donchian Breakout"
    SHORT_TITLE = "Classic Donchian"
    DESCRIPTION = (
        "TradingMCP donchian port: long above the prior channel high, flat "
        "below the prior channel low."
    )
    CATEGORY = "Classic"
    INPUTS: ClassVar[Mapping[str, joseph_script.Input]] = {
        "period": joseph_script.Input(
            20,
            title="Period",
            minimum=2,
            maximum=500,
            step=1,
            kind="int",
        ),
    }

    def __init__(self) -> None:
        """Starts without a channel."""
        super().__init__()
        self.donchian: _indicators.Donchian | None = None

    def on_bar(self, ctx: worker.Context) -> None:
        """Trades the Donchian breakout rule on this closed bar.

        Args:
            ctx: Script context.
        """
        if self.donchian is None:
            self.donchian = _indicators.Donchian(int(ctx.input("period")))
        high = float(ctx.bar["high"])
        low = float(ctx.bar["low"])
        self.donchian.add(high, low)
        if self.donchian.upper is None or self.donchian.lower is None:
            return
        if not self.in_position and high > self.donchian.upper:
            self._open(ctx, "high above prior channel")
        elif self.in_position and low < self.donchian.lower:
            self._close(ctx, "low below prior channel")


class ClassicRsiPullback(_ClassicLong, joseph_script.Strategy):
    """RSI pullback in a confirmed uptrend.

    Ported from TradingMCP ``rsi_pullback``. Enters while flat when the
    fast SMA is above the slow SMA (an uptrend) and the RSI dips below
    oversold; closes when the RSI rises above overbought or the close drops
    below the fast SMA. Needs the slow SMA's warmup (about 220 bars), so it
    is excluded from walk-forward.

    Attributes:
        rsi: The Wilder RSI of closes; None until the first bar builds it.
        sma_fast: The fast simple moving average; None while warm.
        sma_slow: The slow simple moving average; None while warm.
    """

    ID = "classic_rsi_pullback"
    TITLE = "Classic RSI Pullback"
    SHORT_TITLE = "Classic RSI Pullback"
    DESCRIPTION = (
        "TradingMCP rsi_pullback port: long an RSI dip while SMA50 is above "
        "SMA200."
    )
    CATEGORY = "Classic"
    INPUTS: ClassVar[Mapping[str, joseph_script.Input]] = {
        "rsi_period": joseph_script.Input(
            14,
            title="RSI period",
            minimum=2,
            maximum=200,
            step=1,
            kind="int",
        ),
        "oversold": joseph_script.Input(
            40,
            title="Oversold",
            minimum=0,
            maximum=100,
            kind="float",
        ),
        "overbought": joseph_script.Input(
            70,
            title="Overbought",
            minimum=0,
            maximum=100,
            kind="float",
        ),
        "fast_ma": joseph_script.Input(
            50,
            title="Fast SMA",
            minimum=2,
            maximum=500,
            step=1,
            kind="int",
        ),
        "slow_ma": joseph_script.Input(
            200,
            title="Slow SMA",
            minimum=2,
            maximum=1000,
            step=1,
            kind="int",
        ),
    }

    def __init__(self) -> None:
        """Starts without indicators."""
        super().__init__()
        self.rsi: _indicators.Rsi | None = None
        self.sma_fast: _indicators.Sma | None = None
        self.sma_slow: _indicators.Sma | None = None

    def on_bar(self, ctx: worker.Context) -> None:
        """Trades the RSI pullback rule on this closed bar.

        Args:
            ctx: Script context.
        """
        if self.rsi is None:
            self.rsi = _indicators.Rsi(int(ctx.input("rsi_period")))
        if self.sma_fast is None:
            self.sma_fast = _indicators.Sma(int(ctx.input("fast_ma")))
        if self.sma_slow is None:
            self.sma_slow = _indicators.Sma(int(ctx.input("slow_ma")))
        close = float(ctx.bar["close"])
        rsi = self.rsi.add(close)
        fast = self.sma_fast.add(close)
        slow = self.sma_slow.add(close)
        if rsi is None or fast is None or slow is None:
            return
        oversold = float(ctx.input("oversold"))
        overbought = float(ctx.input("overbought"))
        uptrend = fast > slow
        if not self.in_position and uptrend and rsi < oversold:
            self._open(ctx, f"RSI {rsi:.1f} dip in uptrend")
        elif self.in_position and (rsi > overbought or close < fast):
            self._close(ctx, "RSI overbought or close below fast SMA")


class ClassicKeltnerBreakout(_ClassicLong, joseph_script.Strategy):
    """Keltner channel breakout.

    Ported from TradingMCP ``keltner_breakout``. Enters while flat when the
    close rises above the EMA plus ``multiplier`` ATRs and closes while long
    when it falls below the EMA. Uses ATR(14) to match TradingMCP, not the
    Keltner built-in's ATR(10) default.

    Attributes:
        ema: The EMA of closes; None until the first bar builds it.
        atr: The Wilder ATR of the bars; None while warm.
    """

    ID = "classic_keltner_breakout"
    TITLE = "Classic Keltner Breakout"
    SHORT_TITLE = "Classic Keltner"
    DESCRIPTION = (
        "TradingMCP keltner_breakout port: long above EMA20 plus 2 ATR(14), "
        "flat below the EMA."
    )
    CATEGORY = "Classic"
    INPUTS: ClassVar[Mapping[str, joseph_script.Input]] = {
        "ema_period": joseph_script.Input(
            20,
            title="EMA period",
            minimum=1,
            maximum=500,
            step=1,
            kind="int",
        ),
        "atr_period": joseph_script.Input(
            14,
            title="ATR period",
            minimum=1,
            maximum=200,
            step=1,
            kind="int",
        ),
        "multiplier": joseph_script.Input(
            2.0,
            title="Multiplier",
            minimum=0.1,
            maximum=20.0,
            kind="float",
        ),
    }

    def __init__(self) -> None:
        """Starts without indicators."""
        super().__init__()
        self.ema: _indicators.Ema | None = None
        self.atr: _indicators.Atr | None = None

    def on_bar(self, ctx: worker.Context) -> None:
        """Trades the Keltner breakout rule on this closed bar.

        Args:
            ctx: Script context.
        """
        if self.ema is None:
            self.ema = _indicators.Ema(int(ctx.input("ema_period")))
        if self.atr is None:
            self.atr = _indicators.Atr(int(ctx.input("atr_period")))
        high = float(ctx.bar["high"])
        low = float(ctx.bar["low"])
        close = float(ctx.bar["close"])
        ema = self.ema.add(close)
        atr = self.atr.add(high, low, close)
        if ema is None or atr is None:
            return
        upper = ema + float(ctx.input("multiplier")) * atr
        if not self.in_position and close > upper:
            self._open(ctx, "close above Keltner upper")
        elif self.in_position and close < ema:
            self._close(ctx, "close below EMA")


class ClassicTripleEma(_ClassicLong, joseph_script.Strategy):
    """EMA cross gated by a long-term trend filter.

    Ported from TradingMCP ``triple_ema``. Enters while flat when the fast
    EMA crosses above the slow one and the close is above the trend SMA;
    closes on the reverse cross. Needs the trend SMA's warmup (about 220
    bars), so it is excluded from walk-forward.

    Attributes:
        ema_fast: The fast EMA; None until the first bar builds it.
        ema_slow: The slow EMA; None until the first bar builds it.
        sma_trend: The trend SMA; None while warm.
        prev_fast: The previous bar's fast EMA; None while warm.
        prev_slow: The previous bar's slow EMA; None while warm.
    """

    ID = "classic_triple_ema"
    TITLE = "Classic Triple EMA"
    SHORT_TITLE = "Classic TripleEMA"
    DESCRIPTION = (
        "TradingMCP triple_ema port: long an EMA20/50 bull cross above "
        "SMA200, flat on a bear cross."
    )
    CATEGORY = "Classic"
    INPUTS: ClassVar[Mapping[str, joseph_script.Input]] = {
        "fast_period": joseph_script.Input(
            20,
            title="Fast EMA",
            minimum=1,
            maximum=500,
            step=1,
            kind="int",
        ),
        "slow_period": joseph_script.Input(
            50,
            title="Slow EMA",
            minimum=2,
            maximum=1000,
            step=1,
            kind="int",
        ),
        "trend_period": joseph_script.Input(
            200,
            title="Trend SMA",
            minimum=2,
            maximum=1000,
            step=1,
            kind="int",
        ),
    }

    def __init__(self) -> None:
        """Starts without indicators."""
        super().__init__()
        self.ema_fast: _indicators.Ema | None = None
        self.ema_slow: _indicators.Ema | None = None
        self.sma_trend: _indicators.Sma | None = None
        self.prev_fast: float | None = None
        self.prev_slow: float | None = None

    def on_bar(self, ctx: worker.Context) -> None:
        """Trades the triple EMA rule on this closed bar.

        Args:
            ctx: Script context.
        """
        if self.ema_fast is None:
            self.ema_fast = _indicators.Ema(int(ctx.input("fast_period")))
        if self.ema_slow is None:
            self.ema_slow = _indicators.Ema(int(ctx.input("slow_period")))
        if self.sma_trend is None:
            self.sma_trend = _indicators.Sma(int(ctx.input("trend_period")))
        close = float(ctx.bar["close"])
        fast = self.ema_fast.add(close)
        slow = self.ema_slow.add(close)
        trend = self.sma_trend.add(close)
        prev_fast, prev_slow = self.prev_fast, self.prev_slow
        self.prev_fast, self.prev_slow = fast, slow
        if (
            fast is None
            or slow is None
            or trend is None
            or prev_fast is None
            or prev_slow is None
        ):
            return
        bull = prev_fast < prev_slow and fast >= slow
        bear = prev_fast > prev_slow and fast <= slow
        if not self.in_position and bull and close > trend:
            self._open(ctx, "EMA bull cross above trend")
        elif self.in_position and bear:
            self._close(ctx, "EMA bear cross")
