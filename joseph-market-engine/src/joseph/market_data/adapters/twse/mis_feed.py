# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""MIS snapshot feed: quote parsing, cache keys and the client."""

from __future__ import annotations

import asyncio
import dataclasses
import datetime
import decimal
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any

from joseph.domain import clock as clock_lib
from joseph.domain import decimals
from joseph.domain import errors
from joseph.market_data.adapters import http
from joseph.market_data.adapters.twse import dates
from joseph.market_data.adapters.twse import instruments
from joseph.market_data.domain import snapshot_bars

MIS_MARKET = "tse"
"""MIS channel prefix of TWSE listings (``tse_2330.tw``)."""

_MIS_CACHE_MS = 4_000
"""Per-symbol reuse window (MIS data times advanced every 4 s at most)."""

_MIS_BATCH = 40


@dataclasses.dataclass(frozen=True, slots=True)
class MisQuote:
    """Parsed MIS record of one security.

    Attributes:
        code: Security code.
        snapshot: Snapshot for bar building.
        previous_close: Reference price ``y``.
        bids: Bid ``(price, shares)`` levels, best first.
        asks: Ask ``(price, shares)`` levels, best first.
        received_ms: Receipt time (epoch ms).
    """

    code: str
    snapshot: snapshot_bars.Snapshot
    previous_close: decimal.Decimal | None
    bids: tuple[tuple[decimal.Decimal, decimal.Decimal], ...]
    asks: tuple[tuple[decimal.Decimal, decimal.Decimal], ...]
    received_ms: int

    @property
    def last(self) -> decimal.Decimal | None:
        """The newest known trade price (``z``, else ``trade.z``)."""
        snap = self.snapshot
        return (
            snap.last_price if snap.last_price is not None else snap.trade_price
        )


def _levels(
    prices: object, sizes: object
) -> tuple[tuple[decimal.Decimal, decimal.Decimal], ...]:
    """Parses ``a``/``f`` (or ``b``/``g``) underscore lists.

    Market-order queues (price 0) and missing values are skipped; sizes are
    converted from board lots to shares.

    Args:
        prices: ``"2035.0000_2040.0000_..._"``.
        sizes: ``"141_235_..._"`` in board lots.

    Returns:
        Levels in the published order.
    """
    out = []
    for price_text, size_text in zip(
        str(prices).split("_"), str(sizes).split("_"), strict=False
    ):
        price, size = dates.number(price_text), dates.number(size_text)
        if price is None or size is None or price <= 0:
            continue
        out.append((price, size * instruments.BOARD_LOT))
    return tuple(out)


def _clock_ms(day: datetime.date, text: object) -> int | None:
    """Converts an ``HH:MM:SS`` Taipei time on ``day`` to epoch ms.

    Args:
        day: Trading date.
        text: Time text.

    Returns:
        Epoch milliseconds, or ``None`` when malformed.
    """
    try:
        moment = datetime.time.fromisoformat(str(text))
    except ValueError:
        return None
    local = datetime.datetime.combine(day, moment, tzinfo=dates._TPE)
    return int(local.timestamp() * 1000)


def parse_mis_record(
    record: Mapping[str, Any], received_ms: int
) -> MisQuote | None:
    """Parses one ``msgArray`` record of ``getStockInfo.jsp``.

    Args:
        record: Record (unknown symbols come back as ``{"c": "", ...}``).
        received_ms: Receipt time.

    Returns:
        Quote, or ``None`` for an empty or malformed record.
    """
    code = str(record.get("c", "")).strip()
    tlong = str(record.get("tlong", "")).strip()
    day_text = str(record.get("d", "")).strip()
    if not code or not tlong.isdigit() or len(day_text) != 8:
        return None
    try:
        day = datetime.date(
            int(day_text[:4]), int(day_text[4:6]), int(day_text[6:])
        )
    except ValueError:
        return None
    trade = record.get("trade")
    trade_price = trade_ms = None
    if isinstance(trade, Mapping):
        trade_price = dates.number(trade.get("z"))
        trade_ms = _clock_ms(day, trade.get("t"))
    lots = dates.number(record.get("v")) or decimals.ZERO
    bids = _levels(record.get("b", ""), record.get("g", ""))
    asks = _levels(record.get("a", ""), record.get("f", ""))
    snapshot = snapshot_bars.Snapshot(
        day=day,
        data_ms=int(tlong),
        cumulative_volume=lots * instruments.BOARD_LOT,
        last_price=dates.number(record.get("z")),
        trade_price=trade_price,
        trade_ms=trade_ms,
        day_open=dates.number(record.get("o")),
        day_high=dates.number(record.get("h")),
        day_low=dates.number(record.get("l")),
        best_bid=bids[0][0] if bids else None,
        best_ask=asks[0][0] if asks else None,
    )
    return MisQuote(
        code=code,
        snapshot=snapshot,
        previous_close=dates.number(record.get("y")),
        bids=bids,
        asks=asks,
        received_ms=received_ms,
    )


def mis_key(code: str, market: str = MIS_MARKET) -> str:
    """Returns the MIS channel of a security.

    Args:
        code: Security code.
        market: MIS market prefix (``tse`` for TWSE, ``otc`` for TPEx).

    Returns:
        ``{market}_{code}.tw`` (e.g. ``tse_2330.tw``).
    """
    return f"{market}_{code}.tw"


class MisClient:
    """Batched, cached and coalesced MIS snapshot requests.

    Callers arriving within ``coalesce_s`` of each other share one round of
    requests (``batch`` symbols each), and a symbol fetched within
    ``cache_ms`` is served from memory, so screening and the recorder stay
    within TWSE's limits. MIS serves TWSE (``tse_``) and TPEx (``otc_``)
    listings from the same host; one client serves one market.

    Attributes:
        requests: MIS requests sent so far.
    """

    def __init__(
        self,
        http_client: http.VenueHttp,
        clock: clock_lib.Clock,
        *,
        cache_ms: int = _MIS_CACHE_MS,
        batch: int = _MIS_BATCH,
        coalesce_s: float = 0.02,
        market: str = MIS_MARKET,
    ) -> None:
        """Initializes the client.

        Args:
            http_client: HTTP client for ``MIS_URL``.
            clock: Time source.
            cache_ms: Reuse window per symbol, in milliseconds.
            batch: Symbols per request.
            coalesce_s: Seconds to wait before a request so concurrent
                callers join it.
            market: MIS market prefix of the channels (``tse``/``otc``).
        """
        self._http = http_client
        self._clock = clock
        self._cache_ms = cache_ms
        self._batch = batch
        self._coalesce_s = coalesce_s
        self._market = market
        self._cache: dict[str, MisQuote | None] = {}
        self._cached_at: dict[str, int] = {}
        self._pending: set[str] = set()
        self._waiters: list[asyncio.Future[None]] = []
        self._flusher: asyncio.Task[None] | None = None
        self.requests = 0

    async def quotes(self, codes: Sequence[str]) -> dict[str, MisQuote]:
        """Returns the latest MIS quote of each code.

        Args:
            codes: Security codes.

        Returns:
            Quotes of the codes MIS knows.

        Raises:
            errors.JosephError: When the round that fetched the codes
                failed (propagated from the request).
        """
        now = self._clock.now_ms()
        missing = [
            code
            for code in dict.fromkeys(codes)
            if now - self._cached_at.get(code, -self._cache_ms)
            >= self._cache_ms
        ]
        if missing:
            future: asyncio.Future[None] = (
                asyncio.get_running_loop().create_future()
            )
            self._pending.update(missing)
            self._waiters.append(future)
            if self._flusher is None or self._flusher.done():
                self._flusher = asyncio.create_task(self._flush())
            await future
        return {
            code: quote
            for code in codes
            if (quote := self._cache.get(code)) is not None
        }

    async def _flush(self) -> None:
        """Sends pending symbols in batches until none are left.

        Callers that arrive while a batch is in flight are served by the
        next round.
        """
        while self._pending:
            await asyncio.sleep(self._coalesce_s)
            codes = sorted(self._pending)
            waiters = self._waiters
            self._pending = set()
            self._waiters = []
            failure: errors.JosephError | None = None
            try:
                for i in range(0, len(codes), self._batch):
                    await self._fetch(codes[i : i + self._batch])
            except errors.JosephError as err:
                failure = err
            for waiter in waiters:
                if waiter.done():
                    continue
                if failure is None:
                    waiter.set_result(None)
                else:
                    waiter.set_exception(failure)

    async def _fetch(self, codes: Sequence[str]) -> None:
        """Requests one batch.

        Args:
            codes: Security codes (at most ``batch``).

        Raises:
            errors.VenueUnavailableError: When MIS reports an error.
        """
        self.requests += 1
        payload = await self._http.get(
            "/stock/api/getStockInfo.jsp",
            params={
                "ex_ch": "|".join(
                    mis_key(code, self._market) for code in codes
                ),
                "json": "1",
                "delay": "0",
                "_": str(self._clock.now_ms()),
            },
        )
        if not isinstance(payload, Mapping) or payload.get("rtcode") != "0000":
            raise errors.VenueUnavailableError(
                f"{self._market} MIS returned an error"
            )
        now = self._clock.now_ms()
        for code in codes:
            self._cache[code] = None
            self._cached_at[code] = now
        for record in payload.get("msgArray") or []:
            quote = parse_mis_record(record, now)
            if quote is not None:
                self._cache[quote.code] = quote
                self._cached_at[quote.code] = now
