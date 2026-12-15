# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Conversion of Alpaca bar rows into session candles.

Minute bars (``b``) arrive right after each minute and
``updatedBars`` (``u``) revise them; daily bars (``d``) carry
the whole New York day and are re-stamped from New York
midnight to the XNYS session. ``_proven`` and ``unsettled``
state how far a delivered range is complete.
"""

from __future__ import annotations

import dataclasses
import datetime
import decimal
from collections.abc import Iterable
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any

from joseph.domain import decimals
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import sessions
from joseph.domain import timeframes
from joseph.market_data.adapters import base
from joseph.market_data.adapters.alpaca import constants
from joseph.market_data.adapters.alpaca import stamps
from joseph.market_data.domain import candles as candle_rules
from joseph.market_data.domain import heatmap_metrics
from joseph.market_data.domain import session_bars


def _bar(
    row: Mapping[str, Any],
    instrument_id: instruments.InstrumentId,
    timeframe: timeframes.Timeframe,
    start_ms: int,
    now_ms: int,
    *,
    is_final: bool,
    source: str,
) -> market.Candle:
    """Converts an Alpaca bar object ``{t,o,h,l,c,v,n,vw}``.

    Args:
        row: Bar.
        instrument_id: Instrument.
        timeframe: Resolution.
        start_ms: Session-aligned start.
        now_ms: Receipt time.
        is_final: Finality.
        source: Provenance label.

    Returns:
        Candle.
    """
    return session_bars.candle(
        instrument_id=instrument_id,
        timeframe=timeframe,
        start_ms=start_ms,
        open_=base.dec(row["o"]),
        high=base.dec(row["h"]),
        low=base.dec(row["l"]),
        close=base.dec(row["c"]),
        base_volume=base.dec(row["v"]),
        now_ms=now_ms,
        source=source,
        is_final=is_final,
        trade_count=int(row["n"]) if row.get("n") is not None else None,
    )


def minute_bar(
    row: Mapping[str, Any],
    instrument_id: instruments.InstrumentId,
    now_ms: int,
    *,
    settled_before_ms: int,
    source: str,
) -> market.Candle | None:
    """Converts a minute bar inside the XNYS session.

    Args:
        row: Alpaca bar.
        instrument_id: Instrument.
        now_ms: Receipt time.
        settled_before_ms: Bars ending by then are final.
        source: Provenance label.

    Returns:
        Candle, or ``None`` for minutes outside the XNYS session
        (extended hours).
    """
    start = stamps.rfc3339_ms(str(row["t"]))
    calendar = sessions.XNYS
    if not calendar.is_open(start) or not calendar.is_aligned(
        constants._M1, start
    ):
        return None
    end = calendar.end_of(constants._M1, start)
    return _bar(
        row,
        instrument_id,
        constants._M1,
        start,
        now_ms,
        is_final=end <= settled_before_ms,
        source=source,
    )


def daily_bar(
    row: Mapping[str, Any],
    instrument_id: instruments.InstrumentId,
    now_ms: int,
    *,
    delay_ms: int,
    source: str,
) -> market.Candle | None:
    """Re-stamps an Alpaca daily bar (New York midnight) to its session.

    The bar aggregates the whole New York day, so it is final only after
    that day has ended (extended-hours trades update its volume).

    Args:
        row: Alpaca bar.
        instrument_id: Instrument.
        now_ms: Receipt time.
        delay_ms: Entitlement delay in milliseconds.
        source: Provenance label.

    Returns:
        Candle, or ``None`` when the day is not an XNYS session.
    """
    # ``t`` is New York midnight; the hour of margin keeps a stamp up to an
    # hour early (for example one made with the other DST offset) on its day.
    day = stamps.ny_date(stamps.rfc3339_ms(str(row["t"])) + 3_600_000)
    session = sessions.XNYS.session(day)
    if session is None:
        return None
    day_end = datetime.datetime.combine(
        day + datetime.timedelta(days=1), datetime.time(0), tzinfo=stamps._NY
    )
    final = int(day_end.timestamp() * 1000) + delay_ms <= now_ms
    return _bar(
        row,
        instrument_id,
        constants._D1,
        session.open_ms,
        now_ms,
        is_final=final,
        source=source,
    )


def heatmap_bar(row: Mapping[str, Any]) -> heatmap_metrics.DailyBar | None:
    """Converts an Alpaca daily bar for heatmap metrics.

    Args:
        row: Alpaca bar (``t`` at New York midnight, ``o``/``h``/``l``/``c``,
            ``v`` and optional ``vw``).

    Returns:
        Bar on its New York date, or None when a field is missing.
    """
    try:
        day = stamps.ny_date(stamps.rfc3339_ms(str(row["t"])) + 3_600_000)
        values = [
            decimals.to_decimal(row[key]) for key in ("o", "h", "l", "c", "v")
        ]
    except (KeyError, ValueError, TypeError, decimal.InvalidOperation):
        return None
    return heatmap_metrics.DailyBar(
        day,
        open=values[0],
        high=values[1],
        low=values[2],
        close=values[3],
        volume=values[4],
        vwap=base.opt_dec(row.get("vw")),
    )


def _proven(
    rows: Sequence[Mapping[str, Any]], settled_ms: int, complete: bool
) -> int:
    """Returns how far a REST bar range is complete.

    Args:
        rows: Raw Alpaca bars, ascending.
        settled_ms: Time before which delivered bars are final.
        complete: Whether every page was read.

    Returns:
        ``settled_ms``; when the page cap cut the range, at most the start
        of the last bar read (bars after it were not delivered).
    """
    if complete or not rows:
        return settled_ms
    return min(settled_ms, stamps.rfc3339_ms(str(rows[-1]["t"])))


def unsettled(
    rows: Iterable[market.Candle], holes: Sequence[candle_rules.Span]
) -> list[market.Candle]:
    """Reopens bars overlapping a slot whose data is still incomplete.

    Args:
        rows: Bars.
        holes: Slots still awaiting data (e.g. a pending closing print).

    Returns:
        The bars, those overlapping a hole made non-final.
    """
    reopened = []
    for bar in rows:
        pending = bar.is_final and any(
            low < bar.end_ms and bar.start_ms < high for low, high in holes
        )
        reopened.append(
            dataclasses.replace(bar, is_final=False) if pending else bar
        )
    return reopened
