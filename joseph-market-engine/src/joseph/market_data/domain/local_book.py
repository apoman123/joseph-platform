# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Local L2 order books kept from venue snapshots and sequenced increments.

The Python twin of the Rust ``joseph_market_core::book`` module: both
services must return the same contract JSON for the same venue messages.
A ``LocalBook`` replaces its levels on a snapshot and applies increments
under the venue's ``SequenceRule``. A sequence gap, a crossed book, an
invalid level or a checksum mismatch leaves the book out of sync: it keeps
its last levels for display, reports itself stale and needs a fresh
snapshot. Each side is bounded to a fixed number of levels.

Levels keep the decimal scale the venue sent (``45917.0`` stays
``45917.0``) because checksums hash the venue's own text; the contract view
normalizes them.
"""

from __future__ import annotations

import contextlib
import dataclasses
import decimal
import enum
import zlib
from collections.abc import Iterable
from collections.abc import Sequence
from typing import TypeAlias

from joseph.domain import instruments
from joseph.domain import market

MAX_DEPTH = 1_000
"""Most levels per side requested from or kept by any book."""

Level: TypeAlias = tuple[decimal.Decimal, decimal.Decimal]
"""One ``(price, base quantity)`` level; zero quantity removes the price."""

_ZERO = decimal.Decimal(0)


class SequenceRule(enum.Enum):
    """How a venue numbers the increments that follow a snapshot."""

    CONTIGUOUS = "contiguous"
    """Each increment carries the previous ID plus one (Bybit ``u``)."""
    BRIDGED = "bridged"
    """Binance spot: the first increment may overlap the snapshot ID."""
    CHAINED = "chained"
    """Binance USD-M: first increment straddles the ID, then ``pu`` chains."""
    SNAPSHOTS_ONLY = "snapshots_only"
    """Every message is a full snapshot (Hyperliquid ``l2Book``)."""
    LINKED = "linked"
    """Each increment names the previous message's ID (OKX, Bitget, Lighter)."""
    UNSEQUENCED = "unsequenced"
    """Increments apply in arrival order (Kraken, Coinbase); no sequence."""


class ChecksumKind(enum.Enum):
    """Venue checksum algorithms."""

    INTERLEAVED_25 = "interleaved_25"
    """OKX: CRC-32 of the best 25 bids and asks interleaved, signed."""
    KRAKEN_10 = "kraken_10"
    """Kraken: CRC-32 of the best 10 asks then bids, digits only."""


@dataclasses.dataclass(frozen=True, slots=True)
class Checksum:
    """A venue checksum of the book after a message.

    Attributes:
        kind: Algorithm.
        value: Expected value (signed for ``INTERLEAVED_25``).
    """

    kind: ChecksumKind
    value: int


@dataclasses.dataclass(frozen=True, slots=True)
class BookSnapshot:
    """A full replacement of both sides.

    Attributes:
        bids: Bid levels in any order; zero quantities are skipped.
        asks: Ask levels in any order; zero quantities are skipped.
        sequence: Venue update ID of the snapshot, if numbered.
        venue_ts_ms: Venue time in UTC epoch milliseconds.
        received_at_ms: Local receipt time in UTC epoch milliseconds.
        checksum: Venue checksum after the snapshot, if sent.
    """

    bids: tuple[Level, ...] = ()
    asks: tuple[Level, ...] = ()
    sequence: int | None = None
    venue_ts_ms: int = 0
    received_at_ms: int = 0
    checksum: Checksum | None = None


@dataclasses.dataclass(frozen=True, slots=True)
class BookDelta:
    """Absolute quantities for changed prices, numbered by the venue.

    Attributes:
        first: First update ID covered.
        last: Last update ID covered.
        prev: ID of the previous increment, if the venue sends it.
        bids: Changed bid levels.
        asks: Changed ask levels.
        venue_ts_ms: Venue time in UTC epoch milliseconds.
        received_at_ms: Local receipt time in UTC epoch milliseconds.
        checksum: Venue checksum after the increment, if sent.
    """

    first: int = 0
    last: int = 0
    prev: int | None = None
    bids: tuple[Level, ...] = ()
    asks: tuple[Level, ...] = ()
    venue_ts_ms: int = 0
    received_at_ms: int = 0
    checksum: Checksum | None = None


BookUpdate: TypeAlias = BookSnapshot | BookDelta
"""A normalized venue book message."""


class Applied(enum.Enum):
    """Outcome of a message that kept the book in sync."""

    CHANGED = "changed"
    IGNORED = "ignored"


class SyncLoss(enum.Enum):
    """Why the book lost sync and needs a new snapshot."""

    NO_SNAPSHOT = "no_snapshot"
    GAP = "gap"
    CROSSED = "crossed"
    INVALID_LEVEL = "invalid_level"
    UNEXPECTED_DELTA = "unexpected_delta"
    CHECKSUM = "checksum"


class OutOfSyncError(Exception):
    """The book lost sync; it needs a new snapshot.

    Attributes:
        reason: Why sync was lost.
    """

    def __init__(self, reason: SyncLoss) -> None:
        """Initializes the error.

        Args:
            reason: Why sync was lost.
        """
        super().__init__(reason.value)
        self.reason = reason


def crc32_signed(text: str) -> int:
    """Returns the CRC-32 of ``text`` as a signed 32-bit integer.

    Args:
        text: ASCII text.

    Returns:
        CRC-32 in ``-2**31 .. 2**31 - 1``.
    """
    value = zlib.crc32(text.encode("ascii"))
    return value - (1 << 32) if value >= 1 << 31 else value


def _plain(value: decimal.Decimal) -> str:
    """Formats ``value`` with its own scale and no exponent.

    Args:
        value: Decimal.

    Returns:
        Text such as ``0.00100000``.
    """
    return format(value, "f")


class LocalBook:
    """One instrument's order book with sequence checks and bounded depth."""

    def __init__(self, rule: SequenceRule, max_levels: int) -> None:
        """Creates an empty, unsynced book.

        Args:
            rule: Venue numbering rule.
            max_levels: Most levels kept per side, clamped to 1..1000.
        """
        self._rule = rule
        self._max_levels = min(max(max_levels, 1), MAX_DEPTH)
        self._bids: dict[decimal.Decimal, Level] = {}
        self._asks: dict[decimal.Decimal, Level] = {}
        self._sequence: int | None = None
        self._synced = False
        self._bridged = False
        self._venue_ts_ms = 0
        self._received_at_ms = 0
        self._resyncs = 0
        self._checksum_verified: bool | None = None

    @property
    def max_levels(self) -> int:
        """Most levels kept per side."""
        return self._max_levels

    @property
    def synced(self) -> bool:
        """Whether the book follows the venue without a known gap."""
        return self._synced

    @property
    def sequence(self) -> int | None:
        """The last applied venue update ID."""
        return self._sequence

    @property
    def resyncs(self) -> int:
        """How many times the book lost sync."""
        return self._resyncs

    @property
    def received_at_ms(self) -> int:
        """Receipt time of the last applied message, or zero."""
        return self._received_at_ms

    @property
    def empty(self) -> bool:
        """Whether the book has never received a snapshot."""
        return self._received_at_ms == 0 and not self._bids and not self._asks

    def invalidate(self) -> None:
        """Marks the book out of sync, keeping its last levels for display."""
        if self._synced:
            self._synced = False
            self._resyncs += 1

    def apply(self, update: BookUpdate) -> Applied:
        """Applies ``update`` under the book's rule.

        Args:
            update: Snapshot or increment.

        Returns:
            Whether the message changed the book or was dropped as old.

        Raises:
            OutOfSyncError: When the book lost sync; it is then invalidated.
        """
        try:
            if isinstance(update, BookSnapshot):
                return self._replace(update)
            return self._merge(update)
        except OutOfSyncError:
            self.invalidate()
            raise

    def _replace(self, snapshot: BookSnapshot) -> Applied:
        """Replaces both sides unless a snapshot-only feed sent an older one.

        Args:
            snapshot: Full book.

        Returns:
            The apply outcome.
        """
        if (
            self._rule is SequenceRule.SNAPSHOTS_ONLY
            and self._synced
            and snapshot.venue_ts_ms < self._venue_ts_ms
        ):
            return Applied.IGNORED
        _check_levels(snapshot.bids)
        _check_levels(snapshot.asks)
        self._bids = {p: (p, q) for p, q in snapshot.bids if q != _ZERO}
        self._asks = {p: (p, q) for p, q in snapshot.asks if q != _ZERO}
        self._sequence = (
            None
            if self._rule is SequenceRule.UNSEQUENCED
            else snapshot.sequence
        )
        self._venue_ts_ms = snapshot.venue_ts_ms
        self._received_at_ms = snapshot.received_at_ms
        self._bridged = False
        self._checksum_verified = None
        return self._finish(snapshot.checksum)

    def _check_numbering(self, delta: BookDelta) -> Applied | None:  # noqa: PLR0911, PLR0912 - one branch per rule
        """Checks ``delta``'s IDs against the book under the rule.

        Args:
            delta: Increment.

        Returns:
            ``Applied.IGNORED`` for an old increment, else ``None``.

        Raises:
            OutOfSyncError: On a gap or an increment the rule forbids.
        """
        rule = self._rule
        if rule is SequenceRule.SNAPSHOTS_ONLY:
            raise OutOfSyncError(SyncLoss.UNEXPECTED_DELTA)
        if rule is SequenceRule.UNSEQUENCED:
            return None
        if self._sequence is None:
            raise OutOfSyncError(SyncLoss.NO_SNAPSHOT)
        book_id = self._sequence
        if rule is SequenceRule.LINKED:
            if delta.prev != book_id:
                raise OutOfSyncError(SyncLoss.GAP)
            return None
        if delta.first > delta.last:
            raise OutOfSyncError(SyncLoss.GAP)
        if rule is SequenceRule.CONTIGUOUS:
            if delta.last <= book_id:
                return Applied.IGNORED
            if delta.first != book_id + 1:
                raise OutOfSyncError(SyncLoss.GAP)
        elif rule is SequenceRule.BRIDGED:
            if delta.last <= book_id:
                return Applied.IGNORED
            if delta.first > book_id + 1:
                raise OutOfSyncError(SyncLoss.GAP)
        elif self._bridged:
            if delta.last <= book_id:
                return Applied.IGNORED
            if delta.prev != book_id:
                raise OutOfSyncError(SyncLoss.GAP)
        else:
            if delta.last < book_id:
                return Applied.IGNORED
            if delta.first > book_id:
                raise OutOfSyncError(SyncLoss.GAP)
        return None

    def _merge(self, delta: BookDelta) -> Applied:
        """Applies ``delta`` when its IDs continue the book under the rule.

        Args:
            delta: Increment.

        Returns:
            The apply outcome.

        Raises:
            OutOfSyncError: Before a snapshot.
        """
        if not self._synced:
            raise OutOfSyncError(SyncLoss.NO_SNAPSHOT)
        if self._check_numbering(delta) is Applied.IGNORED:
            return Applied.IGNORED
        _check_levels(delta.bids)
        _check_levels(delta.asks)
        for side, levels in (
            (self._bids, delta.bids),
            (self._asks, delta.asks),
        ):
            for price, quantity in levels:
                # Removing first lets a new price text replace an equal one.
                side.pop(price, None)
                if quantity != _ZERO:
                    side[price] = (price, quantity)
        if self._rule is not SequenceRule.UNSEQUENCED:
            self._sequence = delta.last
        self._venue_ts_ms = delta.venue_ts_ms
        self._received_at_ms = delta.received_at_ms
        self._bridged = True
        return self._finish(delta.checksum)

    def _sorted(self) -> tuple[list[Level], list[Level]]:
        """Returns both sides best first.

        Returns:
            ``(bids, asks)``.
        """
        bids = [self._bids[p] for p in sorted(self._bids, reverse=True)]
        asks = [self._asks[p] for p in sorted(self._asks)]
        return bids, asks

    def _finish(self, checksum: Checksum | None) -> Applied:
        """Trims, verifies ``checksum`` and checks for a crossed book.

        Args:
            checksum: Expected venue checksum, if sent.

        Returns:
            ``Applied.CHANGED``.

        Raises:
            OutOfSyncError: On a checksum mismatch or a crossed book.
        """
        for side, reverse in ((self._bids, True), (self._asks, False)):
            if len(side) > self._max_levels:
                for price in sorted(side, reverse=reverse)[self._max_levels :]:
                    del side[price]
        if checksum is not None:
            matched = self._checksum(checksum.kind) == checksum.value
            self._checksum_verified = matched
            if not matched:
                raise OutOfSyncError(SyncLoss.CHECKSUM)
        if self._crossed():
            raise OutOfSyncError(SyncLoss.CROSSED)
        self._synced = True
        return Applied.CHANGED

    def _checksum(self, kind: ChecksumKind) -> int:
        """Computes the checksum of ``kind`` over the book.

        Args:
            kind: Algorithm.

        Returns:
            Checksum value.
        """
        bids, asks = self._sorted()
        if kind is ChecksumKind.INTERLEAVED_25:
            parts: list[str] = []
            for index in range(25):
                for side in (bids, asks):
                    if index < len(side):
                        parts.extend(_plain(value) for value in side[index])
            return crc32_signed(":".join(parts))
        digits: list[str] = []
        for price, quantity in asks[:10] + bids[:10]:
            for value in (price, quantity):
                digits.append(_plain(value).replace(".", "").lstrip("0"))
        text = "".join(digits)
        return zlib.crc32(text.encode("ascii"))

    def _crossed(self) -> bool:
        """Returns whether the best bid is at or above the best ask.

        Returns:
            Whether the book is crossed.
        """
        if not self._bids or not self._asks:
            return False
        return max(self._bids) >= min(self._asks)

    def view(
        self,
        instrument_id: instruments.InstrumentId,
        source: str,
        depth: int,
        now_ms: int,
        stale_after_ms: int,
    ) -> market.OrderBook:
        """Returns the contract view of the best ``depth`` levels per side.

        Args:
            instrument_id: Instrument.
            source: Provenance label such as ``okx.ws``.
            depth: Levels per side.
            now_ms: Current UTC time in milliseconds.
            stale_after_ms: Age limit of the last applied message.

        Returns:
            Order book; stale when out of sync, crossed or too old.
        """
        bids, asks = self._sorted()
        stale = (
            not self._synced
            or self._crossed()
            or max(0, now_ms - self._received_at_ms) > stale_after_ms
        )
        return market.OrderBook(
            instrument_id=instrument_id,
            bids=tuple(market.BookLevel(p, q) for p, q in bids[:depth]),
            asks=tuple(market.BookLevel(p, q) for p, q in asks[:depth]),
            snapshot_ts_ms=self._venue_ts_ms,
            received_at_ms=self._received_at_ms,
            source=source,
            stale=stale,
            venue_sequence=self._sequence,
            checksum_verified=self._checksum_verified,
        )


def _check_levels(levels: Iterable[Level]) -> None:
    """Rejects a nonpositive price or a negative quantity.

    Args:
        levels: Levels.

    Raises:
        OutOfSyncError: On an invalid level.
    """
    if any(price <= _ZERO or quantity < _ZERO for price, quantity in levels):
        raise OutOfSyncError(SyncLoss.INVALID_LEVEL)


def rest_book(
    instrument_id: instruments.InstrumentId,
    source: str,
    snapshot: BookSnapshot,
    depth: int,
) -> market.OrderBook:
    """Builds the contract book of a one-shot REST snapshot.

    Like the Rust ``rest_book``, a one-shot book is stale only when crossed.

    Args:
        instrument_id: Instrument.
        source: Provenance label such as ``okx.rest``.
        snapshot: Parsed REST snapshot.
        depth: Levels per side to keep.

    Returns:
        Order book.
    """
    book = LocalBook(SequenceRule.SNAPSHOTS_ONLY, MAX_DEPTH)
    # A crossed snapshot keeps its levels and is reported as stale.
    with contextlib.suppress(OutOfSyncError):
        book.apply(snapshot)
    return book.view(
        instrument_id, source, depth, snapshot.received_at_ms, 2**63
    )


def truncated(book: market.OrderBook, depth: int) -> market.OrderBook:
    """Returns ``book`` with at most ``depth`` levels per side.

    Args:
        book: Order book.
        depth: Levels per side.

    Returns:
        Order book.
    """
    return dataclasses.replace(
        book, bids=book.bids[:depth], asks=book.asks[:depth]
    )


def levels_of(rows: Sequence[Sequence[decimal.Decimal]]) -> tuple[Level, ...]:
    """Converts ``[price, quantity, ...]`` rows to levels.

    Args:
        rows: Rows whose first two items are decimals.

    Returns:
        Levels.
    """
    return tuple((row[0], row[1]) for row in rows)
