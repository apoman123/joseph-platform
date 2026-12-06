# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Kraken public spot market data over REST.

Written from Kraken's Spot REST documentation
(https://docs.kraken.com/api/docs/rest-api/get-tradable-asset-pairs):
pairs from ``GET /0/public/AssetPairs``, candles from
``GET /0/public/OHLC`` and tickers from ``GET /0/public/Ticker``.

Canonical ids use the pair's alternate name (``kraken:spot:XBTUSD``); its
``wsname`` (``XBT/USD``) is the display symbol and names the base and quote.
``OHLC`` serves only the newest 720 bars of each interval, so older
windows stay missing history. Kraken weekly bars open on Thursdays, off
the shared Monday grid, and are not offered. The ticker's ``o`` is today's
opening price, not a price 24 hours ago, so no 24-hour change is reported.
Live prices are explicit REST polling by the feed router.
"""

from __future__ import annotations

from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any

from joseph.domain import decimals
from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import timeframes
from joseph.market_data.adapters import base
from joseph.market_data.adapters import public_venue
from joseph.market_data.domain import capabilities

REST_URL = "https://api.kraken.com"
"""Public REST origin."""
DOCS_URL = "https://docs.kraken.com/api/docs/rest-api/get-ohlc-data"
"""Official API documentation."""

RETAINED_BARS = 720
"""Newest bars Kraken returns per interval."""
_INTERVALS = {
    timeframes.Timeframe.M1: 1,
    timeframes.Timeframe.M5: 5,
    timeframes.Timeframe.M15: 15,
    timeframes.Timeframe.M30: 30,
    timeframes.Timeframe.H1: 60,
    timeframes.Timeframe.H4: 240,
    timeframes.Timeframe.D1: 1440,
}
"""``interval`` minutes per timeframe on the shared UTC grid."""
_STATUS = {
    "online": instruments.InstrumentStatus.TRADING,
    "cancel_only": instruments.InstrumentStatus.HALTED,
    "post_only": instruments.InstrumentStatus.HALTED,
    "limit_only": instruments.InstrumentStatus.HALTED,
    "reduce_only": instruments.InstrumentStatus.HALTED,
    "delisted": instruments.InstrumentStatus.DELISTED,
}


def parse_pair(
    row: Mapping[str, Any], now_ms: int
) -> instruments.Instrument | None:
    """Converts one ``AssetPairs`` entry.

    Args:
        row: Pair entry.
        now_ms: Fetch time.

    Returns:
        Instrument, or ``None`` for a pair without a ``BASE/QUOTE`` wsname.
    """
    wsname = str(row.get("wsname") or "")
    if wsname.count("/") != 1:
        return None
    base_code, quote_code = wsname.split("/")
    base_coin = public_venue.canonical_coin(base_code)
    quote = public_venue.canonical_coin(quote_code)
    tick = base.opt_dec(row.get("tick_size")) or base.pow10(
        -int(row.get("pair_decimals", 2))
    )
    lot = base.pow10(-int(row.get("lot_decimals", 8)))
    return instruments.Instrument(
        key=instruments.InstrumentKey(
            instrument_id=instruments.InstrumentId(
                instruments.Venue.KRAKEN,
                instruments.MarketType.SPOT,
                str(row["altname"]),
            ),
            canonical_base=base_coin,
            quote=quote,
            settlement=quote,
        ),
        display_symbol=wsname,
        tick_size=tick,
        lot_size=lot,
        min_qty=base.opt_dec(row.get("ordermin")) or lot,
        min_notional=base.opt_dec(row.get("costmin")),
        contract_multiplier=decimals.ONE,
        linear=True,
        status=_STATUS.get(
            str(row.get("status", "online")),
            instruments.InstrumentStatus.UNKNOWN,
        ),
        asset_class=public_venue.asset_class(base_coin),
        source=KrakenAdapter.REST_SOURCE,
        as_of_ms=now_ms,
    )


def _single(result: Mapping[str, Any]) -> Any:
    """Returns the one pair entry of a per-pair result.

    Kraken keys results by its own pair name (``XXBTZUSD``), which may
    differ from the requested alternate name.

    Args:
        result: ``result`` object (``last`` is a cursor, not a pair).

    Returns:
        The pair's value.

    Raises:
        errors.MissingDataError: If the result names no pair.
    """
    for key, value in result.items():
        if key != "last":
            return value
    raise errors.MissingDataError("kraken returned no pair data")


class KrakenAdapter(public_venue.PublicVenueAdapter):
    """Kraken public spot market data (REST only).

    Attributes:
        VENUE: Venue served.
        REST_SOURCE: Provenance label of REST candles and snapshots.
        WS_SOURCE: Provenance label of streamed bars.
        SETTLE_MS: Live bars are polled, so a REST bar is final only
            ``public_venue.POLL_SETTLE_MS`` after it ends.
    """

    VENUE = instruments.Venue.KRAKEN
    REST_SOURCE = "kraken.rest"
    WS_SOURCE = "kraken.ws"
    SETTLE_MS = public_venue.POLL_SETTLE_MS

    def capabilities(self) -> capabilities.VenueCapabilities:
        """Returns what this adapter serves.

        Returns:
            Capabilities.
        """
        return capabilities.VenueCapabilities(
            venue=self.VENUE,
            display_name="Kraken",
            market_types=(instruments.MarketType.SPOT,),
            market_data=capabilities.MarketDataCapabilities(rest_history=True),
            timeframes=tuple(_INTERVALS),
            notes=(
                "Public spot data; no API key.",
                "Live prices are REST polling (labelled POLL); no exchange "
                "WebSocket is opened.",
                f"Only the newest {RETAINED_BARS} candles of each interval "
                "are available; older history is missing.",
                "Weekly bars open on Thursdays and are not offered.",
            ),
            docs_url=DOCS_URL,
            settle_ms=self.SETTLE_MS,
        )

    async def _result(
        self, path: str, params: dict[str, Any] | None = None
    ) -> Mapping[str, Any]:
        """Reads the ``result`` of a Kraken envelope.

        Args:
            path: Endpoint path.
            params: Query parameters.

        Returns:
            The ``result`` object.
        """
        payload = await self._http.get(path, params=params)
        problems = payload.get("error") or []
        public_venue.require_ok(not problems, "kraken", problems)
        result: Mapping[str, Any] = payload.get("result") or {}
        return result

    async def _load_instruments(
        self,
    ) -> tuple[list[instruments.Instrument], dict[str, Mapping[str, Any]]]:
        """Loads the tradable pairs.

        Returns:
            Instruments and empty metadata.
        """
        result = await self._result("/0/public/AssetPairs")
        now = self._clock.now_ms()
        rows = []
        for entry in result.values():
            parsed = parse_pair(entry, now)
            if parsed is not None:
                rows.append(parsed)
        return rows, {}

    async def fetch_candles(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        start_ms: int,
        end_ms: int,
        limit: int | None = None,
    ) -> list[market.Candle]:
        """Fetches the retained candles that fall in the range.

        One request serves every retained bar, so there is no paging.

        Args:
            instrument: Exact Kraken instrument.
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
        result = await self._result(
            "/0/public/OHLC",
            {
                "pair": instrument.venue_market_id,
                "interval": _INTERVALS[timeframe],
                "since": oldest // 1000 - 1,
            },
        )
        rows = [
            self._row(row, instrument, timeframe) for row in _single(result)
        ]
        return base.clip_range(rows, start_ms, end_ms, limit)

    def _row(
        self,
        row: Sequence[Any],
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
    ) -> market.Candle:
        """Converts ``[time, open, high, low, close, vwap, volume, count]``.

        Args:
            row: Candle row (time in seconds).
            instrument: Instrument.
            timeframe: Resolution.

        Returns:
            Display-grade candle with Kraken's trade count; the newest row
            is the open bar. The VWAP is not a turnover and is dropped.
        """
        return self.rest_candle(
            instrument,
            timeframe,
            int(row[0]) * 1000,
            (row[1], row[2], row[3], row[4], row[6]),
            trade_count=int(row[7]),
        )

    async def fetch_snapshot(
        self, instrument: instruments.InstrumentId
    ) -> market.MarketSnapshot:
        """Reads the ticker of one pair.

        Args:
            instrument: Exact Kraken instrument.

        Returns:
            Snapshot without a 24-hour change (see the module notes).
        """
        await self._require(instrument)
        result = await self._result(
            "/0/public/Ticker", {"pair": instrument.venue_market_id}
        )
        row = _single(result)
        return self.snapshot(
            instrument,
            last=_item(row, "c", 0),
            best_bid=_item(row, "b", 0),
            best_ask=_item(row, "a", 0),
            volume_24h_base=_item(row, "v", 1),
        )


def _item(row: Mapping[str, Any], name: str, index: int) -> object:
    """Returns item ``index`` of the ticker list ``name``, if present.

    Args:
        row: Ticker row.
        name: Field such as ``v`` (today's and 24-hour volume).
        index: Position in the list.

    Returns:
        The item, or ``None`` when the list is missing or shorter.
    """
    values = row.get(name)
    if isinstance(values, list) and index < len(values):
        return values[index]
    return None
