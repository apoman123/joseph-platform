# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Shared live order books opened on demand, with a paced REST fallback.

The Python twin of the Rust ``OrderBooks`` snapshot path. A request for an
instrument's book opens one upstream live subscription (shared by every
caller), keeps it for ``idle_after_s`` past the last request and waits up to
``sync_wait_s`` for a fresh view. Only a request for more levels than the
live feed keeps, or a feed that is not synced in time, falls back to one
REST snapshot per instrument and ``rest_every_s``, shared by concurrent
callers. A feed that loses sync (gap, checksum, crossed book) or its
connection invalidates the book and reconnects with backoff, starting again
from a venue snapshot.
"""

from __future__ import annotations

import asyncio
import contextlib
import dataclasses
import decimal
import logging
import time
from collections.abc import AsyncIterator
from collections.abc import Mapping
from typing import Protocol

from joseph.domain import clock as clock_lib
from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import market
from joseph.market_data.domain import local_book

_LOG = logging.getLogger(__name__)

FIRST_RETRY_S = 0.25
"""First delay before reconnecting a failed book feed."""
MAX_RETRY_S = 8.0
"""Longest delay between reconnects."""
THROTTLE_RETRY_S = 60.0
"""Delay after a venue throttle."""
STABLE_CONNECTION_S = 30.0
"""Connection lifetime after which the reconnect delay starts over."""
REJECTED_FOR_S = 60.0
"""Time an instrument the venue rejected is answered from memory."""
REST_ENTRY_TTL_S = 60.0
"""Age after which an unused REST fallback entry is pruned."""


@dataclasses.dataclass(frozen=True, slots=True)
class BookCapabilities:
    """What a feed offers for one instrument's order book.

    Attributes:
        rule: Numbering rule of the live increments.
        live_depth: Most levels per side the live feed maintains.
        snapshot_depth: Most levels per side one REST snapshot returns.
        live_source: Provenance label of live books, such as ``okx.ws``.
    """

    rule: local_book.SequenceRule
    live_depth: int
    snapshot_depth: int
    live_source: str


class BookFeed(Protocol):
    """Read-only port for one venue's REST books and live book messages."""

    def capabilities(
        self, instrument: instruments.InstrumentId
    ) -> BookCapabilities:
        """Returns the book capabilities of ``instrument``.

        Args:
            instrument: Instrument.

        Returns:
            Capabilities.

        Raises:
            errors.ValidationFailedError: For an instrument the feed does not
                serve (market type or native ID syntax).
        """
        ...

    async def snapshot(
        self, instrument: instruments.InstrumentId, depth: int
    ) -> market.OrderBook:
        """Fetches a one-shot REST book.

        Args:
            instrument: Instrument.
            depth: Levels per side, at most ``snapshot_depth``.

        Returns:
            Order book.
        """
        ...

    def connect(
        self, instrument: instruments.InstrumentId
    ) -> AsyncIterator[local_book.BookUpdate]:
        """Opens a live book connection.

        The iterator starts with a snapshot, continues with increments and
        ends (or raises) on disconnect; closing it releases the connection.

        Args:
            instrument: Instrument.

        Returns:
            Book updates of one connection.
        """
        ...


@dataclasses.dataclass(frozen=True, slots=True)
class BookSettings:
    """Timing of the shared books.

    Attributes:
        stale_after_ms: Age of the last applied message after which a book
            is stale.
        idle_after_s: Time a book stays open after the last request; zero
            disables live books (every request reads REST).
        sync_wait_s: Longest wait of a request for a fresh live view.
        rest_every_s: Shortest interval between two REST fallbacks of one
            instrument.
    """

    stale_after_ms: int = 5_000
    idle_after_s: float = 60.0
    sync_wait_s: float = 3.0
    rest_every_s: float = 1.0


class _Feed:
    """A running live book of one instrument.

    Attributes:
        capabilities: Capabilities resolved when the feed started.
        book: The local book.
        until: Monotonic time after which the feed is closed.
        changed: Event set on every change, then replaced.
        rejected: Reason the venue rejected the instrument, if it did.
        task: The feed task.
    """

    def __init__(self, capabilities: BookCapabilities, until: float) -> None:
        """Initializes an empty feed.

        Args:
            capabilities: Capabilities resolved when the feed started.
            until: Monotonic time after which the feed is closed.
        """
        self.capabilities = capabilities
        self.book = local_book.LocalBook(
            capabilities.rule, capabilities.live_depth
        )
        self.until = until
        self.changed = asyncio.Event()
        self.rejected: str | None = None
        self.task: asyncio.Task[None] | None = None

    def notify(self) -> None:
        """Wakes the requests waiting for a change."""
        self.changed.set()
        self.changed = asyncio.Event()


@dataclasses.dataclass(slots=True)
class _RestEntry:
    """A REST fallback snapshot and when it was fetched.

    Attributes:
        at: Monotonic fetch time.
        depth: Levels per side requested.
        book: The venue's book.
    """

    at: float
    depth: int
    book: market.OrderBook


class OrderBookHub:
    """Order-book snapshots over routed feeds, opening live books on demand."""

    def __init__(
        self,
        feeds: Mapping[
            tuple[instruments.Venue, instruments.MarketType], BookFeed
        ],
        clock: clock_lib.Clock,
        settings: BookSettings | None = None,
    ) -> None:
        """Initializes the hub.

        Args:
            feeds: Feed per venue and market type.
            clock: UTC time source of staleness.
            settings: Timing; defaults to ``BookSettings()``.
        """
        self._feeds = dict(feeds)
        self._clock = clock
        self._settings = settings or BookSettings()
        self._live: dict[instruments.InstrumentId, _Feed] = {}
        self._rest: dict[
            instruments.InstrumentId, tuple[asyncio.Lock, list[_RestEntry]]
        ] = {}
        self._rejected: dict[instruments.InstrumentId, tuple[float, str]] = {}

    def serves(self, instrument: instruments.InstrumentId) -> bool:
        """Returns whether a feed is routed for the instrument's venue.

        Args:
            instrument: Instrument.

        Returns:
            Whether the hub serves its venue and market type.
        """
        return (instrument.venue, instrument.market_type) in self._feeds

    def serves_venue(self, venue: instruments.Venue) -> bool:
        """Returns whether a feed is routed for any market type of a venue.

        Args:
            venue: Venue.

        Returns:
            Whether the hub serves a live book of the venue.
        """
        return any(routed is venue for routed, _ in self._feeds)

    @property
    def live_feeds(self) -> int:
        """Number of instruments with a running live feed."""
        return sum(
            1
            for feed in self._live.values()
            if feed.task is not None and not feed.task.done()
        )

    def live_top(
        self, instrument: instruments.InstrumentId
    ) -> tuple[decimal.Decimal, decimal.Decimal] | None:
        """Returns the best bid and ask of an open, synced, fresh live book.

        Never opens a book.

        Args:
            instrument: Instrument.

        Returns:
            ``(best_bid, best_ask)``, or ``None``.
        """
        live = self._live.get(instrument)
        if live is None or live.task is None or live.task.done():
            return None
        view = live.book.view(
            instrument,
            live.capabilities.live_source,
            1,
            self._clock.now_ms(),
            self._settings.stale_after_ms,
        )
        if view.stale or not view.bids or not view.asks:
            return None
        return view.bids[0].price, view.asks[0].price

    def _feed_of(self, instrument: instruments.InstrumentId) -> BookFeed:
        """Returns the routed feed of ``instrument``.

        Args:
            instrument: Instrument.

        Returns:
            Feed.

        Raises:
            errors.ValidationFailedError: When no feed serves it.
        """
        feed = self._feeds.get((instrument.venue, instrument.market_type))
        if feed is None:
            raise errors.ValidationFailedError(
                "venue or market type has no order book"
            )
        return feed

    async def snapshot(
        self, instrument: instruments.InstrumentId, depth: int
    ) -> market.OrderBook:
        """Returns at most ``depth`` levels per side of the book.

        Args:
            instrument: Instrument.
            depth: Levels per side, 1 to 1,000.

        Returns:
            A fresh live view, or a paced REST snapshot.

        Raises:
            errors.ValidationFailedError: For an invalid depth, an
                unserved instrument or one the venue rejected.
        """
        if not 1 <= depth <= local_book.MAX_DEPTH:
            raise errors.ValidationFailedError(
                "depth must be between 1 and 1000"
            )
        feed = self._feed_of(instrument)
        capabilities = feed.capabilities(instrument)
        rejected = self._rejected.get(instrument)
        if rejected is not None and time.monotonic() - rejected[0] < (
            REJECTED_FOR_S
        ):
            raise errors.ValidationFailedError(rejected[1])
        if (
            depth <= capabilities.live_depth
            or capabilities.live_depth >= capabilities.snapshot_depth
        ):
            view = await self._live_view(instrument, feed, capabilities, depth)
            if view is not None:
                return view
        return await self._rest_snapshot(
            instrument, feed, min(depth, capabilities.snapshot_depth)
        )

    async def _live_view(
        self,
        instrument: instruments.InstrumentId,
        feed: BookFeed,
        capabilities: BookCapabilities,
        depth: int,
    ) -> market.OrderBook | None:
        """Returns a fresh live view, holding the feed open and waiting.

        Args:
            instrument: Instrument.
            feed: Routed feed.
            capabilities: Its capabilities.
            depth: Levels per side.

        Returns:
            A fresh view, or ``None`` when none arrives in time.

        Raises:
            errors.ValidationFailedError: When the venue rejects it.
        """
        if self._settings.idle_after_s <= 0:
            return None
        live = self._hold(instrument, feed, capabilities)
        deadline = time.monotonic() + self._settings.sync_wait_s
        while True:
            if live.rejected is not None:
                raise errors.ValidationFailedError(live.rejected)
            view = live.book.view(
                instrument,
                capabilities.live_source,
                depth,
                self._clock.now_ms(),
                self._settings.stale_after_ms,
            )
            if not view.stale:
                return view
            remaining = deadline - time.monotonic()
            if remaining <= 0 or live.task is None or live.task.done():
                return None
            with contextlib.suppress(TimeoutError):
                await asyncio.wait_for(live.changed.wait(), remaining)

    def _hold(
        self,
        instrument: instruments.InstrumentId,
        feed: BookFeed,
        capabilities: BookCapabilities,
    ) -> _Feed:
        """Returns the running feed, starting it, and renews its expiry.

        Args:
            instrument: Instrument.
            feed: Routed feed.
            capabilities: Its capabilities.

        Returns:
            The running feed.
        """
        until = time.monotonic() + self._settings.idle_after_s
        live = self._live.get(instrument)
        if live is None or live.task is None or live.task.done():
            live = _Feed(capabilities, until)
            self._live[instrument] = live
            live.task = asyncio.create_task(
                self._run(instrument, feed, live),
                name=f"orderbook:{instrument}",
            )
        live.until = until
        return live

    async def _run(
        self,
        instrument: instruments.InstrumentId,
        feed: BookFeed,
        live: _Feed,
    ) -> None:
        """Runs the live book until it idles out or the venue rejects it.

        Args:
            instrument: Instrument.
            feed: Routed feed.
            live: Feed state.
        """
        try:
            await self._connect_loop(instrument, feed, live)
        finally:
            if self._live.get(instrument) is live:
                del self._live[instrument]
            live.notify()

    async def _idle(self, live: _Feed) -> None:
        """Returns once the feed has not been requested for the idle time.

        Args:
            live: Feed state.
        """
        # Requests move the deadline, so sleep until it stops moving.
        while (remaining := live.until - time.monotonic()) > 0:  # noqa: ASYNC110 - moving deadline
            await asyncio.sleep(remaining)

    async def _connect_loop(
        self,
        instrument: instruments.InstrumentId,
        feed: BookFeed,
        live: _Feed,
    ) -> None:
        """Connects, applies updates and reconnects with backoff.

        Args:
            instrument: Instrument.
            feed: Routed feed.
            live: Feed state.
        """
        retry = FIRST_RETRY_S
        idle = asyncio.ensure_future(self._idle(live))
        try:
            while True:
                connected_at = time.monotonic()
                delay = retry
                pump = asyncio.ensure_future(self._pump(instrument, feed, live))
                done, _ = await asyncio.wait(
                    {pump, idle}, return_when=asyncio.FIRST_COMPLETED
                )
                if idle in done:
                    pump.cancel()
                    with contextlib.suppress(BaseException):
                        await pump
                    return
                try:
                    pump.result()
                except errors.ValidationFailedError as err:
                    live.rejected = err.message
                    self._rejected[instrument] = (time.monotonic(), err.message)
                    return
                except errors.RateLimitedError:
                    delay = THROTTLE_RETRY_S
                except (
                    errors.JosephError,
                    OSError,
                    ValueError,
                    KeyError,
                ) as err:
                    _LOG.info("order book %s disconnected: %s", instrument, err)
                except Exception as err:  # noqa: BLE001 - a feed must survive
                    _LOG.warning("order book %s failed: %r", instrument, err)
                if time.monotonic() - connected_at >= STABLE_CONNECTION_S:
                    retry = FIRST_RETRY_S
                    delay = min(delay, retry)
                live.book.invalidate()
                live.notify()
                sleep = asyncio.ensure_future(asyncio.sleep(delay))
                done, _ = await asyncio.wait(
                    {sleep, idle}, return_when=asyncio.FIRST_COMPLETED
                )
                if idle in done:
                    sleep.cancel()
                    return
                retry = min(2 * retry, MAX_RETRY_S)
        finally:
            idle.cancel()

    async def _pump(
        self,
        instrument: instruments.InstrumentId,
        feed: BookFeed,
        live: _Feed,
    ) -> None:
        """Applies one connection's updates until it ends or loses sync.

        Args:
            instrument: Instrument.
            feed: Routed feed.
            live: Feed state.
        """
        updates = feed.connect(instrument)
        try:
            async for update in updates:
                try:
                    applied = live.book.apply(update)
                except local_book.OutOfSyncError as err:
                    _LOG.info("order book %s resyncs: %s", instrument, err)
                    return
                if applied is local_book.Applied.CHANGED:
                    live.notify()
        finally:
            closer = getattr(updates, "aclose", None)
            if closer is not None:
                await closer()

    async def _rest_snapshot(
        self,
        instrument: instruments.InstrumentId,
        feed: BookFeed,
        depth: int,
    ) -> market.OrderBook:
        """Fetches a REST book, reusing one fetched within ``rest_every_s``.

        Args:
            instrument: Instrument.
            feed: Routed feed.
            depth: Levels per side.

        Returns:
            Order book.
        """
        now = time.monotonic()
        for key in [
            key
            for key, (lock, entry) in self._rest.items()
            if not lock.locked()
            and (not entry or now - entry[0].at >= REST_ENTRY_TTL_S)
        ]:
            del self._rest[key]
        lock, entry = self._rest.setdefault(instrument, (asyncio.Lock(), []))
        async with lock:
            if (
                entry
                and entry[0].depth >= depth
                and time.monotonic() - entry[0].at < self._settings.rest_every_s
            ):
                return local_book.truncated(entry[0].book, depth)
            book = await feed.snapshot(instrument, depth)
            entry[:] = [_RestEntry(time.monotonic(), depth, book)]
            return book

    async def close(self) -> None:
        """Stops every live feed."""
        tasks = [live.task for live in self._live.values() if live.task]
        for task in tasks:
            task.cancel()
        for task in tasks:
            with contextlib.suppress(BaseException):
                await task
        self._live.clear()
