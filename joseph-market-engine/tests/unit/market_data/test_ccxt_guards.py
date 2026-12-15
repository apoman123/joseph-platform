# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Error mapping and capability gates of the free CCXT adapter."""

from __future__ import annotations

import decimal
from typing import Any

import pytest
from ccxt import pro  # type: ignore[import-untyped]  # CCXT has no marker.

from joseph.domain import clock
from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import timeframes
from joseph.market_data.adapters import ccxt

MARKET: dict[str, Any] = {
    "id": "BTCUSDT",
    "symbol": "BTC/USDT:USDT",
    "base": "BTC",
    "quote": "USDT",
    "settle": "USDT",
    "swap": True,
    "linear": True,
    "active": True,
    "precision": {"price": 0.1, "amount": 0.001},
    "contractSize": 1,
}
"""One linear perpetual market as CCXT reports it."""


class FakeExchange:
    """Minimal CCXT exchange with one perpetual and an injectable fault.

    Attributes:
        id: Exchange name.
        has: Supported unified methods.
        markets: Unified markets keyed by symbol.
        timeframes: Native OHLCV resolutions.
        error: Exception the next request raises.
        ticker_reply: Bulk ticker reply.
        open_interest_reply: Open interest reply.
        funding_reply: Funding rate reply.
    """

    def __init__(self) -> None:
        """Initializes the fixture without a fault."""
        self.id = "binanceusdm"
        self.has: dict[str, bool] = {
            "fetchOHLCV": True,
            "fetchOrderBook": True,
            "fetchOpenInterest": False,
            "fetchFundingRate": False,
            "fetchTickers": False,
        }
        self.markets: dict[str, dict[str, Any]] = {
            MARKET["symbol"]: dict(MARKET)
        }
        self.timeframes: dict[str, str] = {"1m": "1m"}
        self.error: Exception | None = None
        self.ticker_reply: dict[str, dict[str, Any]] = {}
        self.open_interest_reply: dict[str, Any] = {}
        self.funding_reply: dict[str, Any] = {}

    async def load_markets(self) -> dict[str, Any]:
        """Returns the market mapping without network access.

        Returns:
            Unified CCXT markets.
        """
        return self.markets

    async def _guard(self) -> None:
        """Raises the configured fault, if any."""
        if self.error is not None:
            raise self.error

    async def fetch_ticker(self, symbol: str) -> dict[str, Any]:
        """Returns the fault or a current ticker.

        Args:
            symbol: Unified CCXT symbol.

        Returns:
            Ticker fields and timestamp.
        """
        await self._guard()
        return {"timestamp": 120_000, "last": 110, "bid": 109, "ask": 111}

    async def fetch_tickers(
        self, symbols: list[str]
    ) -> dict[str, dict[str, Any]]:
        """Returns the fault or the configured bulk tickers.

        Args:
            symbols: Requested unified symbols.

        Returns:
            Tickers keyed by symbol.
        """
        await self._guard()
        return self.ticker_reply

    async def fetch_open_interest(self, symbol: str) -> dict[str, Any]:
        """Returns the fault or the configured open interest.

        Args:
            symbol: Unified CCXT symbol.

        Returns:
            Open interest fields.
        """
        await self._guard()
        return self.open_interest_reply

    async def fetch_funding_rate(self, symbol: str) -> dict[str, Any]:
        """Returns the fault or the configured funding rate.

        Args:
            symbol: Unified CCXT symbol.

        Returns:
            Funding rate fields.
        """
        await self._guard()
        return self.funding_reply


def _adapter(venue: instruments.Venue, exchange: FakeExchange) -> Any:
    """Builds a CCXT adapter over the fake exchange.

    Args:
        venue: Canonical exchange venue.
        exchange: Injected fake client.

    Returns:
        The adapter under test.
    """
    return ccxt.CcxtAdapter(venue, clock.ManualClock(120_000), exchange)


PERP = instruments.InstrumentId.parse("binance:perp:BTCUSDT")
"""The fixture's canonical perpetual."""


def test_venues_without_a_ccxt_mapping_are_refused() -> None:
    """A venue the exchange map lacks fails at construction."""
    with pytest.raises(ValueError, match="CCXT does not support"):
        ccxt.CcxtAdapter(instruments.Venue.NASDAQ, clock.ManualClock(0))


async def test_request_faults_map_to_engine_errors() -> None:
    """CCXT rate limits and failures map to the engine's error types."""
    exchange = FakeExchange()
    adapter = _adapter(instruments.Venue.BINANCE, exchange)
    exchange.error = pro.RateLimitExceeded("binanceusdm", "slow down")
    with pytest.raises(errors.RateLimitedError):
        await adapter.fetch_snapshot(PERP)
    exchange.error = pro.BaseError("boom")
    with pytest.raises(errors.VenueUnavailableError):
        await adapter.fetch_snapshot(PERP)


async def test_unknown_markets_and_venues_are_not_found() -> None:
    """Foreign venues, spot types and absent symbols are not found."""
    exchange = FakeExchange()
    adapter = _adapter(instruments.Venue.BINANCE, exchange)
    foreign = instruments.InstrumentId.parse("bitget:perp:BTCUSDT")
    spot = instruments.InstrumentId.parse("binance:spot:BTCUSDT")
    absent = instruments.InstrumentId.parse("binance:perp:NOPE")
    for instrument in (foreign, spot, absent):
        with pytest.raises(errors.NotFoundError):
            await adapter.fetch_snapshot(instrument)


async def test_bulk_tickers_need_support_and_known_symbols() -> None:
    """Bulk tickers require the method and keep only known symbols."""
    exchange = FakeExchange()
    adapter = _adapter(instruments.Venue.BINANCE, exchange)
    with pytest.raises(errors.UnsupportedError):
        await adapter.fetch_snapshots()
    exchange.has["fetchTickers"] = True
    exchange.ticker_reply = {
        "BTC/USDT:USDT": {"timestamp": 120_000, "last": 110},
        "ETH/USDT:USDT": {"timestamp": 120_000, "last": 5},
    }
    snapshots = await adapter.fetch_snapshots()
    assert [snap.instrument_id for snap in snapshots] == [PERP]
    assert snapshots[0].last == decimal.Decimal(110)


async def test_open_interest_requires_method_and_full_data() -> None:
    """Bulk open interest needs the method and both quantity and notional."""
    exchange = FakeExchange()
    adapter = _adapter(instruments.Venue.BINANCE, exchange)
    with pytest.raises(errors.UnsupportedError):
        await adapter.fetch_open_interest(PERP)
    exchange.has["fetchOpenInterest"] = True
    with pytest.raises(errors.UnsupportedError):
        await adapter.fetch_open_interest(PERP)
    exchange.open_interest_reply = {
        "openInterestAmount": 100,
        "timestamp": 120_000,
    }
    with pytest.raises(errors.UnsupportedError):
        await adapter.fetch_open_interest(PERP)
    exchange.open_interest_reply = {
        "openInterestAmount": 100,
        "openInterestValue": 11000,
        "timestamp": 120_000,
    }
    observation = await adapter.fetch_open_interest(PERP)
    assert observation.base_quantity == decimal.Decimal(100)
    assert observation.notional_usd == decimal.Decimal(11000)


async def test_funding_requires_rate_and_hourly_interval() -> None:
    """Funding needs the method, a rate and an hourly interval."""
    exchange = FakeExchange()
    adapter = _adapter(instruments.Venue.BINANCE, exchange)
    with pytest.raises(errors.UnsupportedError):
        await adapter.fetch_funding(PERP)
    exchange.has["fetchFundingRate"] = True
    with pytest.raises(errors.UnsupportedError):
        await adapter.fetch_funding(PERP)
    exchange.funding_reply = {
        "fundingRate": 0.0001,
        "interval": "1d",
        "nextFundingTimestamp": 180_000,
    }
    with pytest.raises(errors.UnsupportedError):
        await adapter.fetch_funding(PERP)
    exchange.funding_reply = {
        "fundingRate": 0.0001,
        "interval": "8h",
        "nextFundingTimestamp": 180_000,
    }
    funding = await adapter.fetch_funding(PERP)
    assert funding.rate == decimal.Decimal("0.0001")
    assert funding.interval_hours == 8.0
    assert funding.kind is market.FundingKind.PREDICTED


async def test_trade_history_is_never_served() -> None:
    """Trade ranges fail because CCXT cannot prove coverage."""
    adapter = _adapter(instruments.Venue.BINANCE, FakeExchange())
    with pytest.raises(errors.UnsupportedError):
        await adapter.fetch_trades(PERP, 0, 60_000)


def _market_with_info(info: dict[str, Any], **fields: Any) -> dict[str, Any]:
    """Builds a listed perpetual market carrying exchange metadata.

    Args:
        info: Untouched exchange metadata.
        **fields: Market field overrides.

    Returns:
        A unified market dictionary.
    """
    item = dict(MARKET)
    item.update(fields)
    item["info"] = info
    return item


async def test_asset_classes_come_from_exchange_metadata() -> None:
    """Exchange metadata labels RWA, equity, unknown and crypto classes."""
    cases: list[
        tuple[instruments.Venue, dict[str, Any], instruments.AssetClass]
    ] = [
        (
            instruments.Venue.BITGET,
            _market_with_info({"isRwa": "YES"}),
            instruments.AssetClass.RWA,
        ),
        (
            instruments.Venue.BITGET,
            _market_with_info({}, base="XAU", id="XAUUSDT"),
            instruments.AssetClass.RWA,
        ),
        (
            instruments.Venue.BITGET,
            _market_with_info({}, base="TSLA", id="TSLAUSDT"),
            instruments.AssetClass.EQUITY,
        ),
        (
            instruments.Venue.BITGET,
            _market_with_info({"hip3": True}),
            instruments.AssetClass.UNKNOWN,
        ),
        (
            instruments.Venue.MEXC,
            _market_with_info(
                {"conceptPlate": ["mc-trade-zone-Stock"]}, id="AAPLUSDT"
            ),
            instruments.AssetClass.EQUITY,
        ),
        (
            instruments.Venue.BINANCE,
            _market_with_info({"underlyingType": "COIN"}),
            instruments.AssetClass.CRYPTO,
        ),
    ]
    for venue, item, expected in cases:
        exchange = FakeExchange()
        exchange.markets = {str(item["symbol"]): item}
        listed = await _adapter(venue, exchange).list_instruments()
        assert listed[0].asset_class is expected, item["info"]


async def test_candles_need_a_supported_timeframe() -> None:
    """A resolution the fake lacks is unsupported."""
    exchange = FakeExchange()
    adapter = _adapter(instruments.Venue.BINANCE, exchange)
    with pytest.raises(errors.UnsupportedError):
        await adapter.fetch_candles(PERP, timeframes.Timeframe.H4, 0, 60_000)
