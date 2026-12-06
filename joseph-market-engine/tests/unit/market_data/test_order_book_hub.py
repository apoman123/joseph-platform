# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""On-demand live books, resync and paced REST fallback of the hub.

Mirrors the Rust ``joseph_market_core::books`` tests.
"""

from __future__ import annotations

import asyncio
import decimal
from collections.abc import AsyncIterator

import pytest

from joseph.domain import clock as clock_lib
from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import market
from joseph.market_data.app import order_books
from joseph.market_data.domain import local_book

_BYBIT = instruments.InstrumentId.parse("bybit:perp:BTCUSDT")


def _snapshot(sequence: int, bid: int) -> local_book.BookSnapshot:
    """Builds a one-level snapshot.

    Args:
        sequence: Update ID.
        bid: Best bid.

    Returns:
        Snapshot received at 1 ms.
    """
    return local_book.BookSnapshot(
        bids=((decimal.Decimal(bid), decimal.Decimal(1)),),
        asks=((decimal.Decimal(1_000), decimal.Decimal(1)),),
        sequence=sequence,
        venue_ts_ms=1,
        received_at_ms=1,
    )


def _delta(sequence: int, bid: int) -> local_book.BookDelta:
    """Builds a contiguous increment.

    Args:
        sequence: Update ID.
        bid: Bid price set to one.

    Returns:
        Increment received at 1 ms.
    """
    return local_book.BookDelta(
        first=sequence,
        last=sequence,
        bids=((decimal.Decimal(bid), decimal.Decimal(1)),),
        venue_ts_ms=1,
        received_at_ms=1,
    )


class _Scripted:
    """Feed whose connections replay scripted sessions, then stay open.

    Attributes:
        sessions: Updates of each successive connection.
        opened: Connections opened.
        closed: Connections closed.
        snapshots: REST snapshots served.
    """

    def __init__(self, sessions: list[list[local_book.BookUpdate]]) -> None:
        """Initializes the feed.

        Args:
            sessions: Updates of each successive connection; later
                connections reuse the last; none means the venue rejects
                the instrument.
        """
        self.sessions = sessions
        self.opened = 0
        self.closed = 0
        self.snapshots = 0

    def capabilities(
        self, instrument: instruments.InstrumentId
    ) -> order_books.BookCapabilities:
        """Serves Bybit perpetuals.

        Args:
            instrument: Instrument.

        Returns:
            Capabilities.

        Raises:
            errors.ValidationFailedError: For other venues.
        """
        if instrument.venue is not instruments.Venue.BYBIT:
            raise errors.ValidationFailedError("not Bybit")
        return order_books.BookCapabilities(
            rule=local_book.SequenceRule.CONTIGUOUS,
            live_depth=200,
            snapshot_depth=500,
            live_source="bybit.ws",
        )

    async def snapshot(
        self, instrument: instruments.InstrumentId, depth: int
    ) -> market.OrderBook:
        """Returns an empty REST book.

        Args:
            instrument: Instrument.
            depth: Levels per side.

        Returns:
            Order book.
        """
        self.snapshots += 1
        return local_book.LocalBook(local_book.SequenceRule.CONTIGUOUS, 1).view(
            instrument, "bybit.rest", depth, 0, 0
        )

    async def connect(
        self, instrument: instruments.InstrumentId
    ) -> AsyncIterator[local_book.BookUpdate]:
        """Replays the next session, then waits.

        Args:
            instrument: Instrument.

        Yields:
            Scripted updates.

        Raises:
            errors.ValidationFailedError: When there are no sessions.
        """
        del instrument  # Unused.
        index = self.opened
        self.opened += 1
        if not self.sessions:
            raise errors.ValidationFailedError("unlisted")
        try:
            for update in self.sessions[min(index, len(self.sessions) - 1)]:
                yield update
            await asyncio.Event().wait()
        finally:
            self.closed += 1


class _Clock(clock_lib.Clock):
    """Clock the tests set by hand.

    Attributes:
        now: Current UTC milliseconds.
    """

    def __init__(self) -> None:
        """Starts at zero."""
        self.now = 0

    def now_ms(self) -> int:
        """Returns the stored time.

        Returns:
            Milliseconds.
        """
        return self.now


def _hub(
    feed: _Scripted, idle_s: float, wait_s: float
) -> order_books.OrderBookHub:
    """Builds a hub over ``feed``.

    Args:
        feed: Scripted feed.
        idle_s: Idle time of on-demand books.
        wait_s: Wait for a fresh live view.

    Returns:
        Hub.
    """
    return order_books.OrderBookHub(
        {(instruments.Venue.BYBIT, instruments.MarketType.PERP): feed},
        _Clock(),
        order_books.BookSettings(idle_after_s=idle_s, sync_wait_s=wait_s),
    )


async def _until(check: object) -> None:
    """Waits up to two seconds for ``check()`` to hold.

    Args:
        check: Zero-argument predicate.
    """
    assert callable(check)
    async with asyncio.timeout(2):
        while not check():  # noqa: ASYNC110 - polls test state
            await asyncio.sleep(0.01)


async def test_opens_books_on_demand_and_closes_them_when_idle() -> None:
    """Opens one live book for repeated snapshots and closes it once idle."""
    feed = _Scripted([[_snapshot(1, 100), _delta(2, 101)]])
    hub = _hub(feed, idle_s=0.1, wait_s=5)
    first = await hub.snapshot(_BYBIT, 10)
    assert first.source == "bybit.ws"
    assert not first.stale
    second = await hub.snapshot(_BYBIT, 10)
    assert second.source == "bybit.ws"
    assert (feed.opened, feed.snapshots, hub.live_feeds) == (1, 0, 1)
    await _until(lambda: feed.closed == 1)
    await _until(lambda: hub.live_feeds == 0)


async def test_resyncs_after_a_gap() -> None:
    """Reconnects for a new snapshot after a sequence gap."""
    feed = _Scripted(
        [
            [_snapshot(10, 100), _delta(11, 101), _delta(13, 102)],
            [_snapshot(50, 200), _delta(51, 201)],
        ]
    )
    hub = _hub(feed, idle_s=60, wait_s=5)
    await hub.snapshot(_BYBIT, 10)
    await _until(lambda: feed.opened == 2)
    async with asyncio.timeout(2):
        while (book := await hub.snapshot(_BYBIT, 10)).venue_sequence != 51:  # noqa: ASYNC110 - polls the hub
            await asyncio.sleep(0.01)
    assert book.bids[0].price == 201
    assert feed.snapshots == 0
    await hub.close()


async def test_paces_rest_fallbacks() -> None:
    """Falls back to one paced REST snapshot when the live book is late."""
    feed = _Scripted([[]])
    hub = _hub(feed, idle_s=60, wait_s=0.03)
    late = await hub.snapshot(_BYBIT, 10)
    assert late.source == "bybit.rest"
    await hub.snapshot(_BYBIT, 10)
    assert feed.snapshots == 1
    await hub.snapshot(_BYBIT, 400)
    await hub.snapshot(_BYBIT, 300)
    assert (feed.snapshots, feed.opened) == (2, 1)
    await hub.close()


async def test_remembers_rejected_instruments() -> None:
    """Answers a rejected instrument from memory instead of reconnecting."""
    feed = _Scripted([])
    hub = _hub(feed, idle_s=60, wait_s=5)
    unlisted = instruments.InstrumentId.parse("bybit:perp:NOPEUSDT")
    for _ in range(2):
        with pytest.raises(errors.ValidationFailedError, match="unlisted"):
            await hub.snapshot(unlisted, 10)
    assert (feed.opened, feed.snapshots) == (1, 0)


async def test_validates_requests() -> None:
    """Rejects bad depths and unrouted venues without opening anything."""
    feed = _Scripted([[]])
    hub = _hub(feed, idle_s=60, wait_s=0)
    for depth in (0, 1_001):
        with pytest.raises(errors.ValidationFailedError):
            await hub.snapshot(_BYBIT, depth)
    okx = instruments.InstrumentId.parse("okx:perp:BTC-USDT-SWAP")
    assert not hub.serves(okx)
    with pytest.raises(errors.ValidationFailedError):
        await hub.snapshot(okx, 10)
    assert feed.opened == 0


async def test_reports_the_top_of_open_books_only() -> None:
    """Reports the top of an open, fresh book and never opens one."""
    feed = _Scripted([[_snapshot(1, 100), _delta(2, 101)]])
    hub = _hub(feed, idle_s=60, wait_s=5)
    assert hub.live_top(_BYBIT) is None
    assert feed.opened == 0
    await hub.snapshot(_BYBIT, 10)
    assert hub.live_top(_BYBIT) == (
        decimal.Decimal(101),
        decimal.Decimal(1_000),
    )
    await hub.close()
    assert hub.live_top(_BYBIT) is None
