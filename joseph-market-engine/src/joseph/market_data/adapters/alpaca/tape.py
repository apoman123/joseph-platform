# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Alpaca trade parsing, live previews and Lee-Ready classification.

The tape publishes no aggressor side, so trades are classified
with Lee-Ready against the prevailing NBBO held in a
``QuoteBook``; live trades fold into the session's unfinished
bar as previews.
"""

from __future__ import annotations

import dataclasses
import decimal
from collections.abc import Iterable
from collections.abc import Mapping
from typing import Any

from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import quality
from joseph.domain import sessions
from joseph.domain import timeframes
from joseph.market_data.adapters import base
from joseph.market_data.adapters.alpaca import constants
from joseph.market_data.adapters.alpaca import stamps
from joseph.market_data.domain import classification
from joseph.market_data.domain import us_trade_bars


def parse_trade(
    row: Mapping[str, Any], side: market.AggressorSide
) -> us_trade_bars.TapeTrade:
    """Converts an Alpaca trade ``{i,x,p,s,c,t,z}``.

    Args:
        row: REST trade or ``t`` stream message.
        side: Classified side.

    Returns:
        Tape trade (id = exchange code + trade id).
    """
    return us_trade_bars.TapeTrade(
        trade_id=f"{row.get('x', '')}:{row['i']}",
        ts_ms=stamps.rfc3339_ms(str(row["t"])),
        price=base.dec(row["p"]),
        size=base.dec(row["s"]),
        conditions=tuple(str(c) for c in row.get("c") or ()),
        tape=str(row["z"]) if row.get("z") is not None else None,
        side=side,
    )


def to_market_trade(
    trade: us_trade_bars.TapeTrade,
    instrument_id: instruments.InstrumentId,
    now_ms: int,
) -> market.Trade:
    """Converts a tape trade to a public trade (no venue aggressor side).

    Args:
        trade: Tape trade.
        instrument_id: Instrument.
        now_ms: Receipt time.

    Returns:
        Trade with ``UNKNOWN`` aggressor (the tape publishes none).
    """
    return market.Trade(
        instrument_id=instrument_id,
        trade_id=trade.trade_id,
        venue_event_ts_ms=trade.ts_ms,
        received_at_ms=now_ms,
        price=trade.price,
        base_quantity=trade.size,
        aggressor_side=market.AggressorSide.UNKNOWN,
        is_aggregated=False,
    )


def trade_preview(
    payload: Mapping[str, Any],
    instrument: instruments.InstrumentId,
    timeframe: timeframes.Timeframe,
    previous: market.Candle | None,
    now_ms: int,
) -> market.Candle | None:
    """Updates an unfinished session bar from a qualifying live trade.

    Args:
        payload: Alpaca trade message with price, size, time and conditions.
        instrument: Exact stock or ETF identifier.
        timeframe: Minute or daily base resolution.
        previous: Existing bar for the trade's bucket, or None.
        now_ms: Receipt time in epoch milliseconds.

    Returns:
        Live unfinished preview, or the previous bar for an out-of-session,
        earlier-session or out-of-order trade. Only current-session trades
        form previews; older authoritative corrections are normalized
        separately.
    """
    trade = parse_trade(payload, market.AggressorSide.UNKNOWN)
    calendar = sessions.XNYS
    if not calendar.is_open(trade.ts_ms) or stamps.ny_date(
        trade.ts_ms
    ) != stamps.ny_date(now_ms):
        return previous
    start = calendar.floor(timeframe, trade.ts_ms)
    if previous is not None and previous.start_ms != start:
        previous = None
    if (
        previous is not None
        and previous.event_ts_ms is not None
        and trade.ts_ms < previous.event_ts_ms
    ):
        return previous
    # The fold primitive applies the tape's sale-condition rules to any
    # ordered prints, including trades inside an unfinished regular bar.
    bar = us_trade_bars.fold_closing_prints(
        previous,
        [trade],
        instrument_id=instrument,
        timeframe=timeframe,
        start_ms=start,
        now_ms=now_ms,
        source=f"{constants.SOURCE}.trades.ws",
        is_final=False,
    )
    if bar is None:
        return None
    return dataclasses.replace(
        bar,
        source=f"{constants.SOURCE}.trades.ws",
        feed_state=quality.FeedState.LIVE,
    )


def changed_candle(
    previous: market.Candle | None, candle: market.Candle
) -> bool:
    """Checks whether a candle differs from the last one emitted.

    Aggregates are rebuilt on every event with a new receipt time, so the
    receipt time is ignored.

    Args:
        previous: Last emitted candle of the bar, if any.
        candle: New candle.

    Returns:
        True when any value or the finality changed.
    """
    if previous is None:
        return True
    return dataclasses.replace(previous, received_at_ms=0) != (
        dataclasses.replace(candle, received_at_ms=0)
    )


class QuoteBook:
    """Recent NBBO quotes of one symbol for Lee-Ready classification."""

    def __init__(self, capacity: int = 4_096) -> None:
        """Initializes an empty book.

        Args:
            capacity: Quotes kept; the oldest are dropped beyond it.
        """
        self._times: list[int] = []
        self._quotes: list[
            tuple[decimal.Decimal | None, decimal.Decimal | None]
        ] = []
        self._capacity = capacity

    def add(self, row: Mapping[str, Any]) -> None:
        """Records a quote ``{bp, ap, t}`` (0 means no bid/ask).

        Args:
            row: Quote.
        """
        ts = stamps.rfc3339_ms(str(row["t"]))
        bid = base.opt_dec(row.get("bp")) or None
        ask = base.opt_dec(row.get("ap")) or None
        # Quotes can arrive out of order: insert by time from the end.
        index = len(self._times)
        while index and self._times[index - 1] > ts:
            index -= 1
        self._times.insert(index, ts)
        self._quotes.insert(index, (bid, ask))
        if len(self._times) > self._capacity:
            del self._times[0]
            del self._quotes[0]

    def prevailing(
        self, ts_ms: int
    ) -> tuple[decimal.Decimal | None, decimal.Decimal | None]:
        """Returns the newest quote stamped strictly before ``ts_ms``.

        Args:
            ts_ms: Trade time.

        Returns:
            ``(bid, ask)``, ``(None, None)`` without one.
        """
        lo, hi = 0, len(self._times)
        while lo < hi:
            mid = (lo + hi) // 2
            if self._times[mid] < ts_ms:
                lo = mid + 1
            else:
                hi = mid
        return self._quotes[lo - 1] if lo else (None, None)


def classify(
    rows: Iterable[Mapping[str, Any]],
    quotes: QuoteBook,
    classifier: classification.LeeReadyClassifier,
) -> list[us_trade_bars.TapeTrade]:
    """Classifies trades with Lee-Ready against the prevailing quote.

    Only price-updating trades feed the tick test (odd lots and average
    price trades are classified but do not move the reference price).

    Args:
        rows: Alpaca trades in time order.
        quotes: Recent quotes.
        classifier: Per-symbol classifier.

    Returns:
        Classified tape trades.
    """
    out = []
    for row in rows:
        price = base.dec(row["p"])
        ts = stamps.rfc3339_ms(str(row["t"]))
        bid, ask = quotes.prevailing(ts)
        rule = us_trade_bars.update_rule(
            [str(c) for c in row.get("c") or ()], row.get("z")
        )
        if rule.high_low:
            side = classifier.classify(price, bid, ask)
        else:
            side = classification.lee_ready(
                price, bid, ask, classifier.ticks.reference(price)
            )
        out.append(parse_trade(row, side))
    return out
