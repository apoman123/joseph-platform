# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Ports of the market-data bounded context.

``MarketDataPort`` is implemented once per venue (plus mock and replay).
Adapters own authentication, reconnects, heartbeats, rate limits, venue
error mapping and timestamp normalization. A capability that is not
implemented raises ``errors.UnsupportedError``; nothing is ever fabricated.
Seconds candles are built from public trades (``stream_trades`` and
``fetch_trades``) because no perpetual venue publishes them as klines.
``CandleSource`` is the narrow read port consumed by the indicator engine.
``MembershipPort`` supplies operator-licensed index constituents to the
heatmaps.

Venues with *sparse bars* (stock exchanges: an interval without trades has
no bar) declare ``SPARSE_BARS = True`` and implement ``SparseBarsPort``,
whose fetches and streams also state the spans they delivered completely
(``candle_rules.CandleCoverage``); missing bars there had no trades and are
not gaps. Every other venue's bars are dense: a missing bar is a gap.
"""

from __future__ import annotations

import datetime
import decimal
from collections.abc import AsyncIterator
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Protocol
from typing import TypeGuard
from typing import runtime_checkable

from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import timeframes
from joseph.market_data.domain import candles as candle_rules
from joseph.market_data.domain import capabilities
from joseph.market_data.domain import health
from joseph.market_data.domain import heatmap_metrics


@runtime_checkable
class SnapshotBatchPort(Protocol):
    """Optional provider support for efficient selected-symbol snapshots."""

    async def fetch_snapshot_batch(
        self, instruments_: Sequence[instruments.InstrumentId]
    ) -> list[market.MarketSnapshot]:
        """Fetches real snapshots for explicitly selected canonical instruments.

        Args:
            instruments_: Selected instruments, never an unbounded market sweep.

        Returns:
            Available snapshots; omitted symbols remain explicitly missing.

        Raises:
            errors.UnsupportedError: If selected-symbol bulk queries are
                unsupported.
            errors.JosephError: If the provider rejects or cannot serve the
                query.
        """
        ...


@runtime_checkable
class HeatmapQuotesPort(Protocol):
    """Optional multi-symbol session quotes and daily bars for heatmaps."""

    async def fetch_session_quotes(
        self, instruments_: Sequence[instruments.InstrumentId]
    ) -> dict[instruments.InstrumentId, heatmap_metrics.SessionQuote]:
        """Fetches latest trades with the current and previous daily bars.

        Args:
            instruments_: Selected listings of one venue.

        Returns:
            Session quotes of the returned symbols; others are missing.
        """
        ...

    async def fetch_daily_bars_batch(
        self,
        instruments_: Sequence[instruments.InstrumentId],
        start: datetime.date,
    ) -> dict[instruments.InstrumentId, list[heatmap_metrics.DailyBar]]:
        """Fetches daily bars of many symbols within a request budget.

        Args:
            instruments_: Selected listings of one venue.
            start: First exchange-local date.

        Returns:
            Bars per instrument; symbols beyond the budget are missing.
        """
        ...


@runtime_checkable
class PriceAdjustmentPort(Protocol):
    """Declares a source's stable historical price policy for one server run."""

    def price_adjustment(
        self, timeframe: timeframes.Timeframe
    ) -> market.PriceAdjustment:
        """Reports normalization without changing the raw quote/order path.

        Args:
            timeframe: Requested chart or analysis resolution.

        Returns:
            Historical price policy, fixed by backend source configuration.
        """
        ...


@runtime_checkable
class HistoricalPriceNormalizationPort(Protocol):
    """Normalize raw archive prices before using adjusted history."""

    async def adjust_historical_prices(
        self, bars: Sequence[market.Candle]
    ) -> list[market.Candle]:
        """Converts native constituents using verified provider action evidence.

        Args:
            bars: Raw archived constituents for one exchange instrument.

        Returns:
            Candles in the provider's historical price/quantity basis; an empty
            list when an adjusted source cannot safely use the archive.
            Native archived observations are never mutated.

        Raises:
            errors.VenueUnavailableError: If required evidence cannot be read.
        """
        ...


@runtime_checkable
class PriceBasisPort(Protocol):
    """Reads the provider's current corporate-action factors of a listing.

    The market-data service compares them across its fifteen-minute
    adjustment epochs: cached adjusted history is dropped only when a
    factor changed (a new split, dividend or provider correction), instead
    of on every epoch.
    """

    async def price_basis(
        self,
        instrument: instruments.InstrumentId,
        start_ms: int,
        end_ms: int,
    ) -> Mapping[int, decimal.Decimal]:
        """Reads confirmed factors of the past sessions in a window.

        Args:
            instrument: Exact exchange instrument.
            start_ms: Inclusive UTC start, epoch milliseconds.
            end_ms: Exclusive UTC end, epoch milliseconds (sessions of the
                current exchange date are left out).

        Returns:
            Daily session start (UTC milliseconds) mapped to the factor the
            provider's historical prices of that session carry now.

        Raises:
            errors.JosephError: If the evidence cannot be read; the caller
                then treats the basis as unknown.
        """
        ...


class MarketDataPort(Protocol):
    """Venue market-data adapter."""

    @property
    def venue(self) -> instruments.Venue:
        """The venue this adapter serves."""
        ...

    def capabilities(self) -> capabilities.VenueCapabilities:
        """Returns the implemented and verified capabilities."""
        ...

    async def list_instruments(self) -> list[instruments.Instrument]:
        """Lists tradable and recently delisted instruments.

        Returns:
            Instruments with precision metadata.
        """
        ...

    async def fetch_candles(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        start_ms: int,
        end_ms: int,
        limit: int | None = None,
    ) -> list[market.Candle]:
        """Fetches historical candles whose start lies in [start, end).

        Args:
            instrument: Exact venue instrument.
            timeframe: Resolution.
            start_ms: Inclusive start, epoch milliseconds.
            end_ms: Exclusive end, epoch milliseconds.
            limit: Optional maximum number of most recent bars.

        Returns:
            Ascending candles; the in-progress bar has ``is_final=False``.
        """
        ...

    async def fetch_snapshot(
        self, instrument: instruments.InstrumentId
    ) -> market.MarketSnapshot:
        """Fetches the latest market snapshot.

        Args:
            instrument: Exact venue instrument.

        Returns:
            Snapshot with missing fields left ``None``.
        """
        ...

    async def fetch_snapshots(self) -> list[market.MarketSnapshot]:
        """Fetches snapshots for every instrument in bulk (for screening).

        Returns:
            Snapshots; per-symbol-only data (e.g. Binance OI) may be ``None``.
        """
        ...

    async def fetch_order_book(
        self, instrument: instruments.InstrumentId, depth: int
    ) -> market.OrderBook:
        """Fetches an order-book snapshot.

        Args:
            instrument: Exact venue instrument.
            depth: Levels per side requested.

        Returns:
            Order-book snapshot.
        """
        ...

    async def fetch_open_interest(
        self, instrument: instruments.InstrumentId
    ) -> market.OpenInterest:
        """Fetches open interest with USD notional.

        Args:
            instrument: Exact venue instrument.

        Returns:
            Open interest.
        """
        ...

    async def fetch_funding(
        self, instrument: instruments.InstrumentId
    ) -> market.Funding:
        """Fetches the current funding rate.

        Args:
            instrument: Exact venue instrument.

        Returns:
            Funding observation.
        """
        ...

    def stream_candles(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        tracker: health.FeedHealthTracker | None = None,
    ) -> AsyncIterator[market.Candle]:
        """Streams candle updates over the venue's native WebSocket.

        Args:
            instrument: Exact venue instrument.
            timeframe: Resolution.
            tracker: Optional health tracker updated by the stream.

        Returns:
            Async iterator of updates (live and finalized bars).
        """
        ...

    def stream_trades(
        self,
        instrument: instruments.InstrumentId,
        tracker: health.FeedHealthTracker | None = None,
    ) -> AsyncIterator[market.Trade]:
        """Streams public trades over the venue's native WebSocket.

        Reconnects with backoff; after a reconnect missed trades are
        backfilled over REST where the venue supports it, otherwise a gap
        is recorded on the tracker. Duplicates are dropped by trade id.

        Args:
            instrument: Exact venue instrument.
            tracker: Optional health tracker updated by the stream.

        Returns:
            Async iterator of trades with the venue's aggressor side.

        Raises:
            errors.UnsupportedError: If the venue stream is not wired.
        """
        ...

    async def fetch_trades(
        self,
        instrument: instruments.InstrumentId,
        start_ms: int,
        end_ms: int,
        limit: int | None = None,
    ) -> list[market.Trade]:
        """Fetches public trades whose venue time lies in [start, end).

        Requests are capped per call; when the cap or ``limit`` truncates
        the range, the most recent trades are kept.

        Args:
            instrument: Exact venue instrument.
            start_ms: Inclusive start, epoch milliseconds.
            end_ms: Exclusive end, epoch milliseconds.
            limit: Optional maximum number of most recent trades.

        Returns:
            Ascending trades.

        Raises:
            errors.UnsupportedError: If the venue has no time-range trade
                history.
        """
        ...

    async def close(self) -> None:
        """Releases network resources."""
        ...


class SparseBarsPort(MarketDataPort, Protocol):
    """Adapter of a venue where an interval without trades has no bar."""

    async def fetch_candle_coverage(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        start_ms: int,
        end_ms: int,
        limit: int | None = None,
    ) -> candle_rules.CandleCoverage:
        """Fetches candles like ``fetch_candles``, with their coverage.

        Args:
            instrument: Exact venue instrument.
            timeframe: Resolution.
            start_ms: Inclusive start, epoch milliseconds.
            end_ms: Exclusive end, epoch milliseconds.
            limit: Optional maximum number of most recent bars.

        Returns:
            The candles, the spans of ``[start, end)`` whose every bar was
            delivered final, and whether the call was complete.
        """
        ...

    def stream_candle_coverage(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        tracker: health.FeedHealthTracker | None = None,
    ) -> AsyncIterator[candle_rules.CandleCoverage]:
        """Streams candle updates like ``stream_candles``, with coverage.

        Args:
            instrument: Exact venue instrument.
            timeframe: Resolution.
            tracker: Optional health tracker updated by the stream.

        Returns:
            Async iterator of updates, each with the spans the live
            connection proved complete since the previous one.
        """
        ...


def sparse_bars(adapter: MarketDataPort) -> TypeGuard[SparseBarsPort]:
    """Checks whether an adapter declares sparse bars.

    Args:
        adapter: Venue adapter (wrappers and test doubles count as dense).

    Returns:
        True when the adapter's class sets ``SPARSE_BARS = True``.
    """
    return getattr(adapter, "SPARSE_BARS", False) is True


class CandleSource(Protocol):
    """Read port for closed candles (consumed by the indicator engine)."""

    async def get_candles(
        self,
        instrument_id: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        start_ms: int,
        end_ms: int,
    ) -> Sequence[market.Candle]:
        """Returns final candles with ``start_ms`` in [start, end).

        Args:
            instrument_id: Exact venue instrument.
            timeframe: Resolution.
            start_ms: Inclusive start, epoch milliseconds.
            end_ms: Exclusive end, epoch milliseconds.

        Returns:
            Ascending final candles.
        """
        ...


class MembershipPort[MemberT](Protocol):
    """Read port for an operator-supplied index membership."""

    async def members(self) -> list[MemberT]:
        """Loads the current constituents with their metadata.

        Returns:
            Unique constituents in source order.

        Raises:
            errors.JosephError: If the membership cannot be read or is
                invalid.
        """
        ...
