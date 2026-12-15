# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Pure helpers and unsupported-read guards of the Deriv adapter."""

from __future__ import annotations

import decimal

import pytest

from joseph.domain import clock
from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import timeframes
from joseph.market_data.adapters import base
from joseph.market_data.adapters import deriv_ws

INSTRUMENT = instruments.InstrumentId.parse("deriv:spot:EURUSD")
"""A canonical Deriv spot instrument."""


def _candle() -> market.Candle:
    """Builds one closed minute candle.

    Returns:
        A final candle at 100.0.
    """
    return base.make_candle(
        instrument_id=INSTRUMENT,
        timeframe=timeframes.Timeframe.M1,
        start_ms=0,
        open_=decimal.Decimal(100),
        high=decimal.Decimal(100),
        low=decimal.Decimal(100),
        close=decimal.Decimal(100),
        base_volume=decimal.Decimal(1),
        now_ms=60_000,
        source="deriv.ws",
    )


class RecordingStream:
    """Yields one candle and records the close.

    Attributes:
        candle: The only candle of the stream.
        closed: Whether ``aclose`` ran.
    """

    def __init__(self, candle: market.Candle) -> None:
        """Initializes with the candle to yield.

        Args:
            candle: The only candle of the stream.
        """
        self.candle = candle
        self.closed = False
        self._done = False

    def __aiter__(self) -> RecordingStream:
        """Returns the stream as its own iterator.

        Returns:
            This stream.
        """
        return self

    async def __anext__(self) -> market.Candle:
        """Yields the candle once, then stops.

        Returns:
            The configured candle.

        Raises:
            StopAsyncIteration: After the candle was yielded.
        """
        if self._done:
            raise StopAsyncIteration
        self._done = True
        return self.candle

    async def aclose(self) -> None:
        """Records the close."""
        self.closed = True


def test_split_symbol_reads_pair_display_names() -> None:
    """Display names split three-letter pairs; anything else quotes PTS."""
    assert deriv_ws.split_symbol("frxEURGBP", "EUR/GBP") == ("EUR", "GBP")
    assert deriv_ws.split_symbol("OTHER", "EUR/GBP") == ("EUR", "GBP")
    assert deriv_ws.split_symbol("OTHER", "EUR/G") == ("OTHER", "PTS")
    assert deriv_ws.split_symbol("OTHER", "EUR/123") == ("OTHER", "PTS")
    assert deriv_ws.split_symbol("OTHER", "no slash") == ("OTHER", "PTS")


def test_adapter_reports_venue_raw_prices_and_capabilities() -> None:
    """The adapter serves Deriv spot with raw prices and REST history."""
    adapter = deriv_ws.DerivAdapter(clock.ManualClock(5000))
    assert adapter.venue is instruments.Venue.DERIV
    assert (
        adapter.price_adjustment(timeframes.Timeframe.M1)
        is market.PriceAdjustment.RAW
    )
    caps = adapter.capabilities()
    assert caps.venue is instruments.Venue.DERIV
    assert caps.market_types == (instruments.MarketType.SPOT,)
    assert caps.market_data.rest_history
    assert caps.market_data.native_ws_candles


async def test_unsupported_reads_raise_without_touching_the_network() -> None:
    """Bulk quotes, books, open interest, funding and trades all refuse."""
    adapter = deriv_ws.DerivAdapter(clock.ManualClock(0))
    with pytest.raises(errors.UnsupportedError):
        await adapter.fetch_snapshots()
    with pytest.raises(errors.UnsupportedError):
        await adapter.fetch_order_book(INSTRUMENT, 5)
    with pytest.raises(errors.UnsupportedError):
        await adapter.fetch_open_interest(INSTRUMENT)
    with pytest.raises(errors.UnsupportedError):
        await adapter.fetch_funding(INSTRUMENT)
    with pytest.raises(errors.UnsupportedError):
        await adapter.fetch_trades(INSTRUMENT, 0, 60_000)
    with pytest.raises(errors.UnsupportedError):
        [trade async for trade in adapter.stream_trades(INSTRUMENT)]


async def test_uncovered_wraps_each_candle_and_closes_the_source() -> None:
    """The wrapper proves one candle per update and closes the source."""
    stream = RecordingStream(_candle())
    updates = [update async for update in deriv_ws._uncovered(stream)]
    assert len(updates) == 1
    assert len(updates[0].candles) == 1
    assert updates[0].candles[0].close == decimal.Decimal(100)
    assert stream.closed
