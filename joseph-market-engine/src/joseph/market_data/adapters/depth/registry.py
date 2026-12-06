# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Builds the order-book feeds of the enabled crypto venues.

One feed per venue and market type, as the Rust ``live_books`` routes them:
Binance, Bybit, OKX and Bitget spot and perpetuals; Coinbase and Kraken
spot; Hyperliquid, MEXC and Lighter perpetuals. Deriv publishes no order
book and keeps its adapter's ``UNSUPPORTED`` answer.
"""

from __future__ import annotations

from collections.abc import Iterable

import httpx

from joseph.domain import clock as clock_lib
from joseph.domain import instruments
from joseph.market_data.adapters import http
from joseph.market_data.adapters import ws
from joseph.market_data.adapters.depth import binance
from joseph.market_data.adapters.depth import bitget
from joseph.market_data.adapters.depth import bybit
from joseph.market_data.adapters.depth import coinbase
from joseph.market_data.adapters.depth import common
from joseph.market_data.adapters.depth import hyperliquid
from joseph.market_data.adapters.depth import kraken
from joseph.market_data.adapters.depth import lighter
from joseph.market_data.adapters.depth import mexc
from joseph.market_data.adapters.depth import okx
from joseph.market_data.app import order_books

_SPOT = instruments.MarketType.SPOT
_PERP = instruments.MarketType.PERP

_RATES: dict[instruments.Venue, tuple[float, int]] = {
    instruments.Venue.BINANCE: (2.0, 4),
    instruments.Venue.HYPERLIQUID: (2.0, 4),
    instruments.Venue.LIGHTER: (1.0, 2),
}
"""REST fallback pace ``(requests per second, burst)``; others 3/s."""
_DEFAULT_RATE = (3.0, 5)


def build_feeds(
    venues: Iterable[instruments.Venue],
    clock: clock_lib.Clock,
    *,
    client: httpx.AsyncClient | None = None,
    timeout_s: float = 10.0,
    connect: ws.ConnectFn | None = None,
) -> tuple[
    dict[
        tuple[instruments.Venue, instruments.MarketType],
        order_books.BookFeed,
    ],
    list[http.VenueHttp],
]:
    """Builds a feed per served venue and market type.

    Args:
        venues: Enabled venues; others are skipped.
        clock: UTC receipt clock.
        client: Optional shared HTTP client (tests inject respx-backed ones).
        timeout_s: HTTP timeout of owned clients.
        connect: WebSocket connector; ``None`` (or the candle default) uses
            one that accepts full book snapshots.

    Returns:
        Feeds by venue and market type, and the HTTP clients to close.
    """
    if connect is None or connect is ws.default_connect:
        connect = common.book_connect
    clients: list[http.VenueHttp] = []

    def rest(venue: instruments.Venue, url: str) -> http.VenueHttp:
        """Creates the paced REST client of one origin.

        Args:
            venue: Venue.
            url: REST origin.

        Returns:
            HTTP client.
        """
        rate, burst = _RATES.get(venue, _DEFAULT_RATE)
        made = http.VenueHttp(
            venue,
            url,
            client=client,
            timeout_s=timeout_s,
            rate_per_s=rate,
            burst=burst,
            name=f"{venue.value} order book",
        )
        clients.append(made)
        return made

    feeds: dict[
        tuple[instruments.Venue, instruments.MarketType],
        order_books.BookFeed,
    ] = {}
    for venue in dict.fromkeys(venues):
        if venue is instruments.Venue.BINANCE:
            feed: order_books.BookFeed = binance.BinanceBookFeed(
                rest(venue, binance.SPOT_REST_URL),
                rest(venue, binance.PERP_REST_URL),
                clock,
                connect,
            )
            feeds[(venue, _SPOT)] = feeds[(venue, _PERP)] = feed
        elif venue is instruments.Venue.BYBIT:
            feed = bybit.BybitBookFeed(
                rest(venue, bybit.REST_URL), clock, connect
            )
            feeds[(venue, _SPOT)] = feeds[(venue, _PERP)] = feed
        elif venue is instruments.Venue.OKX:
            feed = okx.OkxBookFeed(rest(venue, okx.REST_URL), clock, connect)
            feeds[(venue, _SPOT)] = feeds[(venue, _PERP)] = feed
        elif venue is instruments.Venue.BITGET:
            feed = bitget.BitgetBookFeed(
                rest(venue, bitget.REST_URL), clock, connect
            )
            feeds[(venue, _SPOT)] = feeds[(venue, _PERP)] = feed
        elif venue is instruments.Venue.COINBASE:
            feeds[(venue, _SPOT)] = coinbase.CoinbaseBookFeed(
                rest(venue, coinbase.REST_URL), clock, connect
            )
        elif venue is instruments.Venue.KRAKEN:
            feeds[(venue, _SPOT)] = kraken.KrakenBookFeed(
                rest(venue, kraken.REST_URL), clock, connect
            )
        elif venue is instruments.Venue.HYPERLIQUID:
            feeds[(venue, _PERP)] = hyperliquid.HyperliquidBookFeed(
                rest(venue, hyperliquid.REST_URL), clock, connect
            )
        elif venue is instruments.Venue.MEXC:
            feeds[(venue, _PERP)] = mexc.MexcBookFeed(
                rest(venue, mexc.REST_URL), clock, connect
            )
        elif venue is instruments.Venue.LIGHTER:
            feeds[(venue, _PERP)] = lighter.LighterBookFeed(
                rest(venue, lighter.REST_URL), clock, connect
            )
    return feeds, clients
