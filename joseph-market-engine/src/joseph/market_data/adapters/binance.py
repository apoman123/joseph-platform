# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Binance USDⓈ-M futures and spot market-data adapter.

Spot pairs (``binance:spot:BTCUSDT``) come from the public market-data host
``https://data-api.binance.vision`` (``/api/v3`` exchangeInfo, klines,
ticker/24hr, ticker/bookTicker, depth) with kline streams on
``wss://data-stream.binance.vision/ws``. Spot has no seconds bars, trades,
funding or open interest here. Spot and perpetual listings share native
symbols (``BTCUSDT``), so spot pairs are kept apart from the perpetuals.

REST: ``https://fapi.binance.com/fapi/v1`` (exchangeInfo, fundingInfo,
klines, aggTrades, premiumIndex, ticker/24hr, ticker/bookTicker,
openInterest, depth). WebSocket klines:
``wss://fstream.binance.com/market/ws/<sym>@kline_<tf>`` (verified 2026-11:
the legacy ``/ws/<sym>@kline`` path no longer streams klines). Binance flags
closed klines (``k.x``), so finals come from the stream itself.

Verified live 2026-11-22:

* Every Joseph kline timeframe is native, including ``1M`` (bars open on the
  1st 00:00 UTC). Kline row index 9 and WebSocket ``k.V`` are the taker buy
  base volume (index 9 equals the sum of ``q`` over ``m=false`` aggTrades).
* ``<sym>@aggTrade`` streams only on the ``/market`` route; ``m`` means "the
  buyer is the maker", so ``m=true`` is a SELL aggressor (148/150 trades
  printed through the matching side of the book). ``LIST_SUBSCRIPTIONS`` is
  answered on that route and serves as an application heartbeat.
* ``aggTrades`` (weight 20, no key) pages oldest first, ``startTime`` and
  ``endTime`` inclusive, at most 1000 rows, and only reaches back 48 hours.
"""

from __future__ import annotations

import asyncio
import contextlib
import dataclasses
import json
import logging
from collections.abc import AsyncIterator
from collections.abc import Mapping
from typing import Any

from joseph.domain import clock as clock_lib
from joseph.domain import decimals
from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import quality
from joseph.domain import timeframes
from joseph.market_data.adapters import base
from joseph.market_data.adapters import http
from joseph.market_data.adapters import public_venue
from joseph.market_data.adapters import rust_binance
from joseph.market_data.adapters import ws
from joseph.market_data.domain import books
from joseph.market_data.domain import capabilities
from joseph.market_data.domain import health
from joseph.market_data.domain import trades as trades_lib

REST_URL = "https://fapi.binance.com"
WS_URL = "wss://fstream.binance.com/market/ws"
SPOT_REST_URL = "https://data-api.binance.vision"
"""Public spot market-data origin (no key; ``/api/v3``)."""
SPOT_WS_URL = "wss://data-stream.binance.vision/ws"
"""Public spot market-data stream base."""
_TF = (
    *timeframes.SECONDS,
    *(
        tf
        for tf in timeframes.MINUTE_AND_ABOVE
        if tf
        not in (
            timeframes.Timeframe.M10,
            timeframes.Timeframe.M45,
            timeframes.Timeframe.H8,
        )
    ),
)
_DEPTH_LIMITS = (5, 10, 20, 50, 100, 500, 1000)
"""Depth sizes ``/fapi/v1/depth`` accepts."""
_MAX_KLINES = 1500
"""Klines per request (the endpoint's maximum ``limit``)."""
_MAX_SPOT_KLINES = 1000
"""Spot klines per request (``/api/v3/klines`` maximum ``limit``)."""
_SPOT_DEPTH_LIMITS = (5, 10, 20, 50, 100, 500, 1000, 5000)
"""Depth sizes ``/api/v3/depth`` accepts."""
_SPOT_STATUS = {
    "TRADING": instruments.InstrumentStatus.TRADING,
    "HALT": instruments.InstrumentStatus.HALTED,
    "BREAK": instruments.InstrumentStatus.DELISTED,
    "PRE_TRADING": instruments.InstrumentStatus.PRE_LAUNCH,
}
"""Spot symbol states; Binance shows delisted pairs as ``BREAK``."""
_MAX_AGG_TRADES = 1000
"""aggTrades per request (the endpoint's maximum ``limit``)."""
_AGG_WINDOW_MS = 3_600_000 - 1
"""Longest aggTrades window (``startTime`` to ``endTime`` must be < 1 h)."""
_AGG_HISTORY_MS = 48 * 3_600_000 - 60_000
"""``aggTrades`` serves the last 48 hours; keep a minute of margin."""
_PERPETUAL_TYPES = frozenset({"PERPETUAL", "TRADIFI_PERPETUAL"})
_STATUS = {
    "TRADING": instruments.InstrumentStatus.TRADING,
    "PENDING_TRADING": instruments.InstrumentStatus.PRE_LAUNCH,
    "SETTLING": instruments.InstrumentStatus.DELISTED,
    "CLOSE": instruments.InstrumentStatus.DELISTED,
    "DELIVERING": instruments.InstrumentStatus.HALTED,
}
_LOG = logging.getLogger(__name__)
_EQUITY = frozenset({"EQUITY", "HK_EQUITY", "KR_EQUITY", "CN_EQUITY"})
_RWA = frozenset({"COMMODITY", "FX", "INDEX"})


def asset_class(symbol: Mapping[str, Any]) -> instruments.AssetClass:
    """Maps Binance ``underlyingType``/``underlyingSubType`` to asset class.

    Args:
        symbol: exchangeInfo symbol entry.

    Returns:
        Asset class.
    """
    underlying = str(symbol.get("underlyingType", ""))
    if underlying in _EQUITY:
        return instruments.AssetClass.EQUITY
    if underlying in _RWA or "RWA" in symbol.get("underlyingSubType", []):
        return instruments.AssetClass.RWA
    if underlying == "COIN":
        return instruments.AssetClass.CRYPTO
    return instruments.AssetClass.UNKNOWN


def parse_instrument(
    symbol: Mapping[str, Any], funding_hours: Mapping[str, float], now_ms: int
) -> instruments.Instrument | None:
    """Converts an exchangeInfo symbol to an instrument.

    Args:
        symbol: exchangeInfo symbol entry.
        funding_hours: Funding interval in hours per symbol, from
            fundingInfo (which lists only adjusted symbols; others get 8 h).
        now_ms: Fetch time, epoch milliseconds.

    Returns:
        Instrument, or ``None`` for non-perpetual contracts.
    """
    if symbol.get("contractType") not in _PERPETUAL_TYPES:
        return None
    filters = {f["filterType"]: f for f in symbol.get("filters", [])}
    price = filters.get("PRICE_FILTER", {})
    lot = filters.get("LOT_SIZE", {})
    notional = filters.get("MIN_NOTIONAL", {})
    native = str(symbol["symbol"])
    return instruments.Instrument(
        key=instruments.InstrumentKey(
            instrument_id=instruments.InstrumentId(
                instruments.Venue.BINANCE, instruments.MarketType.PERP, native
            ),
            canonical_base=str(symbol["baseAsset"]),
            quote=str(symbol["quoteAsset"]),
            settlement=str(symbol.get("marginAsset", symbol["quoteAsset"])),
        ),
        display_symbol=native,
        tick_size=base.dec(price.get("tickSize", "0")),
        lot_size=base.dec(lot.get("stepSize", "0")),
        min_qty=base.dec(lot.get("minQty", "0")),
        max_qty=base.opt_dec(lot.get("maxQty")),
        min_notional=base.opt_dec(notional.get("notional")),
        contract_multiplier=decimals.ONE,
        linear=True,
        status=_STATUS.get(
            str(symbol.get("status")), instruments.InstrumentStatus.UNKNOWN
        ),
        asset_class=asset_class(symbol),
        source="binance.rest",
        as_of_ms=now_ms,
        funding_interval_hours=funding_hours.get(native, 8.0),
    )


def parse_spot_instrument(
    symbol: Mapping[str, Any], now_ms: int
) -> instruments.Instrument:
    """Converts a spot exchangeInfo symbol to an instrument.

    Args:
        symbol: ``/api/v3/exchangeInfo`` symbol entry.
        now_ms: Fetch time, epoch milliseconds.

    Returns:
        Spot instrument.
    """
    filters = {f["filterType"]: f for f in symbol.get("filters", [])}
    price = filters.get("PRICE_FILTER", {})
    lot = filters.get("LOT_SIZE", {})
    notional = filters.get("NOTIONAL") or filters.get("MIN_NOTIONAL") or {}
    native = str(symbol["symbol"])
    base_coin = public_venue.canonical_coin(str(symbol["baseAsset"]))
    quote = str(symbol["quoteAsset"]).upper()
    return instruments.Instrument(
        key=instruments.InstrumentKey(
            instrument_id=instruments.InstrumentId(
                instruments.Venue.BINANCE, instruments.MarketType.SPOT, native
            ),
            canonical_base=base_coin,
            quote=quote,
            settlement=quote,
        ),
        display_symbol=native,
        tick_size=base.dec(price.get("tickSize", "0")),
        lot_size=base.dec(lot.get("stepSize", "0")),
        min_qty=base.dec(lot.get("minQty", "0")),
        max_qty=base.opt_dec(lot.get("maxQty")),
        min_notional=base.opt_dec(notional.get("minNotional")),
        contract_multiplier=decimals.ONE,
        linear=True,
        status=_SPOT_STATUS.get(
            str(symbol.get("status")), instruments.InstrumentStatus.UNKNOWN
        ),
        asset_class=public_venue.asset_class(base_coin),
        source="binance.rest",
        as_of_ms=now_ms,
    )


def is_spot(instrument: instruments.InstrumentId) -> bool:
    """Checks whether an instrument is a Binance spot pair.

    Args:
        instrument: Canonical id.

    Returns:
        True for ``binance:spot:…``.
    """
    return instrument.market_type is instruments.MarketType.SPOT


def parse_kline_row(
    row: list[Any],
    instrument_id: instruments.InstrumentId,
    timeframe: timeframes.Timeframe,
    now_ms: int,
) -> market.Candle:
    """Converts a REST kline row to a candle.

    Args:
        row: ``[openTime, o, h, l, c, v, closeTime, quoteVol, trades,
            takerBuyBaseVol, takerBuyQuoteVol, ignore]``.
        instrument_id: Instrument.
        timeframe: Resolution.
        now_ms: Receipt time, epoch milliseconds.

    Returns:
        Candle.
    """
    return base.make_candle(
        instrument_id=instrument_id,
        timeframe=timeframe,
        start_ms=int(row[0]),
        open_=base.dec(row[1]),
        high=base.dec(row[2]),
        low=base.dec(row[3]),
        close=base.dec(row[4]),
        base_volume=base.dec(row[5]),
        quote_turnover=base.dec(row[7]),
        trade_count=int(row[8]),
        taker_buy_base_volume=base.dec(row[9]) if len(row) > 9 else None,
        now_ms=now_ms,
        source="binance.rest",
    )


def parse_ws_kline(
    raw: str | bytes,
    instrument_id: instruments.InstrumentId,
    timeframe: timeframes.Timeframe,
    now_ms: int,
) -> list[market.Candle]:
    """Parses a ``kline`` WebSocket frame.

    Args:
        raw: Frame payload.
        instrument_id: Instrument.
        timeframe: Resolution.
        now_ms: Receipt time, epoch milliseconds.

    Returns:
        Zero or one candle (none for acks and other intervals).
    """
    message = json.loads(raw)
    kline = message.get("k") if isinstance(message, dict) else None
    if not kline or kline.get("i") != timeframe.value:
        return []
    return [
        base.make_candle(
            instrument_id=instrument_id,
            timeframe=timeframe,
            start_ms=int(kline["t"]),
            open_=base.dec(kline["o"]),
            high=base.dec(kline["h"]),
            low=base.dec(kline["l"]),
            close=base.dec(kline["c"]),
            base_volume=base.dec(kline["v"]),
            quote_turnover=base.opt_dec(kline.get("q")),
            trade_count=int(kline.get("n", 0)),
            taker_buy_base_volume=base.opt_dec(kline.get("V")),
            event_ts_ms=int(message.get("E", now_ms)),
            now_ms=now_ms,
            source="binance.ws",
            is_final=bool(kline.get("x")),
        )
    ]


def _agg_trade(
    row: Mapping[str, Any], instrument_id: instruments.InstrumentId, now_ms: int
) -> market.Trade:
    """Converts an aggregate trade (REST row or stream payload).

    Args:
        row: ``{a, p, q, T, m, ...}`` (``T`` is the trade time in epoch
            milliseconds).
        instrument_id: Instrument.
        now_ms: Receipt time, epoch milliseconds.

    Returns:
        Trade; ``m`` (buyer is maker) means the aggressor sold.
    """
    return market.Trade(
        instrument_id=instrument_id,
        trade_id=str(row["a"]),
        venue_event_ts_ms=int(row["T"]),
        received_at_ms=now_ms,
        price=base.dec(row["p"]),
        base_quantity=base.dec(row["q"]),
        aggressor_side=(
            market.AggressorSide.SELL if row["m"] else market.AggressorSide.BUY
        ),
        is_aggregated=True,
    )


def parse_agg_trade_rows(
    rows: list[Mapping[str, Any]],
    instrument_id: instruments.InstrumentId,
    now_ms: int,
) -> list[market.Trade]:
    """Converts a REST ``aggTrades`` page.

    Args:
        rows: Ascending aggregate trades.
        instrument_id: Instrument.
        now_ms: Receipt time, epoch milliseconds.

    Returns:
        Trades.
    """
    return [_agg_trade(row, instrument_id, now_ms) for row in rows]


def parse_ws_agg_trade(
    raw: str | bytes, instrument_id: instruments.InstrumentId, now_ms: int
) -> list[market.Trade]:
    """Parses an ``aggTrade`` frame (acks and heartbeat replies are empty).

    Args:
        raw: Frame payload.
        instrument_id: Instrument.
        now_ms: Receipt time, epoch milliseconds.

    Returns:
        Zero or one trade (none for other events and symbols).
    """
    message = json.loads(raw)
    if not isinstance(message, dict) or message.get("e") != "aggTrade":
        return []
    if message.get("s") != instrument_id.venue_market_id:
        return []
    return [_agg_trade(message, instrument_id, now_ms)]


class BinanceAdapter(base.BaseVenueAdapter):
    """``MarketDataPort`` for Binance USDⓈ-M perpetuals and spot pairs.

    Attributes:
        VENUE: ``binance``.
    """

    VENUE = instruments.Venue.BINANCE

    def __init__(
        self,
        http_client: http.VenueHttp,
        clock: clock_lib.Clock,
        connect: ws.ConnectFn = ws.default_connect,
        verified_at_ms: int | None = None,
        *,
        rust_candles: rust_binance.RustBinanceCandles | None = None,
        spot_http: http.VenueHttp | None = None,
    ) -> None:
        """Initializes the adapter.

        Args:
            http_client: HTTP client for ``REST_URL``.
            clock: Time source.
            connect: WebSocket connector.
            verified_at_ms: When capabilities were last verified live.
            rust_candles: Optional v1 transport for the supported Rust series.
            spot_http: HTTP client for ``SPOT_REST_URL``; without it only
                perpetuals are listed.
        """
        super().__init__(http_client, clock)
        self._connect = connect
        self._verified_at_ms = verified_at_ms
        self._rust_candles = rust_candles
        self._spot_http = spot_http
        self._spot: dict[str, instruments.Instrument] = {}

    def capabilities(self) -> capabilities.VenueCapabilities:
        """Returns verified capabilities.

        Returns:
            Capabilities.
        """
        market_types: tuple[instruments.MarketType, ...] = (
            instruments.MarketType.PERP,
        )
        if self._spot_http is not None:
            market_types = (*market_types, instruments.MarketType.SPOT)
        return capabilities.VenueCapabilities(
            venue=self.VENUE,
            display_name="Binance USDⓈ-M",
            market_types=market_types,
            market_data=capabilities.MarketDataCapabilities(
                rest_history=True,
                native_ws_candles=True,
                native_ws_trades=True,
                book_snapshot=True,
                open_interest=True,
                funding=True,
                trades_history=True,
                taker_volume=True,
            ),
            timeframes=_TF,
            trade_built_timeframes=timeframes.SECONDS,
            notes=(
                "Kline and aggTrade WebSockets use the /market/ws route.",
                "Seconds bars are built from aggTrades; the REST history "
                "reaches back 48 hours and trade_count is null (fills are "
                "aggregated).",
                "Depth streams are not wired yet.",
                "Open interest is per symbol (no bulk endpoint).",
                "Spot pairs come from data-api.binance.vision: minute and "
                "longer bars, tickers and depth; no seconds bars, trades, "
                "funding or open interest.",
            ),
            docs_url=(
                "https://developers.binance.com/docs/derivatives/"
                "usds-margined-futures/"
            ),
            verified_at_ms=self._verified_at_ms,
        )

    async def _load_instruments(
        self,
    ) -> tuple[list[instruments.Instrument], dict[str, Mapping[str, Any]]]:
        """Fetches exchangeInfo and fundingInfo, and the spot exchangeInfo.

        Spot pairs are kept in ``_spot``: they share native symbols with the
        perpetuals, which the base class keys by native symbol. A failed spot
        listing keeps the previous spot pairs and never fails the
        perpetuals.

        Returns:
            Perpetuals and empty native metadata.
        """
        info, funding = await asyncio.gather(
            self._http.get("/fapi/v1/exchangeInfo"),
            self._http.get("/fapi/v1/fundingInfo"),
        )
        if self._spot_http is not None:
            try:
                spot_info = await self._spot_http.get("/api/v3/exchangeInfo")
            except errors.JosephError as err:
                _LOG.warning("binance spot listing failed: %s", err)
            else:
                stamp = self._clock.now_ms()
                self._spot = {
                    str(row["symbol"]): parse_spot_instrument(row, stamp)
                    for row in spot_info["symbols"]
                }
        hours = {
            str(row["symbol"]): float(row["fundingIntervalHours"])
            for row in funding
            if row.get("fundingIntervalHours")
        }
        now = self._clock.now_ms()
        rows = [
            parsed
            for parsed in (
                parse_instrument(s, hours, now) for s in info["symbols"]
            )
            if parsed is not None
        ]
        return rows, {}

    async def list_instruments(self) -> list[instruments.Instrument]:
        """Lists the perpetuals, then the spot pairs.

        Returns:
            Instruments.
        """
        perpetuals = await super().list_instruments()
        return [*perpetuals, *self._spot.values()]

    async def _require(
        self, instrument: instruments.InstrumentId
    ) -> instruments.Instrument:
        """Resolves a perpetual or a spot pair.

        Args:
            instrument: Canonical id.

        Returns:
            The instrument.

        Raises:
            errors.NotFoundError: If Binance does not list it.
        """
        if instrument.venue is not self.VENUE or not is_spot(instrument):
            return await super()._require(instrument)
        if not self._spot:
            await self.list_instruments()
        found = self._spot.get(instrument.venue_market_id)
        if found is None or found.instrument_id != instrument:
            raise errors.NotFoundError(f"unknown instrument {instrument}")
        return found

    def _spot_client(self) -> http.VenueHttp:
        """Returns the spot HTTP client.

        Returns:
            Client for ``SPOT_REST_URL``.

        Raises:
            errors.UnsupportedError: Without a spot client.
        """
        if self._spot_http is None:
            raise errors.UnsupportedError("Binance spot is not configured")
        return self._spot_http

    def _perpetual_only(
        self, instrument: instruments.InstrumentId, what: str
    ) -> None:
        """Rejects perpetual-only data for a spot pair.

        Args:
            instrument: Canonical id.
            what: Data asked for, for the message.

        Raises:
            errors.UnsupportedError: For a spot pair.
        """
        if is_spot(instrument):
            raise errors.UnsupportedError(
                f"Binance spot serves no {what} in Joseph"
            )

    async def fetch_candles(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        start_ms: int,
        end_ms: int,
        limit: int | None = None,
    ) -> list[market.Candle]:
        """Fetches klines with pagination (1500 per request).

        Without ``limit`` paging stops once 10,000 bars are fetched, so a
        longer range returns its oldest bars.

        Args:
            instrument: Instrument.
            timeframe: Resolution.
            start_ms: Inclusive start, epoch milliseconds.
            end_ms: Exclusive end, epoch milliseconds.
            limit: Optional maximum bars (newest kept).

        Returns:
            Ascending candles.

        Raises:
            errors.UnsupportedError: For a resolution Binance does not
                serve.
            errors.VenueUnavailableError: If the selected transport fails.
        """
        self._require_timeframe(timeframe)
        if timeframe.is_seconds:
            self._perpetual_only(instrument, "seconds bars")
            return await self._fetch_trade_candles(
                instrument, timeframe, start_ms, end_ms, limit
            )
        await self._require(instrument)
        if self._rust_candles and rust_binance.supports(instrument, timeframe):
            return await self._rust_candles.fetch_candles(
                instrument, timeframe, start_ms, end_ms, limit
            )
        spot = is_spot(instrument)
        client = self._spot_client() if spot else self._http
        path = "/api/v3/klines" if spot else "/fapi/v1/klines"
        page = _MAX_SPOT_KLINES if spot else _MAX_KLINES
        rows: list[market.Candle] = []
        cursor = timeframe.floor(start_ms)
        wanted = limit or 10_000
        if limit is not None:
            cursor = base.newest_window_start(
                timeframe, start_ms, end_ms, limit
            )
        while cursor < end_ms and len(rows) < wanted:
            # ``endTime`` is inclusive.
            batch = await client.get(
                path,
                params={
                    "symbol": instrument.venue_market_id,
                    "interval": timeframe.value,
                    "startTime": cursor,
                    "endTime": end_ms - 1,
                    "limit": page,
                },
            )
            now = self._clock.now_ms()
            parsed = [
                parse_kline_row(r, instrument, timeframe, now) for r in batch
            ]
            rows.extend(parsed)
            if len(batch) < page:
                break
            cursor = parsed[-1].end_ms
        return base.clip_range(rows, start_ms, end_ms, limit)

    async def fetch_snapshot(
        self, instrument: instruments.InstrumentId
    ) -> market.MarketSnapshot:
        """Fetches mark/index/funding, 24h stats, BBO and open interest.

        Args:
            instrument: Instrument.

        Returns:
            Snapshot.
        """
        listed = await self._require(instrument)
        params = {"symbol": instrument.venue_market_id}
        if is_spot(instrument):
            return await self._spot_snapshot(instrument, params)
        premium, ticker, book, oi = await asyncio.gather(
            self._http.get("/fapi/v1/premiumIndex", params=params),
            self._http.get("/fapi/v1/ticker/24hr", params=params),
            self._http.get("/fapi/v1/ticker/bookTicker", params=params),
            self._http.get("/fapi/v1/openInterest", params=params),
        )
        now = self._clock.now_ms()
        snapshot = self._snapshot(
            instrument,
            listed=listed,
            premium=premium,
            ticker=ticker,
            book=book,
            now_ms=now,
        )
        mark = base.dec(premium["markPrice"])
        base_oi = base.dec(oi["openInterest"])
        return dataclasses.replace(
            snapshot,
            open_interest=market.OpenInterest(
                instrument_id=instrument,
                base_quantity=base_oi,
                notional_usd=base_oi * mark,
                mark_price=mark,
                source="binance.rest",
                as_of_ms=int(oi.get("time", now)),
            ),
        )

    async def _spot_snapshot(
        self, instrument: instruments.InstrumentId, params: dict[str, str]
    ) -> market.MarketSnapshot:
        """Fetches a spot pair's 24h ticker and best bid and ask.

        Args:
            instrument: Spot pair.
            params: ``{"symbol": …}`` query.

        Returns:
            Snapshot without mark, funding or open interest.
        """
        client = self._spot_client()
        ticker, book = await asyncio.gather(
            client.get("/api/v3/ticker/24hr", params=params),
            client.get("/api/v3/ticker/bookTicker", params=params),
        )
        return market.MarketSnapshot(
            instrument_id=instrument,
            feed_state=quality.FeedState.LIVE,
            source="binance.rest",
            as_of_ms=self._clock.now_ms(),
            last=base.opt_dec(ticker.get("lastPrice")),
            best_bid=base.opt_dec(book.get("bidPrice")),
            best_ask=base.opt_dec(book.get("askPrice")),
            turnover_24h_quote=base.opt_dec(ticker.get("quoteVolume")),
            volume_24h_base=base.opt_dec(ticker.get("volume")),
            change_24h_pct=base.opt_dec(ticker.get("priceChangePercent")),
        )

    def _snapshot(
        self,
        instrument: instruments.InstrumentId,
        *,
        listed: instruments.Instrument,
        premium: Mapping[str, Any],
        ticker: Mapping[str, Any] | None,
        book: Mapping[str, Any] | None,
        now_ms: int,
    ) -> market.MarketSnapshot:
        """Assembles a snapshot from REST payloads.

        Args:
            instrument: Instrument.
            listed: Instrument metadata.
            premium: premiumIndex payload (``lastFundingRate`` is the
                current period's predicted rate).
            ticker: ticker/24hr payload, or ``None`` to omit its fields.
            book: bookTicker payload, or ``None`` to omit best bid/ask.
            now_ms: Receipt time, epoch milliseconds.

        Returns:
            Snapshot without open interest; ``priceChangePercent`` is
            already in percent.
        """
        funding = market.Funding(
            instrument_id=instrument,
            rate=base.dec(premium["lastFundingRate"]),
            interval_hours=listed.funding_interval_hours or 8.0,
            kind=market.FundingKind.PREDICTED,
            effective_time_ms=int(premium["nextFundingTime"]),
            next_funding_ms=int(premium["nextFundingTime"]),
            source="binance.rest",
            as_of_ms=int(premium.get("time", now_ms)),
        )
        return market.MarketSnapshot(
            instrument_id=instrument,
            feed_state=quality.FeedState.LIVE,
            source="binance.rest",
            as_of_ms=now_ms,
            last=base.opt_dec(ticker.get("lastPrice")) if ticker else None,
            mark=base.dec(premium["markPrice"]),
            index=base.opt_dec(premium.get("indexPrice")),
            best_bid=base.opt_dec(book.get("bidPrice")) if book else None,
            best_ask=base.opt_dec(book.get("askPrice")) if book else None,
            turnover_24h_quote=(
                base.opt_dec(ticker.get("quoteVolume")) if ticker else None
            ),
            volume_24h_base=(
                base.opt_dec(ticker.get("volume")) if ticker else None
            ),
            change_24h_pct=(
                base.opt_dec(ticker.get("priceChangePercent"))
                if ticker
                else None
            ),
            funding=funding,
        )

    async def fetch_snapshots(self) -> list[market.MarketSnapshot]:
        """Fetches bulk 24h tickers, premium index and BBO (no OI).

        Returns:
            Snapshots for listed perpetuals.
        """
        await self.list_instruments()
        tickers, premiums, book_tickers = await asyncio.gather(
            self._http.get("/fapi/v1/ticker/24hr"),
            self._http.get("/fapi/v1/premiumIndex"),
            self._http.get("/fapi/v1/ticker/bookTicker"),
        )
        by_ticker = {str(t["symbol"]): t for t in tickers}
        by_book = {str(b["symbol"]): b for b in book_tickers}
        now = self._clock.now_ms()
        snapshots = []
        for premium in premiums:
            native = str(premium["symbol"])
            listed = self._instruments.get(native)
            if listed is None or not premium.get("markPrice"):
                continue
            snapshots.append(
                self._snapshot(
                    listed.instrument_id,
                    listed=listed,
                    premium=premium,
                    ticker=by_ticker.get(native),
                    book=by_book.get(native),
                    now_ms=now,
                )
            )
        return snapshots

    async def fetch_order_book(
        self, instrument: instruments.InstrumentId, depth: int
    ) -> market.OrderBook:
        """Fetches a depth snapshot.

        Args:
            instrument: Instrument.
            depth: Levels per side (rounded up to a size Binance accepts,
                at most 1000).

        Returns:
            Order book.
        """
        await self._require(instrument)
        if is_spot(instrument):
            limit = next((d for d in _SPOT_DEPTH_LIMITS if d >= depth), 5000)
            payload = await self._spot_client().get(
                "/api/v3/depth",
                params={"symbol": instrument.venue_market_id, "limit": limit},
            )
        else:
            limit = next((d for d in _DEPTH_LIMITS if d >= depth), 1000)
            payload = await self._http.get(
                "/fapi/v1/depth",
                params={
                    "symbol": instrument.venue_market_id,
                    "limit": limit,
                },
            )
        now = self._clock.now_ms()
        return books.snapshot_book(
            instrument,
            [(base.dec(p), base.dec(q)) for p, q in payload["bids"]],
            [(base.dec(p), base.dec(q)) for p, q in payload["asks"]],
            ts_ms=int(payload.get("T", now)),
            received_ms=now,
            source="binance.rest",
            sequence=int(payload["lastUpdateId"]),
        )

    async def fetch_open_interest(
        self, instrument: instruments.InstrumentId
    ) -> market.OpenInterest:
        """Fetches open interest valued at the mark price.

        Args:
            instrument: Instrument.

        Returns:
            Open interest.
        """
        self._perpetual_only(instrument, "open interest")
        await self._require(instrument)
        params = {"symbol": instrument.venue_market_id}
        oi, premium = await asyncio.gather(
            self._http.get("/fapi/v1/openInterest", params=params),
            self._http.get("/fapi/v1/premiumIndex", params=params),
        )
        mark = base.dec(premium["markPrice"])
        base_oi = base.dec(oi["openInterest"])
        return market.OpenInterest(
            instrument_id=instrument,
            base_quantity=base_oi,
            notional_usd=base_oi * mark,
            mark_price=mark,
            source="binance.rest",
            as_of_ms=int(oi.get("time", self._clock.now_ms())),
        )

    async def fetch_funding(
        self, instrument: instruments.InstrumentId
    ) -> market.Funding:
        """Fetches the predicted funding for the current period.

        Args:
            instrument: Instrument.

        Returns:
            Funding.

        Raises:
            errors.MissingDataError: If the snapshot carries no funding
                (a guard: ``_snapshot`` always sets it).
        """
        self._perpetual_only(instrument, "funding")
        listed = await self._require(instrument)
        premium = await self._http.get(
            "/fapi/v1/premiumIndex",
            params={"symbol": instrument.venue_market_id},
        )
        snapshot = self._snapshot(
            instrument,
            listed=listed,
            premium=premium,
            ticker=None,
            book=None,
            now_ms=self._clock.now_ms(),
        )
        if snapshot.funding is None:  # pragma: no cover - always set.
            raise errors.MissingDataError("funding unavailable")
        return snapshot.funding

    def _trade_spec(
        self, instrument: instruments.InstrumentId
    ) -> ws.WsTradeSpec:
        """Describes the ``<sym>@aggTrade`` stream on the /market route.

        Args:
            instrument: Instrument.

        Returns:
            Trade stream spec (``LIST_SUBSCRIPTIONS`` as heartbeat).
        """
        self._perpetual_only(instrument, "trades")

        def parse(raw: str | bytes, now_ms: int) -> list[market.Trade]:
            """Parses one frame.

            Args:
                raw: Frame payload.
                now_ms: Receipt time, epoch milliseconds.

            Returns:
                Trades.
            """
            return parse_ws_agg_trade(raw, instrument, now_ms)

        stream = f"{instrument.venue_market_id.lower()}@aggTrade"
        return ws.WsTradeSpec(
            url=WS_URL,
            subscribe=(
                json.dumps(
                    {"method": "SUBSCRIBE", "params": [stream], "id": 1}
                ),
            ),
            parse=parse,
            ping_message=json.dumps({"method": "LIST_SUBSCRIPTIONS", "id": 2}),
            ping_interval_s=5.0,
            idle_timeout_s=30.0,
        )

    async def _trade_history(
        self,
        instrument: instruments.InstrumentId,
        start_ms: int,
        end_ms: int,
        max_pages: int,
    ) -> trades_lib.TradeCoverage:
        """Collects the newest complete aggTrades of a range.

        Args:
            instrument: Instrument.
            start_ms: Inclusive start, epoch milliseconds.
            end_ms: Exclusive end, epoch milliseconds.
            max_pages: Request budget.

        Returns:
            Complete suffix of the range, never older than the 48 h the
            endpoint serves (empty when the range ends before that).
        """
        self._perpetual_only(instrument, "trades")
        oldest = self._clock.now_ms() - _AGG_HISTORY_MS
        if end_ms <= oldest:
            return trades_lib.TradeCoverage((), end_ms, end_ms)
        symbol = instrument.venue_market_id

        async def page(start: int, end: int) -> trades_lib.TradeCoverage:
            """Fetches one oldest-first page.

            Args:
                start: Inclusive start, epoch milliseconds.
                end: Exclusive end, epoch milliseconds.

            Returns:
                Prefix coverage of the page (complete when fewer than
                ``_MAX_AGG_TRADES`` rows came back).
            """
            rows = await self._http.get(
                "/fapi/v1/aggTrades",
                # ``endTime`` is inclusive.
                params={
                    "symbol": symbol,
                    "startTime": start,
                    "endTime": end - 1,
                    "limit": _MAX_AGG_TRADES,
                },
            )
            trades = parse_agg_trade_rows(
                list(rows), instrument, self._clock.now_ms()
            )
            return trades_lib.coverage_from_prefix(
                trades, start, end, len(rows) < _MAX_AGG_TRADES
            )

        return await base.suffix_by_chunks(
            page,
            max(start_ms, oldest),
            end_ms,
            max_pages,
            max_window_ms=_AGG_WINDOW_MS,
        )

    async def stream_candles(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        tracker: health.FeedHealthTracker | None = None,
    ) -> AsyncIterator[market.Candle]:
        """Streams native klines with REST recovery.

        Args:
            instrument: Instrument.
            timeframe: Resolution.
            tracker: Optional health tracker.

        Yields:
            Candle updates; closed bars carry ``is_final=True``.

        Raises:
            errors.VenueUnavailableError: If the selected stream cannot recover.
        """
        self._require_timeframe(timeframe)
        if timeframe.is_seconds:
            self._perpetual_only(instrument, "seconds bars")
            bars = self._stream_trade_candles(instrument, timeframe, tracker)
            async with contextlib.aclosing(bars):
                async for bar in bars:
                    yield bar
            return
        await self._require(instrument)
        if self._rust_candles and rust_binance.supports(instrument, timeframe):
            updates = self._rust_candles.stream_candles(
                instrument, timeframe, tracker
            )
            async with contextlib.aclosing(updates):
                async for update in updates:
                    yield update
            return
        symbol = instrument.venue_market_id.lower()

        def parse(raw: str | bytes, now_ms: int) -> list[market.Candle]:
            """Parses one frame.

            Args:
                raw: Frame payload.
                now_ms: Receipt time, epoch milliseconds.

            Returns:
                Candles.
            """
            return parse_ws_kline(raw, instrument, timeframe, now_ms)

        async def backfill(start: int, end: int) -> list[market.Candle]:
            """Fetches missed bars over REST.

            Args:
                start: Inclusive start, epoch milliseconds.
                end: Exclusive end, epoch milliseconds.

            Returns:
                Candles.
            """
            return await self.fetch_candles(instrument, timeframe, start, end)

        # The stream is named in the URL path, so nothing is subscribed, and
        # Binance sends protocol pings (answered by ``websockets``) instead
        # of expecting application pings.
        stream_base = SPOT_WS_URL if is_spot(instrument) else WS_URL
        spec = ws.WsCandleSpec(
            url=f"{stream_base}/{symbol}@kline_{timeframe.value}",
            subscribe=(),
            parse=parse,
            timeframe=timeframe,
            venue_marks_final=True,
        )
        candles = ws.stream_with_recovery(
            spec,
            backfill=backfill,
            clock=self._clock,
            connect=self._connect,
            tracker=tracker,
        )
        async with contextlib.aclosing(candles):
            async for candle in candles:
                yield candle

    async def close(self) -> None:
        """Closes the native and optional Rust HTTP clients.

        Returns:
            None.
        """
        try:
            if self._rust_candles is not None:
                await self._rust_candles.close()
        finally:
            await super().close()
