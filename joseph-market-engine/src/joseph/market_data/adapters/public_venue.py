# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Shared rules of the keyless public crypto venues.

Bybit, OKX, Coinbase Exchange and Kraken are the keyless public venues.

These venues publish instrument metadata, candles and tickers without an
API key. Their adapters share three conventions:

* candles read over REST are display-grade: they carry
  ``FeedState.POLL`` and the ``{venue}.rest`` source, while bars pushed by a
  native WebSocket carry ``FeedState.LIVE`` and ``{venue}.ws``;
* exchange-listed tokens of real-world assets (tokenized gold such as PAXG
  or XAUT, metal contracts such as XAU) keep their own exchange identity
  and are classified ``RWA``, never as the underlying spot metal;
* exchange asset codes are mapped to common tickers only for the
  ``canonical_base`` (Kraken's ``XBT`` is ``BTC``); native ids never change;
* on a venue whose live bars are REST-polled (``SETTLE_MS``), a REST bar
  without a venue finality flag turns final only ``POLL_SETTLE_MS`` after it
  ends, once the venue's candle has settled.
"""

from __future__ import annotations

import decimal

from joseph.domain import clock as clock_lib
from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import quality
from joseph.domain import sessions
from joseph.domain import timeframes
from joseph.market_data.adapters import base
from joseph.market_data.adapters import http
from joseph.market_data.adapters import ws

RWA_BASES = frozenset({"PAXG", "XAUT", "XAU", "XAG", "XPT", "XPD"})
"""Base assets that are tokens or contracts on real-world assets."""

_COMMON_TICKERS = {"XBT": "BTC", "XDG": "DOGE"}
"""Exchange-specific asset codes and the common ticker they stand for."""

MAX_HISTORY_PAGES = 20
"""Most REST requests one candle fetch makes before keeping what it has."""

POLL_SETTLE_MS = 15_000
"""How long after its end a polled venue's REST bar becomes final.

Coinbase Exchange's REST candles lag the minute: a bar read at its boundary
still misses trades (a rehearsal saw its volume grow from 2.13 to 27.71 six
seconds later). A bar finalized at the boundary would then be revised, and a
consumer acting on the first final would act on a partial bar, so polled
venues keep a bar open until its data has settled. The Rust Market service
applies the same delay.
"""


def canonical_coin(code: str) -> str:
    """Returns the common ticker of an exchange asset code.

    Args:
        code: Asset code as the venue spells it (``XBT``, ``paxg``).

    Returns:
        Upper-case common ticker (``BTC`` for ``XBT``).
    """
    upper = code.strip().upper()
    return _COMMON_TICKERS.get(upper, upper)


def asset_class(base_coin: str) -> instruments.AssetClass:
    """Classifies a crypto-venue listing by its base asset.

    Args:
        base_coin: Common ticker of the base asset.

    Returns:
        ``RWA`` for real-world-asset tokens and contracts, else ``CRYPTO``.
    """
    if canonical_coin(base_coin) in RWA_BASES:
        return instruments.AssetClass.RWA
    return instruments.AssetClass.CRYPTO


def change_pct(
    last: decimal.Decimal | None, reference: decimal.Decimal | None
) -> decimal.Decimal | None:
    """Computes a percentage change against a reference price.

    Args:
        last: Latest price.
        reference: Price 24 hours earlier.

    Returns:
        Change in percent, or ``None`` when either price is missing or the
        reference is zero.
    """
    if last is None or reference is None or reference == 0:
        return None
    return (last - reference) / reference * 100


class PublicVenueAdapter(base.BaseVenueAdapter):
    """Common state of a keyless public crypto venue adapter.

    Attributes:
        REST_SOURCE: Provenance label of candles and snapshots read over
            REST.
        WS_SOURCE: Provenance label of bars pushed by the native stream.
        SETTLE_MS: Delay after a bar's end before a REST row without a
            venue finality flag is final (``POLL_SETTLE_MS`` on venues whose
            live bars are polled, else 0).
    """

    REST_SOURCE = "public.rest"
    WS_SOURCE = "public.ws"
    SETTLE_MS = 0

    def __init__(
        self,
        http_client: http.VenueHttp,
        clock: clock_lib.Clock,
        connect: ws.ConnectFn = ws.default_connect,
    ) -> None:
        """Initializes the adapter.

        Args:
            http_client: Rate-limited client of the venue's REST origin.
            clock: Time source.
            connect: WebSocket connector (used by venues with a native
                candle stream).
        """
        super().__init__(http_client, clock)
        self._connect = connect

    async def fetch_candles(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        start_ms: int,
        end_ms: int,
        limit: int | None = None,
    ) -> list[market.Candle]:
        """Fetches historical candles (each venue overrides this).

        Args:
            instrument: Exact venue instrument.
            timeframe: Resolution.
            start_ms: Inclusive start, epoch milliseconds.
            end_ms: Exclusive end, epoch milliseconds.
            limit: Optional maximum bars (the newest are kept).

        Returns:
            Ascending candles, in an override.

        Raises:
            NotImplementedError: Always in the base class.
        """
        raise NotImplementedError

    async def fetch_snapshot(
        self, instrument: instruments.InstrumentId
    ) -> market.MarketSnapshot:
        """Fetches the latest ticker (each venue overrides this).

        Args:
            instrument: Exact venue instrument.

        Returns:
            Snapshot, in an override.

        Raises:
            NotImplementedError: Always in the base class.
        """
        raise NotImplementedError

    def rest_candle(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        start_ms: int,
        ohlcv: tuple[object, object, object, object, object],
        *,
        quote_turnover: object = None,
        trade_count: int | None = None,
        is_final: bool | None = None,
    ) -> market.Candle:
        """Builds a display-grade candle from one REST row.

        Args:
            instrument: Exact venue instrument.
            timeframe: Resolution.
            start_ms: Bar start, UTC epoch milliseconds.
            ohlcv: Open, high, low, close and base volume as published.
            quote_turnover: Optional quote turnover as published.
            trade_count: Optional number of trades as published.
            is_final: Venue finality flag, if the row carries one.

        Returns:
            Candle labelled ``POLL`` with the REST source; without a venue
            flag it is final ``SETTLE_MS`` after its end.
        """
        open_, high, low, close, volume = ohlcv
        now = self._clock.now_ms()
        if is_final is None and self.SETTLE_MS:
            calendar = sessions.for_instrument(instrument)
            end_ms = calendar.end_of(timeframe, start_ms)
            is_final = end_ms + self.SETTLE_MS <= now
        return base.make_candle(
            instrument_id=instrument,
            timeframe=timeframe,
            start_ms=start_ms,
            open_=base.dec(open_),
            high=base.dec(high),
            low=base.dec(low),
            close=base.dec(close),
            base_volume=base.dec(volume),
            quote_turnover=base.opt_dec(quote_turnover),
            trade_count=trade_count,
            now_ms=now,
            source=self.REST_SOURCE,
            feed_state=quality.FeedState.POLL,
            is_final=is_final,
        )

    def window(
        self,
        timeframe: timeframes.Timeframe,
        start_ms: int,
        end_ms: int,
        limit: int | None,
    ) -> int:
        """Returns the oldest bar start a fetch has to reach.

        Args:
            timeframe: Resolution.
            start_ms: Requested inclusive start.
            end_ms: Requested exclusive end.
            limit: Optional maximum bars (the newest are kept).

        Returns:
            Aligned start of the oldest bar needed.
        """
        if limit is None:
            return timeframe.floor(start_ms)
        return base.newest_window_start(timeframe, start_ms, end_ms, limit)

    def snapshot(
        self,
        instrument: instruments.InstrumentId,
        *,
        last: object,
        best_bid: object = None,
        best_ask: object = None,
        volume_24h_base: object = None,
        turnover_24h_quote: object = None,
        change_24h_pct: decimal.Decimal | None = None,
        mark: object = None,
        index: object = None,
    ) -> market.MarketSnapshot:
        """Builds a polled snapshot from ticker values.

        Args:
            instrument: Exact venue instrument.
            last: Last traded price.
            best_bid: Best bid.
            best_ask: Best ask.
            volume_24h_base: Rolling 24-hour base volume.
            turnover_24h_quote: Rolling 24-hour quote turnover.
            change_24h_pct: Rolling 24-hour change in percent.
            mark: Mark price (derivatives only).
            index: Index price (derivatives only).

        Returns:
            Snapshot labelled ``POLL``; absent values stay ``None``.
        """
        return market.MarketSnapshot(
            instrument_id=instrument,
            feed_state=quality.FeedState.POLL,
            source=self.REST_SOURCE,
            as_of_ms=self._clock.now_ms(),
            last=base.opt_dec(last),
            best_bid=base.opt_dec(best_bid),
            best_ask=base.opt_dec(best_ask),
            volume_24h_base=base.opt_dec(volume_24h_base),
            turnover_24h_quote=base.opt_dec(turnover_24h_quote),
            change_24h_pct=change_24h_pct,
            mark=base.opt_dec(mark),
            index=base.opt_dec(index),
        )


def require_ok(ok: bool, venue: str, detail: object) -> None:
    """Rejects a venue envelope that reports an error.

    Args:
        ok: Whether the envelope reports success.
        venue: Venue name for the message.
        detail: Venue error text or code.

    Raises:
        errors.VenueUnavailableError: If ``ok`` is false.
    """
    if not ok:
        raise errors.VenueUnavailableError(f"{venue} returned error {detail}")
