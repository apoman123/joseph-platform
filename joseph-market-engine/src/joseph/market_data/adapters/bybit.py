# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Bybit v5 public market data: spot, linear and inverse contracts.

Written from Bybit's public v5 documentation
(https://bybit-exchange.github.io/docs/v5/intro): instruments from
``GET /v5/market/instruments-info``, history from ``GET /v5/market/kline``,
tickers from ``GET /v5/market/tickers`` and live bars from the public
``kline.{interval}.{symbol}`` topic of the category's stream.

Canonical ids keep the three categories apart, because Bybit reuses one
symbol across them (``BTCUSDT`` is both a spot pair and a perpetual):

* spot ``bybit:spot:S_BTCUSDT``;
* linear perpetuals and futures ``bybit:perp:BTCUSDT``,
  ``bybit:future:BTCUSDT-27DEC24``;
* inverse perpetuals and futures ``bybit:perp:I_BTCUSD``,
  ``bybit:future:I_BTCUSDH25``.

Inverse contracts publish ``volume`` in contracts (USD) and ``turnover`` in
the base coin, so their base volume is the native turnover.
"""

from __future__ import annotations

import contextlib
import dataclasses
import json
from collections.abc import AsyncGenerator
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any

from joseph.domain import decimals
from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import quality
from joseph.domain import timeframes
from joseph.market_data.adapters import base
from joseph.market_data.adapters import public_venue
from joseph.market_data.adapters import ws
from joseph.market_data.domain import capabilities
from joseph.market_data.domain import health

REST_URL = "https://api.bybit.com"
"""Public REST origin."""
WS_URL = "wss://stream.bybit.com/v5/public"
"""Public stream prefix; the category is the last path segment."""
DOCS_URL = "https://bybit-exchange.github.io/docs/v5/intro"
"""Official API documentation."""

_SPOT_PREFIX = "S_"
_INVERSE_PREFIX = "I_"
_PAGE = 1000
"""Most rows one ``kline`` or ``instruments-info`` request returns."""
_PING = json.dumps({"op": "ping"})
"""Application heartbeat Bybit asks clients to send every 20 seconds."""
_INTERVALS = {
    timeframes.Timeframe.M1: "1",
    timeframes.Timeframe.M3: "3",
    timeframes.Timeframe.M5: "5",
    timeframes.Timeframe.M15: "15",
    timeframes.Timeframe.M30: "30",
    timeframes.Timeframe.H1: "60",
    timeframes.Timeframe.H2: "120",
    timeframes.Timeframe.H4: "240",
    timeframes.Timeframe.H6: "360",
    timeframes.Timeframe.H12: "720",
    timeframes.Timeframe.D1: "D",
    timeframes.Timeframe.W1: "W",
    timeframes.Timeframe.MN1: "M",
}
"""Kline ``interval`` values per timeframe (all on the UTC grid)."""
_STATUS = {
    "Trading": instruments.InstrumentStatus.TRADING,
    "PreLaunch": instruments.InstrumentStatus.PRE_LAUNCH,
    "Delivering": instruments.InstrumentStatus.HALTED,
    "Closed": instruments.InstrumentStatus.DELISTED,
}


@dataclasses.dataclass(frozen=True, slots=True)
class Market:
    """Bybit category and native symbol behind a canonical id.

    Attributes:
        category: ``spot``, ``linear`` or ``inverse``.
        symbol: Native Bybit symbol.
    """

    category: str
    symbol: str


def market_of(instrument: instruments.InstrumentId) -> Market:
    """Resolves the Bybit category and symbol of a canonical id.

    Args:
        instrument: Canonical Bybit id.

    Returns:
        Category and native symbol.
    """
    native = instrument.venue_market_id
    if native.startswith(_SPOT_PREFIX):
        return Market("spot", native.removeprefix(_SPOT_PREFIX))
    if native.startswith(_INVERSE_PREFIX):
        return Market("inverse", native.removeprefix(_INVERSE_PREFIX))
    return Market("linear", native)


def parse_instrument(
    row: Mapping[str, Any], category: str, now_ms: int
) -> instruments.Instrument | None:
    """Converts one ``instruments-info`` row.

    Args:
        row: Instrument row.
        category: Category the row was listed under.
        now_ms: Fetch time.

    Returns:
        Instrument, or ``None`` for an unknown contract type.
    """
    symbol = str(row["symbol"])
    contract = str(row.get("contractType") or "")
    if category == "spot":
        market_type = instruments.MarketType.SPOT
        native = f"{_SPOT_PREFIX}{symbol}"
    elif contract.endswith("Perpetual"):
        market_type = instruments.MarketType.PERP
        native = symbol
    elif contract.endswith("Futures"):
        market_type = instruments.MarketType.FUTURE
        native = symbol
    else:
        return None
    if category == "inverse":
        native = f"{_INVERSE_PREFIX}{symbol}"
    base_coin = public_venue.canonical_coin(str(row["baseCoin"]))
    quote = str(row["quoteCoin"]).upper()
    price = row.get("priceFilter") or {}
    lot = row.get("lotSizeFilter") or {}
    step = base.dec(lot.get("qtyStep") or lot.get("basePrecision") or "1")
    funding = row.get("fundingInterval")
    return instruments.Instrument(
        key=instruments.InstrumentKey(
            instrument_id=instruments.InstrumentId(
                instruments.Venue.BYBIT, market_type, native
            ),
            canonical_base=base_coin,
            quote=quote,
            settlement=str(row.get("settleCoin") or quote).upper(),
        ),
        display_symbol=symbol,
        tick_size=base.dec(price.get("tickSize") or "0.01"),
        lot_size=step,
        min_qty=base.opt_dec(lot.get("minOrderQty")) or step,
        max_qty=base.opt_dec(lot.get("maxOrderQty")),
        min_notional=base.opt_dec(
            lot.get("minNotionalValue") or lot.get("minOrderAmt")
        ),
        contract_multiplier=decimals.ONE,
        linear=category != "inverse",
        status=_STATUS.get(
            str(row.get("status")), instruments.InstrumentStatus.UNKNOWN
        ),
        asset_class=public_venue.asset_class(base_coin),
        source=BybitAdapter.REST_SOURCE,
        as_of_ms=now_ms,
        funding_interval_hours=(float(funding) / 60 if funding else None),
        max_leverage=base.opt_dec(
            (row.get("leverageFilter") or {}).get("maxLeverage")
        ),
    )


def volumes(
    category: str, volume: object, turnover: object
) -> tuple[object, object]:
    """Orders Bybit's volume fields as (base volume, quote turnover).

    Args:
        category: Bybit category.
        volume: Native ``volume`` (contracts for inverse).
        turnover: Native ``turnover`` (base coin for inverse).

    Returns:
        Base volume and quote turnover.
    """
    if category == "inverse":
        return turnover, volume
    return volume, turnover


class BybitAdapter(public_venue.PublicVenueAdapter):
    """Bybit public spot, linear and inverse market data.

    Attributes:
        VENUE: Venue served.
        REST_SOURCE: Provenance label of REST candles and snapshots.
        WS_SOURCE: Provenance label of streamed bars.
    """

    VENUE = instruments.Venue.BYBIT
    REST_SOURCE = "bybit.rest"
    WS_SOURCE = "bybit.ws"

    def capabilities(self) -> capabilities.VenueCapabilities:
        """Returns what this adapter serves.

        Returns:
            Capabilities.
        """
        return capabilities.VenueCapabilities(
            venue=self.VENUE,
            display_name="Bybit",
            market_types=(
                instruments.MarketType.SPOT,
                instruments.MarketType.PERP,
                instruments.MarketType.FUTURE,
            ),
            market_data=capabilities.MarketDataCapabilities(
                rest_history=True, native_ws_candles=True
            ),
            timeframes=tuple(_INTERVALS),
            notes=(
                "Public v5 data; no API key.",
                "Spot ids carry an S_ prefix and inverse contracts an I_ "
                "prefix, because Bybit reuses symbols across categories.",
                "Inverse volume is the native turnover (base coin).",
            ),
            docs_url=DOCS_URL,
        )

    async def _load_instruments(
        self,
    ) -> tuple[list[instruments.Instrument], dict[str, Mapping[str, Any]]]:
        """Loads every category, following the page cursor.

        Returns:
            Instruments and empty metadata.
        """
        rows: list[instruments.Instrument] = []
        for category in ("spot", "linear", "inverse"):
            cursor = ""
            for _ in range(public_venue.MAX_HISTORY_PAGES):
                params: dict[str, Any] = {"category": category, "limit": _PAGE}
                if cursor:
                    params["cursor"] = cursor
                result = await self._result(
                    "/v5/market/instruments-info", params
                )
                now = self._clock.now_ms()
                for item in result.get("list") or []:
                    parsed = parse_instrument(item, category, now)
                    if parsed is not None:
                        rows.append(parsed)
                cursor = str(result.get("nextPageCursor") or "")
                if not cursor:
                    break
        return rows, {}

    async def _result(
        self, path: str, params: dict[str, Any]
    ) -> Mapping[str, Any]:
        """Reads the ``result`` of a v5 envelope.

        Args:
            path: Endpoint path.
            params: Query parameters.

        Returns:
            The ``result`` object.
        """
        payload = await self._http.get(path, params=params)
        public_venue.require_ok(
            payload.get("retCode") == 0, "bybit", payload.get("retMsg")
        )
        result: Mapping[str, Any] = payload.get("result") or {}
        return result

    async def fetch_candles(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        start_ms: int,
        end_ms: int,
        limit: int | None = None,
    ) -> list[market.Candle]:
        """Fetches klines, paging backwards from the end of the range.

        Args:
            instrument: Exact Bybit instrument.
            timeframe: Resolution.
            start_ms: Inclusive start, epoch milliseconds.
            end_ms: Exclusive end, epoch milliseconds.
            limit: Optional maximum bars (the newest are kept).

        Returns:
            Ascending candles.
        """
        self._require_timeframe(timeframe)
        await self._require(instrument)
        target = market_of(instrument)
        oldest = self.window(timeframe, start_ms, end_ms, limit)
        rows: list[market.Candle] = []
        cursor = end_ms - 1
        for _ in range(public_venue.MAX_HISTORY_PAGES):
            if cursor < oldest:
                break
            result = await self._result(
                "/v5/market/kline",
                {
                    "category": target.category,
                    "symbol": target.symbol,
                    "interval": _INTERVALS[timeframe],
                    "start": oldest,
                    "end": cursor,
                    "limit": _PAGE,
                },
            )
            page = [
                self._rest_row(row, instrument, timeframe, target.category)
                for row in result.get("list") or []
            ]
            page = [c for c in page if c.start_ms <= cursor]
            if not page:
                break
            rows.extend(page)
            cursor = min(c.start_ms for c in page) - 1
        return base.clip_range(rows, start_ms, end_ms, limit)

    def _rest_row(
        self,
        row: Sequence[Any],
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        category: str,
    ) -> market.Candle:
        """Converts ``[start, open, high, low, close, volume, turnover]``.

        Args:
            row: Kline row.
            instrument: Instrument.
            timeframe: Resolution.
            category: Bybit category (inverse swaps the volume fields).

        Returns:
            Display-grade candle.
        """
        volume, turnover = volumes(
            category, row[5], row[6] if len(row) > 6 else None
        )
        return self.rest_candle(
            instrument,
            timeframe,
            int(row[0]),
            (row[1], row[2], row[3], row[4], volume),
            quote_turnover=turnover,
        )

    async def fetch_snapshot(
        self, instrument: instruments.InstrumentId
    ) -> market.MarketSnapshot:
        """Reads the ticker of one instrument.

        Args:
            instrument: Exact Bybit instrument.

        Returns:
            Snapshot.

        Raises:
            errors.MissingDataError: If Bybit returns no ticker.
        """
        await self._require(instrument)
        target = market_of(instrument)
        result = await self._result(
            "/v5/market/tickers",
            {"category": target.category, "symbol": target.symbol},
        )
        tickers = result.get("list") or []
        if not tickers:
            raise errors.MissingDataError(f"bybit has no ticker {instrument}")
        row = tickers[0]
        volume, turnover = volumes(
            target.category, row.get("volume24h"), row.get("turnover24h")
        )
        change = base.opt_dec(row.get("price24hPcnt"))
        return self.snapshot(
            instrument,
            last=row.get("lastPrice"),
            best_bid=row.get("bid1Price"),
            best_ask=row.get("ask1Price"),
            volume_24h_base=volume,
            turnover_24h_quote=turnover,
            change_24h_pct=None if change is None else change * 100,
            mark=row.get("markPrice"),
            index=row.get("indexPrice"),
        )

    def stream_candles(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        tracker: health.FeedHealthTracker | None = None,
    ) -> AsyncGenerator[market.Candle, None]:
        """Streams the public kline topic of one instrument.

        Args:
            instrument: Exact Bybit instrument.
            timeframe: Resolution.
            tracker: Optional health tracker.

        Returns:
            Async iterator of live and confirmed bars.
        """
        self._require_timeframe(timeframe)
        return self._stream(instrument, timeframe, tracker)

    async def _stream(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        tracker: health.FeedHealthTracker | None,
    ) -> AsyncGenerator[market.Candle, None]:
        """Runs the reconnecting kline stream.

        Args:
            instrument: Exact Bybit instrument.
            timeframe: Resolution.
            tracker: Optional health tracker.

        Yields:
            Changed candles.
        """
        await self._require(instrument)
        target = market_of(instrument)
        topic = f"kline.{_INTERVALS[timeframe]}.{target.symbol}"

        def parse(raw: str | bytes, now_ms: int) -> list[market.Candle]:
            """Parses one stream frame.

            Args:
                raw: Frame text.
                now_ms: Receipt time.

            Returns:
                Candles of a kline push; empty for acks and pongs.
            """
            frame = json.loads(raw)
            data = frame.get("data") if isinstance(frame, dict) else None
            if not isinstance(data, list):
                return []
            candles = []
            for item in data:
                volume, turnover = volumes(
                    target.category, item["volume"], item.get("turnover")
                )
                candles.append(
                    base.make_candle(
                        instrument_id=instrument,
                        timeframe=timeframe,
                        start_ms=int(item["start"]),
                        open_=base.dec(item["open"]),
                        high=base.dec(item["high"]),
                        low=base.dec(item["low"]),
                        close=base.dec(item["close"]),
                        base_volume=base.dec(volume),
                        quote_turnover=base.opt_dec(turnover),
                        now_ms=now_ms,
                        source=self.WS_SOURCE,
                        feed_state=quality.FeedState.LIVE,
                        is_final=bool(item.get("confirm")),
                    )
                )
            return candles

        async def backfill(start_ms: int, end_ms: int) -> list[market.Candle]:
            """Refills missed bars over REST.

            Args:
                start_ms: Inclusive start.
                end_ms: Exclusive end.

            Returns:
                Candles.
            """
            return await self.fetch_candles(
                instrument, timeframe, start_ms, end_ms
            )

        spec = ws.WsCandleSpec(
            url=f"{WS_URL}/{target.category}",
            subscribe=(json.dumps({"op": "subscribe", "args": [topic]}),),
            parse=parse,
            timeframe=timeframe,
            venue_marks_final=True,
            ping_message=_PING,
            ping_interval_s=20.0,
        )
        stream = ws.stream_with_recovery(
            spec,
            backfill=backfill,
            clock=self._clock,
            connect=self._connect,
            tracker=tracker,
        )
        async with contextlib.aclosing(stream):
            async for candle in stream:
                yield candle
