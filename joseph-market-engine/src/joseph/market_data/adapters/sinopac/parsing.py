# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Shioaji kbars, ticks and bid/ask quotes parsed into domain objects."""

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
from joseph.market_data.adapters.sinopac import constants
from joseph.market_data.adapters.sinopac import times
from joseph.market_data.domain import books
from joseph.market_data.domain import candles as candle_rules
from joseph.market_data.domain import session_bars


def tick_side(tick_type: object) -> market.AggressorSide:
    """Maps Shioaji ``tick_type`` to a classified side.

    Args:
        tick_type: ``1`` 外盤 (at the ask: buy), ``2`` 內盤 (at the bid:
            sell), ``0`` undetermined.

    Returns:
        Side (``UNKNOWN`` for 0 and anything else).
    """
    try:
        code = int(str(tick_type))
    except ValueError:
        return market.AggressorSide.UNKNOWN
    if code == 1:
        return market.AggressorSide.BUY
    if code == 2:
        return market.AggressorSide.SELL
    return market.AggressorSide.UNKNOWN


def trade_id(code: str, day: datetime.date, cumulative_lots: int) -> str:
    """Builds a trade id from the day volume after the trade.

    The cumulative day volume rises with every trade, so it identifies a
    trade within a day in both the tick history (summed) and the stream
    (``total_volume``).

    Args:
        code: Security code.
        day: Trading date.
        cumulative_lots: Day volume through this trade, in lots.

    Returns:
        Id such as ``2330-20261123-1532``.
    """
    return f"{code}-{day:%Y%m%d}-{cumulative_lots}"


def _column(rows: Any, name: str) -> list[Any]:
    """Reads one column of a columnar SDK result.

    Args:
        rows: ``Ticks`` or ``KBars`` (attributes or mapping).
        name: Column.

    Returns:
        Values (empty when absent).
    """
    value = (
        rows.get(name)
        if isinstance(rows, Mapping)
        else getattr(rows, name, None)
    )
    return list(value or [])


def parse_kbars(
    rows: Any,
    instrument_id: instruments.InstrumentId,
    *,
    fetched_ms: int,
) -> list[market.Candle]:
    """Converts ``KBars`` to final one-minute session bars.

    A kbar labeled ``t`` holds the minute ``[t - 1m, t)``; the 13:30 label
    holds the closing auction. Bars outside XTAI sessions and bars that had
    not ended by the query (minus a settle margin) are dropped.

    Args:
        rows: ``KBars`` columns.
        instrument_id: Instrument.
        fetched_ms: When the query returned.

    Returns:
        Ascending final candles (volume in shares, turnover in TWD).
    """
    calendar = sessions.XTAI
    labels = _column(rows, "ts")
    columns = [
        _column(rows, name)
        for name in ("Open", "High", "Low", "Close", "Volume", "Amount")
    ]
    out: dict[int, market.Candle] = {}
    for index, label in enumerate(labels):
        try:
            end = times.wall_ms(int(label))
            values = [column[index] for column in columns]
            open_, high, low, close = (
                decimals.to_decimal(value) for value in values[:4]
            )
            volume = decimals.to_decimal(values[4]) * constants.LOT
            amount = decimals.to_decimal(values[5])
        except (ValueError, IndexError, TypeError, decimal.InvalidOperation):
            continue
        start = end - constants._M1.duration_ms
        session = times._session_of(start)
        if (
            session is None
            or start >= session.close_ms
            or not calendar.is_aligned(constants._M1, start)
            or times.settled_ms(start, constants._M1)
            > fetched_ms - constants.KBAR_SETTLE_MS
        ):
            continue
        out[start] = session_bars.candle(
            instrument_id=instrument_id,
            timeframe=constants._M1,
            start_ms=start,
            open_=open_,
            high=high,
            low=low,
            close=close,
            base_volume=volume,
            now_ms=fetched_ms,
            source=constants.KBAR_SOURCE,
            is_final=True,
            quote_turnover=amount,
            event_ts_ms=end,
        )
    return [out[start] for start in sorted(out)]


@dataclasses.dataclass(frozen=True, slots=True)
class DayTicks:
    """One session's regular board-lot trades from the tick history.

    Attributes:
        trades: Trades inside ``[open, close + grace)``, ascending.
        cumulative: Day volume in lots through each trade.
        fetched_ms: When the query returned.
    """

    trades: tuple[market.Trade, ...]
    cumulative: tuple[int, ...]
    fetched_ms: int


def parse_ticks(
    rows: Any,
    instrument_id: instruments.InstrumentId,
    day: datetime.date,
    *,
    fetched_ms: int,
) -> DayTicks:
    """Converts a day's ``Ticks`` to trades.

    Volumes are lots (converted to shares); ``tick_type`` gives the
    classified side. Ticks outside the session (the 14:30 after-hours
    fixed-price match) count towards the cumulative volume but are not
    returned.

    Args:
        rows: ``Ticks`` columns (an ``AllDay`` query).
        instrument_id: Instrument.
        day: Trading date.
        fetched_ms: Receipt time.

    Returns:
        Trades and cumulative volumes.
    """
    code = instrument_id.venue_market_id
    stamps = _column(rows, "ts")
    closes = _column(rows, "close")
    volumes = _column(rows, "volume")
    types = _column(rows, "tick_type")
    trades: list[market.Trade] = []
    cumulative: list[int] = []
    total = 0
    for index, stamp in enumerate(stamps):
        try:
            ts = times.wall_ms(int(stamp))
            lots = int(volumes[index])
            price = decimals.to_decimal(closes[index])
        except (ValueError, IndexError, TypeError, decimal.InvalidOperation):
            continue
        if lots <= 0:
            continue
        total += lots
        if times._session_of(ts) is None or times.taipei_day(ts) != day:
            continue
        trades.append(
            _trade(
                instrument_id,
                trade_id=trade_id(code, day, total),
                ts_ms=ts,
                received_ms=fetched_ms,
                price=price,
                lots=lots,
                side=tick_side(types[index] if index < len(types) else 0),
            )
        )
        cumulative.append(total)
    return DayTicks(tuple(trades), tuple(cumulative), fetched_ms)


def _trade(
    instrument_id: instruments.InstrumentId,
    *,
    trade_id: str,
    ts_ms: int,
    received_ms: int,
    price: decimal.Decimal,
    lots: int,
    side: market.AggressorSide,
) -> market.Trade:
    """Builds a board-lot trade.

    Args:
        instrument_id: Instrument.
        trade_id: Trade id (see the module function ``trade_id``).
        ts_ms: Trade time.
        received_ms: Receipt time.
        price: Price.
        lots: Board lots.
        side: Classified side from ``tick_type``.

    Returns:
        Trade (``is_aggregated``: one tick may hold several fills).
    """
    quantity = decimal.Decimal(lots) * constants.LOT
    return market.Trade(
        instrument_id=instrument_id,
        trade_id=trade_id,
        venue_event_ts_ms=ts_ms,
        received_at_ms=received_ms,
        price=price,
        base_quantity=quantity,
        aggressor_side=side,
        is_aggregated=True,
        quote_quantity=price * quantity,
    )


def _book_levels(
    prices: Iterable[Any], sizes: Iterable[Any]
) -> list[tuple[decimal.Decimal, decimal.Decimal]]:
    """Parses one side of a ``BidAskSTKv1``.

    Args:
        prices: Level prices (str).
        sizes: Level sizes (lots).

    Returns:
        ``(price, shares)`` levels with a positive price and size.
    """
    out = []
    for price_text, size in zip(prices, sizes, strict=False):
        try:
            price = decimals.to_decimal(str(price_text))
            lots = decimals.to_decimal(size)
        except (ValueError, decimal.InvalidOperation):
            continue
        if price > 0 and lots > 0:
            out.append((price, lots * constants.LOT))
    return out


def parse_book(
    bidask: Any, instrument_id: instruments.InstrumentId, received_ms: int
) -> market.OrderBook:
    """Converts a ``BidAskSTKv1`` to a five-level book in shares.

    Args:
        bidask: Bid/ask update.
        instrument_id: Instrument.
        received_ms: Receipt time.

    Returns:
        Order book (empty and market-order levels skipped).
    """
    return books.snapshot_book(
        instrument_id,
        _book_levels(bidask.bid_price or [], bidask.bid_volume or []),
        _book_levels(bidask.ask_price or [], bidask.ask_volume or []),
        ts_ms=times.local_ms(bidask.datetime),
        received_ms=received_ms,
        source=constants.BOOK_SOURCE,
    )


def minute_bars(
    trades: Sequence[market.Trade],
    instrument_id: instruments.InstrumentId,
    *,
    from_ms: int,
    proven_ms: int,
    now_ms: int,
    final_only: bool = False,
) -> list[market.Candle]:
    """Folds trades of one complete interval into one-minute bars.

    ``trades`` must hold every trade from ``from_ms`` until ``proven_ms``
    (and may hold later ones). The minute holding ``from_ms`` is partial
    (omitted) unless ``from_ms`` is a minute start; a bar is final once
    ``proven_ms`` passed its settle time (the closing grace for a
    session's last minute). Minutes without trades have no bar. Buy
    volume is the classified ``tick_type`` side and is ``None`` when any
    trade of the bar is undetermined.

    Args:
        trades: Ascending trades (earlier ones and trades outside sessions
            are ignored).
        instrument_id: Instrument.
        from_ms: Start of the complete interval.
        proven_ms: Every trade before this time is present.
        now_ms: Receipt time stamped on the bars.
        final_only: Drop bars that are not final.

    Returns:
        Ascending candles.
    """
    calendar = sessions.XTAI
    groups: dict[int, list[market.Trade]] = {}
    for trade in trades:
        ts = trade.venue_event_ts_ms
        if ts < from_ms or times._session_of(ts) is None:
            continue
        groups.setdefault(calendar.floor(constants._M1, ts), []).append(trade)
    out = []
    for start, group in sorted(groups.items()):
        if start < from_ms:
            continue
        final = times.settled_ms(start, constants._M1) <= proven_ms
        if final_only and not final:
            continue
        unknown = any(
            t.aggressor_side is market.AggressorSide.UNKNOWN for t in group
        )
        buy = sum(
            (
                t.base_quantity
                for t in group
                if t.aggressor_side is market.AggressorSide.BUY
            ),
            decimals.ZERO,
        )
        prices = [t.price for t in group]
        out.append(
            session_bars.candle(
                instrument_id=instrument_id,
                timeframe=constants._M1,
                start_ms=start,
                open_=prices[0],
                high=max(prices),
                low=min(prices),
                close=prices[-1],
                base_volume=sum(
                    (t.base_quantity for t in group), decimals.ZERO
                ),
                now_ms=now_ms,
                source=constants.TICK_SOURCE,
                is_final=final,
                quote_turnover=sum(
                    (t.price * t.base_quantity for t in group), decimals.ZERO
                ),
                event_ts_ms=group[-1].venue_event_ts_ms,
                taker_buy_base_volume=None if unknown else buy,
                taker_buy_method=market.BuyVolumeMethod.CLASSIFIED,
            )
        )
    return out


def whole_minutes(
    span: candle_rules.Span, *, grace: bool = True
) -> candle_rules.Span | None:
    """Shrinks a span to the XTAI minutes it settles completely.

    Args:
        span: ``[from, to)`` data-time span.
        grace: Whether a session's last minute also needs the closing
            grace (trade-built bars) or only its end (snapshot bars).

    Returns:
        ``[first minute start, end of the last settled minute)``, or
        ``None`` when no minute lies wholly inside.
    """
    calendar = sessions.XTAI
    low, high = span
    try:
        first = calendar.ceil(constants._M1, low)
        last = calendar.floor(constants._M1, high)
    except ValueError:
        return None
    done = (
        times.settled_ms(last, constants._M1)
        if grace
        else calendar.end_of(constants._M1, last)
    )
    if done > high:
        try:
            last = calendar.shift(constants._M1, last, -1)
        except ValueError:
            return None
    end = calendar.end_of(constants._M1, last)
    if last < first or end <= first:
        return None
    return first, end
