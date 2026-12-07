# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""OKX v5 public spot and USDT perpetual swap market data over REST.

Written from OKX's public v5 documentation
(https://www.okx.com/docs-v5/en/): instruments from
``GET /api/v5/public/instruments?instType=SPOT``, candles from
``GET /api/v5/market/candles`` (newest 1,440 bars) and
``GET /api/v5/market/history-candles`` (older bars), and the ticker from
``GET /api/v5/market/ticker``.

Canonical ids use the OKX ``instId``: ``okx:spot:BTC-USDT`` for spot pairs,
including the exchange's tokenized gold, and ``okx:perp:BTC-USDT-SWAP`` for
USDT-margined linear swaps (``instType=SWAP``), as the Rust Market streams
them. Swap sizes are converted from contracts to the base currency (times
``ctVal``), so quantities read like every other venue's; swap candles and
tickers count ``vol`` and ``vol24h`` in contracts, so their base volume is
``volCcy`` and ``volCcy24h``. Live prices are explicit REST polling by the
feed router; this adapter opens no WebSocket. Daily and longer bars use the
UTC-anchored ``utc`` bar sizes.
"""

from __future__ import annotations

import logging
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

_LOG = logging.getLogger(__name__)
REST_URL = "https://www.okx.com"
"""Public REST origin."""
DOCS_URL = "https://www.okx.com/docs-v5/en/"
"""Official API documentation."""

_RECENT_BARS = 1440
"""Newest bars ``market/candles`` serves; older ones need history-candles."""
_RECENT_PAGE = 300
"""Most rows one ``market/candles`` request returns."""
_HISTORY_PAGE = 100
"""Most rows one ``market/history-candles`` request returns."""
_BARS = {
    timeframes.Timeframe.M1: "1m",
    timeframes.Timeframe.M3: "3m",
    timeframes.Timeframe.M5: "5m",
    timeframes.Timeframe.M15: "15m",
    timeframes.Timeframe.M30: "30m",
    timeframes.Timeframe.H1: "1H",
    timeframes.Timeframe.H2: "2H",
    timeframes.Timeframe.H4: "4H",
    timeframes.Timeframe.H6: "6Hutc",
    timeframes.Timeframe.H12: "12Hutc",
    timeframes.Timeframe.D1: "1Dutc",
    timeframes.Timeframe.W1: "1Wutc",
    timeframes.Timeframe.MN1: "1Mutc",
}
"""``bar`` values per timeframe, all on the UTC grid."""
_STATUS = {
    "live": instruments.InstrumentStatus.TRADING,
    "suspend": instruments.InstrumentStatus.HALTED,
    "preopen": instruments.InstrumentStatus.PRE_LAUNCH,
    "test": instruments.InstrumentStatus.PRE_LAUNCH,
}


def is_swap(instrument: instruments.InstrumentId) -> bool:
    """Checks whether an OKX instrument is a perpetual swap.

    Args:
        instrument: Canonical id.

    Returns:
        True for ``okx:perp:…-SWAP``.
    """
    return instrument.market_type is instruments.MarketType.PERP


def parse_swap(
    row: Mapping[str, Any], now_ms: int
) -> instruments.Instrument | None:
    """Converts one ``public/instruments`` swap row.

    Args:
        row: Instrument row of ``instType=SWAP``.
        now_ms: Fetch time.

    Returns:
        A USDT-margined linear perpetual in base-currency sizes, or ``None``
        for other swaps (inverse, USDC-margined).
    """
    inst_id = str(row["instId"])
    if not inst_id.endswith("-USDT-SWAP") or row.get("ctType") != "linear":
        return None
    underlying = str(row.get("uly") or inst_id).split("-")[0]
    base_coin = public_venue.canonical_coin(
        str(row.get("ctValCcy") or underlying)
    )
    size = base.dec(row.get("ctVal") or "1") * base.dec(
        row.get("ctMult") or "1"
    )
    lot = base.dec(row.get("lotSz") or "1")
    settlement = str(row.get("settleCcy") or "USDT").upper()
    return instruments.Instrument(
        key=instruments.InstrumentKey(
            instrument_id=instruments.InstrumentId(
                instruments.Venue.OKX, instruments.MarketType.PERP, inst_id
            ),
            canonical_base=base_coin,
            quote="USDT",
            settlement=settlement,
        ),
        display_symbol=inst_id,
        tick_size=base.dec(row.get("tickSz") or "0.01"),
        lot_size=lot * size,
        min_qty=(base.opt_dec(row.get("minSz")) or lot) * size,
        contract_multiplier=decimals.ONE,
        linear=True,
        status=_STATUS.get(
            str(row.get("state")), instruments.InstrumentStatus.UNKNOWN
        ),
        asset_class=public_venue.asset_class(base_coin),
        source=OkxAdapter.REST_SOURCE,
        as_of_ms=now_ms,
        max_leverage=base.opt_dec(row.get("lever")),
    )


def parse_instrument(
    row: Mapping[str, Any], now_ms: int
) -> instruments.Instrument:
    """Converts one ``public/instruments`` spot row.

    Args:
        row: Instrument row.
        now_ms: Fetch time.

    Returns:
        Instrument.
    """
    inst_id = str(row["instId"])
    base_coin = public_venue.canonical_coin(str(row["baseCcy"]))
    quote = str(row["quoteCcy"]).upper()
    lot = base.dec(row.get("lotSz") or "1")
    return instruments.Instrument(
        key=instruments.InstrumentKey(
            instrument_id=instruments.InstrumentId(
                instruments.Venue.OKX, instruments.MarketType.SPOT, inst_id
            ),
            canonical_base=base_coin,
            quote=quote,
            settlement=quote,
        ),
        display_symbol=inst_id,
        tick_size=base.dec(row.get("tickSz") or "0.01"),
        lot_size=lot,
        min_qty=base.opt_dec(row.get("minSz")) or lot,
        contract_multiplier=decimals.ONE,
        linear=True,
        status=_STATUS.get(
            str(row.get("state")), instruments.InstrumentStatus.UNKNOWN
        ),
        asset_class=public_venue.asset_class(base_coin),
        source=OkxAdapter.REST_SOURCE,
        as_of_ms=now_ms,
    )


class OkxAdapter(public_venue.PublicVenueAdapter):
    """OKX public spot and USDT swap market data (REST only).

    Attributes:
        VENUE: Venue served.
        REST_SOURCE: Provenance label of REST candles and snapshots.
        WS_SOURCE: Provenance label of streamed bars.
    """

    VENUE = instruments.Venue.OKX
    REST_SOURCE = "okx.rest"
    WS_SOURCE = "okx.ws"
    _swaps: tuple[instruments.Instrument, ...] = ()

    def capabilities(self) -> capabilities.VenueCapabilities:
        """Returns what this adapter serves.

        Returns:
            Capabilities.
        """
        return capabilities.VenueCapabilities(
            venue=self.VENUE,
            display_name="OKX",
            market_types=(
                instruments.MarketType.SPOT,
                instruments.MarketType.PERP,
            ),
            market_data=capabilities.MarketDataCapabilities(rest_history=True),
            timeframes=tuple(_BARS),
            notes=(
                "Public v5 spot and USDT perpetual swap data; no API key.",
                "Swap sizes are in the base currency (contracts times ctVal).",
                "Live prices are REST polling (labelled POLL); no exchange "
                "WebSocket is opened.",
            ),
            docs_url=DOCS_URL,
        )

    async def _data(self, path: str, params: dict[str, Any]) -> list[Any]:
        """Reads the ``data`` array of a v5 envelope.

        Args:
            path: Endpoint path.
            params: Query parameters.

        Returns:
            The ``data`` array.
        """
        payload = await self._http.get(path, params=params)
        public_venue.require_ok(
            str(payload.get("code")) == "0", "okx", payload.get("msg")
        )
        data: list[Any] = payload.get("data") or []
        return data

    async def _load_instruments(
        self,
    ) -> tuple[list[instruments.Instrument], dict[str, Mapping[str, Any]]]:
        """Loads the spot pairs, then the USDT perpetual swaps.

        A failed swap listing keeps the previous swaps and never fails the
        spot pairs.

        Returns:
            Instruments and empty metadata.
        """
        rows = await self._data(
            "/api/v5/public/instruments", {"instType": "SPOT"}
        )
        now = self._clock.now_ms()
        try:
            swaps = await self._data(
                "/api/v5/public/instruments", {"instType": "SWAP"}
            )
        except errors.JosephError as err:
            _LOG.warning("okx swap listing failed: %s", err)
        else:
            self._swaps = tuple(
                parsed
                for parsed in (parse_swap(row, now) for row in swaps)
                if parsed is not None
            )
        return [*(parse_instrument(row, now) for row in rows), *self._swaps], {}

    async def fetch_candles(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        start_ms: int,
        end_ms: int,
        limit: int | None = None,
    ) -> list[market.Candle]:
        """Fetches candles, paging backwards with ``after``.

        Args:
            instrument: Exact OKX instrument.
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
        recent_floor = timeframe.shift(
            timeframe.floor(self._clock.now_ms()), -(_RECENT_BARS - 1)
        )
        rows: list[market.Candle] = []
        # ``after`` returns bars that start strictly before it.
        cursor = end_ms
        for _ in range(public_venue.MAX_HISTORY_PAGES):
            if cursor <= oldest:
                break
            recent = cursor > recent_floor
            data = await self._data(
                "/api/v5/market/candles"
                if recent
                else "/api/v5/market/history-candles",
                {
                    "instId": instrument.venue_market_id,
                    "bar": _BARS[timeframe],
                    "after": cursor,
                    "limit": _RECENT_PAGE if recent else _HISTORY_PAGE,
                },
            )
            page = [self._row(row, instrument, timeframe) for row in data]
            page = [c for c in page if c.start_ms < cursor]
            if not page:
                break
            rows.extend(page)
            cursor = min(c.start_ms for c in page)
        return base.clip_range(rows, start_ms, end_ms, limit)

    def _row(
        self,
        row: Sequence[Any],
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
    ) -> market.Candle:
        """Converts ``[ts, o, h, l, c, vol, volCcy, volCcyQuote, confirm]``.

        Args:
            row: Candle row (spot ``vol`` is in the base currency; a swap's
                ``vol`` counts contracts and ``volCcy`` the base currency).
            instrument: Instrument.
            timeframe: Resolution.

        Returns:
            Display-grade candle.
        """
        confirm = str(row[8]) == "1" if len(row) > 8 else None
        volume = row[6] if is_swap(instrument) else row[5]
        return self.rest_candle(
            instrument,
            timeframe,
            int(row[0]),
            (row[1], row[2], row[3], row[4], volume),
            quote_turnover=row[7] if len(row) > 7 else None,
            is_final=confirm,
        )

    async def fetch_snapshot(
        self, instrument: instruments.InstrumentId
    ) -> market.MarketSnapshot:
        """Reads the ticker of one instrument.

        Args:
            instrument: Exact OKX instrument.

        Returns:
            Snapshot.

        Raises:
            errors.MissingDataError: If OKX returns no ticker.
        """
        await self._require(instrument)
        data = await self._data(
            "/api/v5/market/ticker", {"instId": instrument.venue_market_id}
        )
        if not data:
            raise errors.MissingDataError(f"okx has no ticker {instrument}")
        row = data[0]
        last = base.opt_dec(row.get("last"))
        # A swap's vol24h counts contracts and volCcy24h the base currency.
        swap = is_swap(instrument)
        return self.snapshot(
            instrument,
            last=last,
            best_bid=row.get("bidPx"),
            best_ask=row.get("askPx"),
            volume_24h_base=row.get("volCcy24h") if swap else row.get("vol24h"),
            turnover_24h_quote=None if swap else row.get("volCcy24h"),
            change_24h_pct=public_venue.change_pct(
                last, base.opt_dec(row.get("open24h"))
            ),
        )
