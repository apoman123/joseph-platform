# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Deep history in a long-running process whose store is already full.

The store keeps a bounded number of bars per series. A window older than
everything the store holds used to be fetched, merged and then evicted at
once as the oldest bars, so a long-running process reported it as gaps
while a fresh process served it.
"""

from __future__ import annotations

import decimal

from joseph.domain import clock as clock_lib
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import quality
from joseph.domain import timeframes
from joseph.market_data.adapters import mock
from joseph.market_data.app import candle_store
from joseph.market_data.app import feed_router
from joseph.market_data.app import registry
from joseph.market_data.app import service

_NOW = 1_795_278_000_000
_BTC = instruments.InstrumentId.parse("mock:perp:BTCUSD")
_M1 = timeframes.Timeframe.M1
_MINUTE = 60_000
_BOUND = 200


def _service(
    clock: clock_lib.Clock, store: candle_store.CandleStore
) -> service.MarketDataService:
    """Builds a service over the DEMO venue and ``store``.

    Args:
        clock: Clock shared with the venue.
        store: Candle store of the service.

    Returns:
        The service.
    """
    venue = mock.MockAdapter(clock)
    adapters: dict[instruments.Venue, mock.MockAdapter] = {venue.venue: venue}
    return service.MarketDataService(
        adapters,
        registry.InstrumentRegistry(adapters),
        store,
        feed_router.FeedRouter(adapters, store, clock),
        clock,
    )


async def test_deep_window_is_served_by_a_full_store() -> None:
    """A window older than the store's bound is served without gaps."""
    clock = clock_lib.ManualClock(_NOW + 1)
    store = candle_store.CandleStore(max_bars_per_series=_BOUND)
    svc = _service(clock, store)
    recent = await svc.get_batch(_BTC, _M1, limit=_BOUND)
    assert recent.complete
    to_ms = _NOW - 10 * _BOUND * _MINUTE
    deep = await svc.get_batch(
        _BTC, _M1, from_ms=to_ms - 100 * _MINUTE, to_ms=to_ms, limit=100
    )
    assert deep.gaps == ()
    assert len(deep.candles) == 100
    again = await svc.get_batch(_BTC, _M1, limit=50)
    assert again.complete
    assert len(again.candles) == 50


def test_merged_bars_outlive_older_and_newer_bars() -> None:
    """Eviction spares the bars just merged: older first, then newer."""
    store = candle_store.CandleStore(max_bars_per_series=5)
    bars = [_bar(_NOW - (20 - i) * _MINUTE) for i in range(20)]
    store.upsert_many(bars[15:])
    store.upsert_many(bars[:3])
    kept = [c.start_ms for c in store.range(_BTC, _M1, 0, _NOW)]
    assert kept == [c.start_ms for c in [*bars[:3], *bars[15:17]]]
    store.upsert_many(bars[:10])
    kept = [c.start_ms for c in store.range(_BTC, _M1, 0, _NOW)]
    assert kept == [c.start_ms for c in bars[5:10]]


def _bar(start_ms: int) -> market.Candle:
    """Builds a flat final one-minute bar.

    Args:
        start_ms: Bar start, epoch milliseconds.

    Returns:
        The bar, all prices and the volume 1.
    """
    one = decimal.Decimal(1)
    return market.Candle(
        instrument_id=_BTC,
        timeframe=_M1,
        start_ms=start_ms,
        end_ms=start_ms + _MINUTE,
        open=one,
        high=one,
        low=one,
        close=one,
        base_volume=one,
        is_final=True,
        source="fake.rest",
        feed_state=quality.FeedState.LIVE,
        received_at_ms=start_ms + _MINUTE,
    )
