# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Smart-money composite: family split, fund-flow oscillator and flow score.

Port of the TradingMCP smart-money service (``smart_money_service.py``).
Every formula is the published TradingMCP shape, stated explicitly:

* MCDX-style decomposition — three Wilder RSI horizons of the close, each
  scaled onto 0..20 as ``clamp((rsi - floor) * 1.5, 0, 20)``: banker
  RSI(50) floor 40, hot money RSI(40) floor 30, retail RSI(14) floor 30.
  The banker score's five-bar slope and the current reads classify the
  family: BANKER_ACCUMULATING, CROWDED, RETAIL_ONLY, BANKER_DISTRIBUTING,
  NEUTRAL or INSUFFICIENT_DATA.
* Banker fund-flow oscillator — an EMA(13) of the 34-bar stochastic of the
  weighted typical price ``(2 * close + high + low + open) / 5``, published
  to two places; the 20/80 crossings take priority (BANKER_ENTRY,
  BANKER_EXIT), then the OVERSOLD, OVERHEATED, ACCUMULATION, TREND and
  COOLING bands.
* Volume-flow composite — four equally weighted 0..100 reads over the last
  20 bars: CMF(20), MFI(14) over typical-price money flow, the normalised
  20-bar OBV net trend and the up/down volume balance. The mean scores
  STRONG_ACCUMULATION at 70+, ACCUMULATION at 58+, STRONG_DISTRIBUTION at
  30- and DISTRIBUTION at 42-, NEUTRAL between.
* Consensus — the three families vote: two or more bullish votes with no
  bearish one read SMART_MONEY_IN, two or more bearish with no bullish one
  SMART_MONEY_OUT, both sides voting MIXED, otherwise NEUTRAL.

The RSI and EMA arithmetic mirrors TradingMCP's ``calc_rsi`` and
``calc_ema`` operation for operation (simple-average seeds, Wilder and
EMA smoothing), so published values match the reference service on the
same bars.

Warm-up: every plot stays empty until its own formula's window fills (the
composite needs its full 20-bar flow window; TradingMCP's analyze endpoint
additionally refuses under 40 bars, a data-sufficiency gate the study does
not impose).

Honesty note, shown in the study's table: these read "institutional"
behaviour from price and volume statistics only — they are proxies, not
actual fund-flow data, and not investment advice.
"""

from __future__ import annotations

import collections
import dataclasses
from collections.abc import Sequence
from typing import TYPE_CHECKING
from typing import Any

import joseph_script

if TYPE_CHECKING:
    from joseph.scripts import worker

BANKER_FLOOR = 40.0
"""RSI floor of the banker horizon."""

HOT_FLOOR = 30.0
"""RSI floor of the hot-money horizon."""

RETAIL_FLOOR = 30.0
"""RSI floor of the retail horizon."""

MCDX_SCALE = 1.5
"""Published MCDX-variant scale of the RSI excess onto the 0..20 band."""

MCDX_CAP = 20.0
"""The MCDX family cap."""

SLOPE_WINDOW = 5
"""Bars of banker-score history the slope spans."""

BULLISH_MCDX = ("BANKER_ACCUMULATING",)
BULLISH_OSCILLATOR = ("BANKER_ENTRY", "ACCUMULATION", "TREND")
BULLISH_VERDICT = ("ACCUMULATION", "STRONG_ACCUMULATION")
BEARISH_MCDX = ("BANKER_DISTRIBUTING", "RETAIL_ONLY")
BEARISH_OSCILLATOR = ("BANKER_EXIT", "OVERHEATED")
BEARISH_VERDICT = ("DISTRIBUTION", "STRONG_DISTRIBUTION")
"""The reads of each family that count as a bullish or bearish vote."""


def mcdx_score(rsi: float | None, floor: float) -> float | None:
    """Computes the 0..20 MCDX score of one RSI horizon.

    Args:
        rsi: The horizon's Wilder RSI, None during warm-up.
        floor: The horizon's RSI floor.

    Returns:
        The clamped, two-place score, None while the RSI is None.
    """
    if rsi is None:
        return None
    scaled = (rsi - floor) * MCDX_SCALE
    return round(max(0.0, min(MCDX_CAP, scaled)), 2)


def mcdx_signal(
    banker: float | None, retail: float | None, slope: float | None
) -> str:
    """Classifies the MCDX family from its current reads.

    Args:
        banker: The banker score, None during warm-up.
        retail: The retail score, None during warm-up.
        slope: The banker score's five-bar change, None with one point.

    Returns:
        The family signal name.
    """
    if banker is None:
        return "INSUFFICIENT_DATA"
    retail_clear = retail is None or banker > retail
    if banker >= 10 and (slope or 0) > 0 and retail_clear:
        return "BANKER_ACCUMULATING"
    if banker >= 15 and retail is not None and retail >= 15:
        return "CROWDED"
    if banker <= 2 and (retail or 0) >= 10:
        return "RETAIL_ONLY"
    if (slope or 0) < -3:
        return "BANKER_DISTRIBUTING"
    return "NEUTRAL"


def oscillator_state(current: float | None, previous: float | None) -> str:
    """Classifies the oscillator state from the current and previous values.

    Args:
        current: The current oscillator value, None during warm-up.
        previous: The previous bar's published value, None before the
            second one.

    Returns:
        The state name; the 20/80 crossings take priority over the bands.
    """
    if current is None:
        state = "INSUFFICIENT_DATA"
    elif previous is not None and previous < 20 <= current:
        state = "BANKER_ENTRY"
    elif previous is not None and previous >= 80 > current:
        state = "BANKER_EXIT"
    elif current < 20:
        state = "OVERSOLD"
    elif current > 80:
        state = "OVERHEATED"
    elif previous is not None and current > previous and current < 50:
        state = "ACCUMULATION"
    elif current >= 50:
        state = "TREND"
    else:
        state = "COOLING"
    return state


def composite_verdict(score: float) -> str:
    """Returns the verdict band of a composite score.

    Args:
        score: The 0..100 accumulation score.

    Returns:
        STRONG_ACCUMULATION, ACCUMULATION, NEUTRAL, DISTRIBUTION or
        STRONG_DISTRIBUTION.
    """
    if score >= 70:
        return "STRONG_ACCUMULATION"
    if score >= 58:
        return "ACCUMULATION"
    if score <= 30:
        return "STRONG_DISTRIBUTION"
    if score <= 42:
        return "DISTRIBUTION"
    return "NEUTRAL"


def consensus_read(
    mcdx: str, oscillator: str, verdict: str | None
) -> tuple[str, int, int]:
    """Counts the family votes and returns the consensus read.

    Args:
        mcdx: The MCDX family signal.
        oscillator: The oscillator state.
        verdict: The composite verdict, None during warm-up.

    Returns:
        The read (SMART_MONEY_IN, SMART_MONEY_OUT, MIXED or NEUTRAL) with
        the bullish and bearish vote counts.
    """
    bullish = sum(
        [
            mcdx in BULLISH_MCDX,
            oscillator in BULLISH_OSCILLATOR,
            verdict in BULLISH_VERDICT,
        ]
    )
    bearish = sum(
        [
            mcdx in BEARISH_MCDX,
            oscillator in BEARISH_OSCILLATOR,
            verdict in BEARISH_VERDICT,
        ]
    )
    if bullish >= 2 and bearish == 0:
        return ("SMART_MONEY_IN", bullish, bearish)
    if bearish >= 2 and bullish == 0:
        return ("SMART_MONEY_OUT", bullish, bearish)
    if bullish and bearish:
        return ("MIXED", bullish, bearish)
    return ("NEUTRAL", bullish, bearish)


class Rsi:
    """One Wilder RSI horizon over the close series.

    Attributes:
        previous: The previous close, None before the first bar.
        gain_seed: Up changes collected until the seed is complete.
        loss_seed: Down changes collected until the seed is complete.
        gain: The smoothed average gain, None while seeding.
        loss: The smoothed average loss, None while seeding.
    """

    def __init__(self) -> None:
        """Starts before the first bar."""
        self.previous: float | None = None
        self.gain_seed: list[float] = []
        self.loss_seed: list[float] = []
        self.gain: float | None = None
        self.loss: float | None = None

    def add(self, price: float, length: int) -> float | None:
        """Folds one close into the horizon.

        Args:
            price: The bar's close.
            length: The horizon's RSI length.

        Returns:
            The horizon's RSI, None until ``length`` changes exist.
        """
        if self.previous is None:
            self.previous = price
            return None
        change = price - self.previous
        self.previous = price
        gain = max(change, 0.0)
        loss = max(-change, 0.0)
        if self.gain is None or self.loss is None:
            self.gain_seed.append(gain)
            self.loss_seed.append(loss)
            if len(self.gain_seed) == length:
                self.gain = sum(self.gain_seed) / length
                self.loss = sum(self.loss_seed) / length
                self.gain_seed = []
                self.loss_seed = []
        else:
            self.gain = (self.gain * (length - 1) + gain) / length
            self.loss = (self.loss * (length - 1) + loss) / length
        if self.gain is None or self.loss is None:
            return None
        if self.loss == 0:
            return 100.0
        return 100.0 - 100.0 / (1.0 + self.gain / self.loss)


class EmaSmoother:
    """An exponential moving average seeded with the simple average.

    Mirrors TradingMCP's ``calc_ema``: the first published value is the
    simple average of the first ``length`` values, then
    ``value * k + previous * (1 - k)`` with ``k = 2 / (length + 1)``.

    Attributes:
        seed: Values collected until the seed is complete.
        value: The smoothed value, None while seeding.
    """

    def __init__(self) -> None:
        """Starts before the first value."""
        self.seed: list[float] = []
        self.value: float | None = None

    def add(self, x: float, length: int) -> float | None:
        """Folds one raw value into the smoother.

        Args:
            x: The raw stochastic value.
            length: The smoothing length.

        Returns:
            The smoothed value, None until ``length`` values exist.
        """
        if self.value is not None:
            factor = 2 / (length + 1)
            self.value = x * factor + self.value * (1 - factor)
        else:
            self.seed.append(x)
            if len(self.seed) == length:
                self.value = sum(self.seed) / length
                self.seed = []
        return self.value


def flow_components(
    rows: Sequence[tuple[float, float, float, float]],
    window: int,
    mfi_length: int,
) -> tuple[float, float, float, float]:
    """Reads the four volume-flow components from the retained bars.

    CMF is the close-location-weighted volume share of the window; MFI the
    typical-price money-flow ratio over ``mfi_length`` changes; the OBV net
    trend the window's signed volume over the window volume; and the
    up/down balance the up-bar volume share of the compared bars. Each read
    is guarded against an empty window or volume, as TradingMCP does.

    Args:
        rows: ``(high, low, close, volume)`` rows, oldest first.
        window: The CMF, OBV and up/down window.
        mfi_length: The MFI comparison length.

    Returns:
        CMF, MFI, the normalised OBV trend and the up/down share.
    """
    count = len(rows)
    win = min(window, count)
    window_rows = rows[-win:]
    vol_sum = sum(row[3] for row in window_rows)
    flow_sum = 0.0
    for high, low, close, volume in window_rows:
        rng = high - low
        multiplier = ((close - low) - (high - close)) / rng if rng > 0 else 0.0
        flow_sum += multiplier * volume
    cmf = flow_sum / vol_sum if vol_sum > 0 else 0.0
    mfi_win = min(mfi_length, count - 1)
    pos_flow = 0.0
    neg_flow = 0.0
    for index in range(count - mfi_win, count):
        bar = rows[index]
        prior = rows[index - 1]
        typical = (bar[0] + bar[1] + bar[2]) / 3
        prior_typical = (prior[0] + prior[1] + prior[2]) / 3
        flow = typical * bar[3]
        if typical > prior_typical:
            pos_flow += flow
        elif typical < prior_typical:
            neg_flow += flow
    total_flow = pos_flow + neg_flow
    mfi = 100.0 * pos_flow / total_flow if total_flow > 0 else 50.0
    obv_net = 0.0
    up_volume = 0.0
    down_volume = 0.0
    for index in range(count - win + 1, count):
        bar = rows[index]
        prior = rows[index - 1]
        if bar[2] > prior[2]:
            obv_net += bar[3]
            up_volume += bar[3]
        elif bar[2] < prior[2]:
            obv_net -= bar[3]
            down_volume += bar[3]
    obv_norm = obv_net / vol_sum if vol_sum > 0 else 0.0
    total_direction = up_volume + down_volume
    up_down = up_volume / total_direction if total_direction > 0 else 0.5
    return (cmf, mfi, obv_norm, up_down)


@dataclasses.dataclass(frozen=True)
class Composite:
    """One bar's volume-flow composite read.

    Attributes:
        score: The 0..100 accumulation score, None during warm-up.
        verdict: The verdict band, None during warm-up.
        cmf: The raw CMF component, None during warm-up.
        mfi: The raw MFI component, None during warm-up.
        obv_trend: The normalised OBV trend, None during warm-up.
        up_down: The up/down volume share, None during warm-up.
    """

    score: float | None
    verdict: str | None
    cmf: float | None
    mfi: float | None
    obv_trend: float | None
    up_down: float | None


class SmartMoney(joseph_script.Indicator):
    """Plots the smart-money composite, oscillator and MCDX family in one pane.

    Attributes:
        banker: The banker RSI horizon.
        hot: The hot-money RSI horizon.
        retail: The retail RSI horizon.
        banker_history: The recent banker scores the slope spans.
        ranges: The ``(low, high)`` pairs of the stochastic window.
        smoother: The oscillator's EMA smoother.
        previous_oscillator: The previous bar's published oscillator value.
        flows: The retained ``(high, low, close, volume)`` rows.
    """

    ID = "smart_money"
    TITLE = "Smart Money Composite"
    SHORT_TITLE = "Smart Money"
    DESCRIPTION = (
        "Banker, hot-money and retail RSI horizons, an EMA-smoothed "
        "34-bar oscillator and a CMF/MFI/OBV volume-flow accumulation "
        "score with a three-family consensus. Price-and-volume proxies for "
        "institutional activity, not actual fund-flow data."
    )
    CATEGORY = "Volume"
    INCREMENTAL = True
    OVERLAY = False
    INPUTS = {
        "banker_length": joseph_script.Input(
            50, title="Banker RSI length", minimum=2, maximum=500, step=1
        ),
        "hot_length": joseph_script.Input(
            40, title="Hot-money RSI length", minimum=2, maximum=500, step=1
        ),
        "retail_length": joseph_script.Input(
            14, title="Retail RSI length", minimum=2, maximum=500, step=1
        ),
        "stoch_length": joseph_script.Input(
            34, title="Stochastic length", minimum=2, maximum=500, step=1
        ),
        "smooth_length": joseph_script.Input(
            13, title="Smooth length", minimum=2, maximum=500, step=1
        ),
        "flow_window": joseph_script.Input(
            20, title="Flow window", minimum=2, maximum=500, step=1
        ),
        "mfi_length": joseph_script.Input(
            14, title="MFI length", minimum=2, maximum=100, step=1
        ),
        "composite_color": joseph_script.Input(
            "#2962ff", title="Composite", group="Style"
        ),
        "oscillator_color": joseph_script.Input(
            "#26a69a", title="Oscillator", group="Style"
        ),
        "banker_color": joseph_script.Input(
            "#7e57c2", title="Banker", group="Style"
        ),
        "hot_color": joseph_script.Input(
            "#ffb74d", title="Hot money", group="Style"
        ),
        "retail_color": joseph_script.Input(
            "#ef5350", title="Retail", group="Style"
        ),
    }

    def __init__(self) -> None:
        """Starts before the first bar."""
        self.banker = Rsi()
        self.hot = Rsi()
        self.retail = Rsi()
        self.banker_history: collections.deque[float] = collections.deque(
            maxlen=SLOPE_WINDOW
        )
        self.ranges: collections.deque[tuple[float, float]] = (
            collections.deque()
        )
        self.smoother = EmaSmoother()
        self.previous_oscillator: float | None = None
        self.flows: collections.deque[tuple[float, float, float, float]] = (
            collections.deque()
        )

    def fold_mcdx(
        self, ctx: worker.Context, close: float
    ) -> tuple[float | None, float | None, float | None, str]:
        """Folds the close into the three RSI horizons and classifies them.

        Args:
            ctx: Script context.
            close: The bar's close.

        Returns:
            The banker, hot-money and retail scores and the family signal.
        """
        banker = mcdx_score(
            self.banker.add(close, int(ctx.input("banker_length"))),
            BANKER_FLOOR,
        )
        hot = mcdx_score(
            self.hot.add(close, int(ctx.input("hot_length"))), HOT_FLOOR
        )
        retail = mcdx_score(
            self.retail.add(close, int(ctx.input("retail_length"))),
            RETAIL_FLOOR,
        )
        if banker is not None:
            self.banker_history.append(banker)
        scores = list(self.banker_history)
        slope = round(scores[-1] - scores[0], 2) if len(scores) >= 2 else None
        return (banker, hot, retail, mcdx_signal(banker, retail, slope))

    def fold_oscillator(
        self, ctx: worker.Context, bar: dict[str, Any]
    ) -> tuple[float | None, str]:
        """Folds the bar into the stochastic window and its EMA smoother.

        Args:
            ctx: Script context.
            bar: The current closed bar.

        Returns:
            The published oscillator value and its state.
        """
        stoch_length = int(ctx.input("stoch_length"))
        self.ranges.append((float(bar["low"]), float(bar["high"])))
        while len(self.ranges) > stoch_length:
            self.ranges.popleft()
        oscillator: float | None = None
        if len(self.ranges) == stoch_length:
            lo = min(row[0] for row in self.ranges)
            hi = max(row[1] for row in self.ranges)
            typical = (
                2 * float(bar["close"])
                + float(bar["high"])
                + float(bar["low"])
                + float(bar["open"])
            ) / 5
            raw = (typical - lo) / (hi - lo) * 100 if hi > lo else 50.0
            smoothed = self.smoother.add(raw, int(ctx.input("smooth_length")))
            oscillator = None if smoothed is None else round(smoothed, 2)
        state = oscillator_state(oscillator, self.previous_oscillator)
        if oscillator is not None:
            self.previous_oscillator = oscillator
        return (oscillator, state)

    def fold_composite(
        self, ctx: worker.Context, bar: dict[str, Any]
    ) -> Composite:
        """Folds the bar into the flow window and reads the four components.

        Args:
            ctx: Script context.
            bar: The current closed bar.

        Returns:
            The composite read; empty until the full window exists.
        """
        flow_length = int(ctx.input("flow_window"))
        mfi_length = int(ctx.input("mfi_length"))
        raw_volume = bar.get("volume")
        volume = 0.0 if raw_volume is None else float(raw_volume)
        self.flows.append(
            (
                float(bar["high"]),
                float(bar["low"]),
                float(bar["close"]),
                volume,
            )
        )
        limit = max(flow_length, mfi_length + 1)
        while len(self.flows) > limit:
            self.flows.popleft()
        if len(self.flows) < limit:
            return Composite(None, None, None, None, None, None)
        cmf, mfi, obv_trend, up_down = flow_components(
            list(self.flows), flow_length, mfi_length
        )
        components = (
            (cmf + 1) / 2 * 100,
            mfi,
            (obv_trend + 1) / 2 * 100,
            up_down * 100,
        )
        score = round(sum(components) / 4, 1)
        return Composite(
            score,
            composite_verdict(score),
            round(cmf, 4),
            round(mfi, 2),
            round(obv_trend, 4),
            round(up_down, 4),
        )

    def on_bar(self, ctx: worker.Context) -> None:
        """Publishes the composite, oscillator, family scores and reads.

        Args:
            ctx: Script context.
        """
        bar = ctx.bar
        banker, hot, retail, mcdx = self.fold_mcdx(ctx, float(bar["close"]))
        oscillator, state = self.fold_oscillator(ctx, bar)
        composite = self.fold_composite(ctx, bar)
        read, bullish, bearish = consensus_read(mcdx, state, composite.verdict)
        oscillator_text = "n/a" if oscillator is None else f"{oscillator:.2f}"
        ctx.plot(
            "Composite",
            composite.score,
            color=str(ctx.input("composite_color")),
            width=2,
        )
        ctx.plot(
            "Oscillator",
            oscillator,
            color=str(ctx.input("oscillator_color")),
            width=1,
        )
        ctx.plot(
            "Banker", banker, color=str(ctx.input("banker_color")), width=1
        )
        ctx.plot("Hot money", hot, color=str(ctx.input("hot_color")), width=1)
        ctx.plot(
            "Retail", retail, color=str(ctx.input("retail_color")), width=1
        )
        ctx.plot("CMF", composite.cmf, display="data_window")
        ctx.plot("MFI", composite.mfi, display="data_window")
        ctx.plot("OBV trend", composite.obv_trend, display="data_window")
        ctx.plot("Up/down", composite.up_down, display="data_window")
        if ctx.is_first:
            ctx.hline("Oversold 20", 20.0)
            ctx.hline("Midpoint 50", 50.0, style="dotted")
            ctx.hline("Overbought 80", 80.0)
        if ctx.is_last:
            ctx.table(
                "Smart money",
                [
                    ["MCDX", mcdx],
                    ["Oscillator", state],
                    ["Composite", composite.verdict or "n/a"],
                    ["Consensus", f"{read} ({bullish}+ / {bearish}-)"],
                    ["Note", "Price/volume proxy, not fund-flow data."],
                ],
                position="top_right",
            )
        ctx.alertcondition(
            state == "BANKER_ENTRY",
            "Banker entry",
            f"{ctx.instrument_id} oscillator {oscillator_text} "
            "crossed above 20",
        )
        ctx.alertcondition(
            state == "BANKER_EXIT",
            "Banker exit",
            f"{ctx.instrument_id} oscillator {oscillator_text} "
            "crossed below 80",
        )
        ctx.alertcondition(
            read == "SMART_MONEY_IN",
            "Smart money in",
            f"{ctx.instrument_id} smart-money consensus SMART_MONEY_IN "
            f"({bullish}+ / {bearish}-)",
        )
        ctx.alertcondition(
            read == "SMART_MONEY_OUT",
            "Smart money out",
            f"{ctx.instrument_id} smart-money consensus SMART_MONEY_OUT "
            f"({bullish}+ / {bearish}-)",
        )
