# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Coinbase Exchange public spot market data over REST.

Written from the Coinbase Exchange REST documentation
(https://docs.cdp.coinbase.com/exchange/introduction/welcome): products from
``GET /products``, candles from ``GET /products/{id}/candles`` and the
ticker from ``GET /products/{id}/ticker``.

Canonical ids use the product id (``coinbase:spot:BTC-USD``). Candle rows
are ``[time, low, high, open, close, volume]`` with the time in seconds; at
most 300 rows come back per request. An interval without trades has no
row. Live prices are explicit REST polling by the feed router. Resolutions
other than the six native granularities are aggregated by the engine.
"""

from __future__ import annotations

import datetime
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any

from joseph.domain import decimals
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import timeframes
from joseph.market_data.adapters import base
from joseph.market_data.adapters import public_venue
from joseph.market_data.domain import capabilities

REST_URL = "https://api.exchange.coinbase.com"
"""Public REST origin."""
DOCS_URL = "https://docs.cdp.coinbase.com/exchange/introduction/welcome"
"""Official API documentation."""

_PAGE = 300
"""Most candles one request returns."""
_GRANULARITY = {
    timeframes.Timeframe.M1: 60,
    timeframes.Timeframe.M5: 300,
    timeframes.Timeframe.M15: 900,
    timeframes.Timeframe.H1: 3600,
    timeframes.Timeframe.H6: 21600,
    timeframes.Timeframe.D1: 86400,
}
"""Native ``granularity`` seconds per timeframe."""


def parse_product(
    row: Mapping[str, Any], now_ms: int
) -> instruments.Instrument | None:
    """Converts one ``/products`` row.

    Args:
        row: Product row.
        now_ms: Fetch time.

    Returns:
        Instrument, or ``None`` for a delisted product.
    """
    state = str(row.get("status"))
    if state == "delisted":
        return None
    product = str(row["id"])
    base_coin = public_venue.canonical_coin(str(row["base_currency"]))
    quote = str(row["quote_currency"]).upper()
    lot = base.dec(row.get("base_increment") or "1")
    status = instruments.InstrumentStatus.UNKNOWN
    if state == "online":
        status = instruments.InstrumentStatus.TRADING
    if state == "online" and row.get("trading_disabled"):
        status = instruments.InstrumentStatus.HALTED
    return instruments.Instrument(
        key=instruments.InstrumentKey(
            instrument_id=instruments.InstrumentId(
                instruments.Venue.COINBASE, instruments.MarketType.SPOT, product
            ),
            canonical_base=base_coin,
            quote=quote,
            settlement=quote,
        ),
        display_symbol=product,
        tick_size=base.dec(row.get("quote_increment") or "0.01"),
        lot_size=lot,
        min_qty=lot,
        min_notional=base.opt_dec(row.get("min_market_funds")),
        contract_multiplier=decimals.ONE,
        linear=True,
        status=status,
        asset_class=public_venue.asset_class(base_coin),
        source=CoinbaseAdapter.REST_SOURCE,
        as_of_ms=now_ms,
    )


def _iso(ms: int) -> str:
    """Formats epoch milliseconds as an ISO 8601 UTC time.

    Args:
        ms: Epoch milliseconds.

    Returns:
        ISO 8601 text with a ``Z`` suffix.
    """
    moment = datetime.datetime.fromtimestamp(ms / 1000, tz=datetime.UTC)
    return moment.strftime("%Y-%m-%dT%H:%M:%SZ")


class CoinbaseAdapter(public_venue.PublicVenueAdapter):
    """Coinbase Exchange public spot market data (REST only).

    Attributes:
        VENUE: Venue served.
        REST_SOURCE: Provenance label of REST candles and snapshots.
        WS_SOURCE: Provenance label of streamed bars.
        SETTLE_MS: Live bars are polled, so a REST bar is final only
            ``public_venue.POLL_SETTLE_MS`` after it ends.
    """

    VENUE = instruments.Venue.COINBASE
    REST_SOURCE = "coinbase.rest"
    WS_SOURCE = "coinbase.ws"
    SETTLE_MS = public_venue.POLL_SETTLE_MS

    def capabilities(self) -> capabilities.VenueCapabilities:
        """Returns what this adapter serves.

        Returns:
            Capabilities.
        """
        return capabilities.VenueCapabilities(
            venue=self.VENUE,
            display_name="Coinbase Exchange",
            market_types=(instruments.MarketType.SPOT,),
            market_data=capabilities.MarketDataCapabilities(rest_history=True),
            timeframes=tuple(_GRANULARITY),
            notes=(
                "Public Exchange REST data; no API key.",
                "Live prices are REST polling (labelled POLL); no exchange "
                "WebSocket is opened.",
                "Intervals without trades have no candle.",
            ),
            docs_url=DOCS_URL,
            settle_ms=self.SETTLE_MS,
        )

    async def _load_instruments(
        self,
    ) -> tuple[list[instruments.Instrument], dict[str, Mapping[str, Any]]]:
        """Loads the products.

        Returns:
            Instruments and empty metadata.
        """
        payload = await self._http.get("/products")
        now = self._clock.now_ms()
        rows = [parse_product(row, now) for row in payload or []]
        return [row for row in rows if row is not None], {}

    async def fetch_candles(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        start_ms: int,
        end_ms: int,
        limit: int | None = None,
    ) -> list[market.Candle]:
        """Fetches candles in windows of 300 bars, newest window first.

        Args:
            instrument: Exact Coinbase instrument.
            timeframe: Resolution.
            start_ms: Inclusive start, epoch milliseconds.
            end_ms: Exclusive end, epoch milliseconds.
            limit: Optional maximum bars (the newest are kept).

        Returns:
            Ascending candles.
        """
        self._require_timeframe(timeframe)
        await self._require(instrument)
        oldest = self.window(timeframe, start_ms, end_ms, limit)
        step = _GRANULARITY[timeframe] * 1000
        rows: list[market.Candle] = []
        window_end = end_ms
        for _ in range(public_venue.MAX_HISTORY_PAGES):
            if window_end <= oldest:
                break
            window_start = max(oldest, window_end - _PAGE * step)
            payload = await self._http.get(
                f"/products/{instrument.venue_market_id}/candles",
                params={
                    "granularity": _GRANULARITY[timeframe],
                    "start": _iso(window_start),
                    "end": _iso(window_end - 1),
                },
            )
            rows.extend(
                self._row(row, instrument, timeframe) for row in payload or []
            )
            window_end = window_start
        return base.clip_range(rows, start_ms, end_ms, limit)

    def _row(
        self,
        row: Sequence[Any],
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
    ) -> market.Candle:
        """Converts ``[time, low, high, open, close, volume]``.

        Args:
            row: Candle row (time in seconds).
            instrument: Instrument.
            timeframe: Resolution.

        Returns:
            Display-grade candle.
        """
        return self.rest_candle(
            instrument,
            timeframe,
            int(row[0]) * 1000,
            (row[3], row[2], row[1], row[4], row[5]),
        )

    async def fetch_snapshot(
        self, instrument: instruments.InstrumentId
    ) -> market.MarketSnapshot:
        """Reads the ticker of one product.

        Coinbase's ticker carries no 24-hour reference price, so the change
        stays ``None``.

        Args:
            instrument: Exact Coinbase instrument.

        Returns:
            Snapshot.
        """
        await self._require(instrument)
        row = await self._http.get(
            f"/products/{instrument.venue_market_id}/ticker"
        )
        return self.snapshot(
            instrument,
            last=row.get("price"),
            best_bid=row.get("bid"),
            best_ask=row.get("ask"),
            volume_24h_base=row.get("volume"),
        )
