# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""When an alert job fires: frequencies, price conditions and messages.

The rules are TradingView's trigger options, which OpenTern also follows
(``crates/engine/src/alerts.rs``), with two of its defects fixed:

* A crossing needs the price to come from the other side of the level.
  A price that touches the level and leaves on the side it came from is
  not a crossing (OpenTern fires "crossing up" on ``101, 100, 101`` around
  100).
* A script's own ``alert()`` frequency is honoured (OpenTern drops it):
  ``effective_frequency`` combines the job's frequency with the one a Pine
  ``alert(message, freq)`` call supplies.

Frequencies:

* ``only_once``: the first trigger fires and the job becomes Triggered.
* ``once_per_bar``: the first trigger in each bar of the job's timeframe,
  evaluated on live prices (the forming bar).
* ``once_per_bar_close``: closed bars only, on their final values (the
  behaviour of every job before frequencies existed, and the default).
* ``every_time``: every trigger on live prices, at most once a second.

The Rust Market service implements the same rules in
``crates/market-engine/src/alerts/triggers.rs``.
"""

from __future__ import annotations

import dataclasses
import datetime
import decimal
import re
from collections.abc import Mapping
from typing import Literal
from typing import TypeAlias

from joseph.domain import decimals

Frequency: TypeAlias = Literal[
    "only_once", "once_per_bar", "once_per_bar_close", "every_time"
]
"""How often a job fires (TradingView's trigger options)."""

PriceOperator: TypeAlias = Literal[
    "crossing", "crossing_up", "crossing_down", "greater_than", "less_than"
]
"""How a price alert compares its source with its value."""

PriceSource: TypeAlias = Literal[
    "close", "open", "high", "low", "hl2", "hlc3", "ohlc4"
]
"""Bar value a price alert watches; ``close`` is the last price."""

LIVE_FREQUENCIES: frozenset[str] = frozenset(
    {"only_once", "once_per_bar", "every_time"}
)
"""Frequencies evaluated on live prices rather than on closed bars."""

EVERY_TIME_INTERVAL_MS = 1_000
"""Shortest time between two ``every_time`` fires of one job."""

_PINE_FREQUENCIES: Mapping[str, Frequency] = {
    "all": "every_time",
    "freq_all": "every_time",
    "alert.freq_all": "every_time",
    "once_per_bar": "once_per_bar",
    "freq_once_per_bar": "once_per_bar",
    "alert.freq_once_per_bar": "once_per_bar",
    "once_per_bar_close": "once_per_bar_close",
    "freq_once_per_bar_close": "once_per_bar_close",
    "alert.freq_once_per_bar_close": "once_per_bar_close",
}
"""Pine ``alert()`` frequencies, by every spelling a host may pass."""

_OPERATOR_WORDS: Mapping[str, str] = {
    "crossing": "crossing",
    "crossing_up": "crossing up",
    "crossing_down": "crossing down",
    "greater_than": "greater than",
    "less_than": "less than",
}
"""Operator wording of condition summaries."""

_SOURCE_WORDS: Mapping[str, str] = {
    "close": "Price",
    "open": "Open",
    "high": "High",
    "low": "Low",
    "hl2": "HL2",
    "hlc3": "HLC3",
    "ohlc4": "OHLC4",
}
"""Source wording of condition summaries."""

_PLACEHOLDER = re.compile(r"\{\{\s*([A-Za-z_][A-Za-z0-9_.]*)\s*\}\}")
"""A ``{{name}}`` placeholder, spaces inside the braces allowed."""

PLACEHOLDERS: tuple[str, ...] = (
    "ticker",
    "exchange",
    "interval",
    "open",
    "high",
    "low",
    "close",
    "volume",
    "time",
    "timenow",
)
"""Placeholders a message may use, as TradingView names them."""


@dataclasses.dataclass(frozen=True, slots=True)
class Bar:
    """The bar an alert evaluates: closed, or forming on live prices.

    Attributes:
        start_ms: Bar start, UTC epoch milliseconds.
        end_ms: Bar end (exclusive), UTC epoch milliseconds.
        open: Opening price.
        high: Highest price so far.
        low: Lowest price so far.
        close: Last price.
        volume: Base volume so far.
        is_final: Whether the bar has closed.
    """

    start_ms: int
    end_ms: int
    open: decimal.Decimal
    high: decimal.Decimal
    low: decimal.Decimal
    close: decimal.Decimal
    volume: decimal.Decimal
    is_final: bool


def effective_frequency(
    job_frequency: str, event_frequency: str | None = None
) -> Frequency:
    """Combines a job's frequency with a script event's own frequency.

    This is the hook for Pine's ``alert(message, freq)``: an event that
    carries ``alert.freq_all``, ``alert.freq_once_per_bar`` or
    ``alert.freq_once_per_bar_close`` is judged by that frequency, unless
    the job fires only once, which always wins. Events without one (every
    ``joseph_script`` alert today) use the job's frequency.

    Args:
        job_frequency: The job's ``frequency``.
        event_frequency: The event's own frequency, any spelling of
            ``_PINE_FREQUENCIES``, or None.

    Returns:
        The frequency that decides whether the event fires.
    """
    job = _frequency(job_frequency)
    if job == "only_once" or event_frequency is None:
        return job
    return _PINE_FREQUENCIES.get(event_frequency, job)


def _frequency(value: str) -> Frequency:
    """Narrows a stored frequency, defaulting unknown text to bar close.

    Args:
        value: Stored frequency.

    Returns:
        The frequency.
    """
    if value == "only_once":
        return "only_once"
    if value == "once_per_bar":
        return "once_per_bar"
    if value == "every_time":
        return "every_time"
    return "once_per_bar_close"


def should_fire(
    frequency: str,
    *,
    bar_start_ms: int,
    now_ms: int,
    fired_bar_ms: int | None,
    last_fired_ms: int | None,
) -> bool:
    """Decides whether a trigger fires under a frequency.

    The caller has already established that the condition holds and that
    the job is active and unexpired.

    Args:
        frequency: Effective frequency.
        bar_start_ms: Start of the bar the trigger is on.
        now_ms: Evaluation time.
        fired_bar_ms: Start of the bar of the job's previous fire, if any.
        last_fired_ms: Time of the job's previous fire, if any.

    Returns:
        True when the trigger fires.
    """
    if frequency == "every_time":
        return (
            last_fired_ms is None
            or now_ms - last_fired_ms >= EVERY_TIME_INTERVAL_MS
        )
    if frequency in {"once_per_bar", "once_per_bar_close"}:
        return fired_bar_ms != bar_start_ms
    return True


def expired(expires_ms: int | None, now_ms: int) -> bool:
    """Returns whether an expiry time has passed.

    Args:
        expires_ms: Expiry, UTC epoch milliseconds, or None for never.
        now_ms: Current time.

    Returns:
        True at or after the expiry.
    """
    return expires_ms is not None and now_ms >= expires_ms


def source_value(source: str, bar: Bar) -> tuple[decimal.Decimal, int]:
    """Returns a bar's source as an exact sum and its divisor.

    Averages (``hl2``, ``hlc3``, ``ohlc4``) are compared as sums against
    the value times the divisor, so no division rounds differently in the
    two services.

    Args:
        source: A ``PriceSource``.
        bar: Evaluated bar.

    Returns:
        ``(sum, divisor)``; the source is ``sum / divisor``.
    """
    parts = {
        "open": (bar.open,),
        "high": (bar.high,),
        "low": (bar.low,),
        "hl2": (bar.high, bar.low),
        "hlc3": (bar.high, bar.low, bar.close),
        "ohlc4": (bar.open, bar.high, bar.low, bar.close),
    }.get(source, (bar.close,))
    return sum(parts, decimal.Decimal(0)), len(parts)


@dataclasses.dataclass
class PriceWatch:
    """Memory of one price condition between prices.

    Attributes:
        side: -1 when the source was last strictly below the level, 1 when
            strictly above, 0 before either (a source equal to the level
            leaves it unchanged).
    """

    side: int = 0

    def observe(
        self, operator: str, total: decimal.Decimal, level: decimal.Decimal
    ) -> bool:
        """Feeds the source's next value and returns whether it triggers.

        Args:
            operator: A ``PriceOperator``.
            total: Source sum (see ``source_value``).
            level: Value times the source's divisor.

        Returns:
            True when the condition holds for this value.
        """
        previous = self.side
        if total > level:
            self.side = 1
        elif total < level:
            self.side = -1
        if operator == "greater_than":
            return total > level
        if operator == "less_than":
            return total < level
        up = previous == -1 and self.side == 1
        down = previous == 1 and self.side == -1
        if operator == "crossing_up":
            return up
        if operator == "crossing_down":
            return down
        return up or down


def operator_words(operator: str) -> str:
    """Returns an operator's wording, for example ``crossing up``.

    Args:
        operator: A ``PriceOperator``.

    Returns:
        Its words in condition summaries.
    """
    return _OPERATOR_WORDS.get(operator, operator)


def price_summary(operator: str, value: str, source: str = "close") -> str:
    """Describes a price condition, for example ``Price crossing up 100``.

    Args:
        operator: A ``PriceOperator``.
        value: Decimal string of the level.
        source: A ``PriceSource``.

    Returns:
        One-line summary.
    """
    return (
        f"{_SOURCE_WORDS.get(source, source)} "
        f"{_OPERATOR_WORDS.get(operator, operator)} "
        f"{decimals.format_decimal(decimal.Decimal(value))}"
    )


def iso_utc(time_ms: int) -> str:
    """Formats epoch milliseconds as TradingView's ``{{time}}`` does.

    Args:
        time_ms: UTC epoch milliseconds.

    Returns:
        ``YYYY-MM-DDTHH:MM:SSZ``.
    """
    moment = datetime.datetime.fromtimestamp(time_ms // 1000, tz=datetime.UTC)
    return moment.strftime("%Y-%m-%dT%H:%M:%SZ")


def placeholders(
    instrument_id: str, tf: str, bar: Bar | None, now_ms: int
) -> dict[str, str]:
    """Returns the values of a message's placeholders.

    Args:
        instrument_id: Canonical instrument id, ``venue:type:SYMBOL``.
        tf: Job timeframe token.
        bar: Evaluated bar, or None when it is not known.
        now_ms: Fire time.

    Returns:
        Placeholder name to text. Bar values are absent without a bar.
    """
    venue, _, symbol = instrument_id.partition(":")
    symbol = symbol.partition(":")[2]
    values = {
        "ticker": symbol,
        "exchange": venue.upper(),
        "interval": tf,
        "timenow": iso_utc(now_ms),
    }
    if bar is not None:
        values.update(
            {
                "open": decimals.format_decimal(bar.open),
                "high": decimals.format_decimal(bar.high),
                "low": decimals.format_decimal(bar.low),
                "close": decimals.format_decimal(bar.close),
                "volume": decimals.format_decimal(bar.volume),
                "time": iso_utc(bar.start_ms),
            }
        )
    return values


def render_message(template: str, values: Mapping[str, str]) -> str:
    """Fills ``{{name}}`` placeholders; unknown ones stay as written.

    Args:
        template: Message with placeholders.
        values: Placeholder values (see ``placeholders``).

    Returns:
        The message.
    """

    def replace(match: re.Match[str]) -> str:
        """Returns a placeholder's value, or the placeholder itself.

        Args:
            match: One placeholder.

        Returns:
            Replacement text.
        """
        return values.get(match.group(1), match.group(0))

    return _PLACEHOLDER.sub(replace, template)
