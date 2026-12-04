# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Hyperliquid perpetuals market-data adapter.

REST: ``POST https://api.hyperliquid.xyz/info`` with ``metaAndAssetCtxs``,
``candleSnapshot`` and ``l2Book``. WebSocket: ``wss://api.hyperliquid.xyz/ws``
``candle`` and ``trades`` subscriptions. Candle frames do not flag closed
bars, so each closed bar is confirmed over REST at rollover.

Price precision follows Hyperliquid's rule (``TICK_RULES_URL``, verified
2026-11-24): at most 5 significant figures and ``6 - szDecimals`` decimals,
and integer prices are always allowed, so the tick is never coarser than 1.
``tick_size`` is derived from the current mark price and refreshed with the
instrument cache. Weekly candles are epoch-aligned (Thursday) and 6h candles
do not exist, so neither is used natively. Verified live 2026-11-22: the
``1M`` interval is a 30-day bucket counted from the epoch (bars start e.g.
2026-10-04 and 2026-11-03), not a calendar month, so it is never relabelled
``1M``. The engine aggregates ``6h`` (from 2h), Monday-aligned ``1w`` and
calendar ``1M`` (from 1d) instead (``app.derived_bars``; verified live
2026-11-23 that 24 native 1h bars fold to the native 1d bar exactly).

Trades (verified live 2026-11-22): ``side`` is the aggressor ("B" buy, "A"
sell; 193/193 trades printed through the matching side of the BBO) and
``users`` is ``[buyer, seller]``. ``tid`` is a hash, unique but not
monotonic, so trades are keyed by ``time`` and ``tid``. Subscribing replays
the latest 30 trades, which proves continuity after a short reconnect when
the replay overlaps the last trade seen. There is no public time-range trade
history (``recentTrades`` returns 10 trades), so longer outages are gaps.

Builder-deployed (HIP-3) dexes are listed with ``perpDexs`` and served from
``metaAndAssetCtxs`` with the ``dex`` parameter. Their coins trade as
``{dex}:{COIN}`` (``xyz:TSLA``) and map to the Joseph id
``hyperliquid:perp:{dex}/{COIN}``; main-dex coins never contain ``/`` and
keep ``hyperliquid:perp:{COIN}``. Every venue request (candles, books,
funding, WebSocket subscriptions) uses the native name. ``perpCategories``
(verified live 2026-12-05: ``stocks``, ``indices``, ``commodities``, ``fx``,
``rates``, ``preipo``, ``crypto``) sets the asset class; other categories
stay unknown. A failing builder dex never hides the main dex.
"""

from __future__ import annotations

import asyncio
import contextlib
import decimal
import json
import logging
import math
import re
from collections.abc import AsyncIterator
from collections.abc import Mapping
from collections.abc import Sequence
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
from joseph.market_data.adapters import ws
from joseph.market_data.domain import books
from joseph.market_data.domain import capabilities
from joseph.market_data.domain import health

REST_URL = "https://api.hyperliquid.xyz"
WS_URL = "wss://api.hyperliquid.xyz/ws"
TICK_RULES_URL = (
    "https://hyperliquid.gitbook.io/hyperliquid-docs/for-developers/api/"
    "tick-and-lot-size"
)
_KLINE_TF = tuple(
    tf
    for tf in timeframes.MINUTE_AND_ABOVE
    if tf
    not in (
        timeframes.Timeframe.H6,
        timeframes.Timeframe.M10,
        timeframes.Timeframe.M45,
        timeframes.Timeframe.H8,
        timeframes.Timeframe.W1,
        timeframes.Timeframe.MN1,
    )
)
_TF = (*timeframes.SECONDS, *_KLINE_TF)
_SIDES = {"B": market.AggressorSide.BUY, "A": market.AggressorSide.SELL}
_MAX_DECIMALS = 6
"""Perp prices carry at most ``_MAX_DECIMALS - szDecimals`` decimals."""
_CTX_TTL_MS = 2_000
"""Milliseconds a ``metaAndAssetCtxs`` payload is reused across lookups."""
_HOUR_MS = 3_600_000
"""Funding is paid every hour on the hour."""
_LOG = logging.getLogger(__name__)
MAIN_DEX = ""
"""``dex`` value of the first (main) perp dex."""
_DEX_COIN = re.compile(r"^([a-z0-9]{1,16}):([A-Za-z0-9]{1,32})$")
"""Native HIP-3 coin name ``{dex}:{COIN}`` that a Joseph id can carry."""
_USDC_TOKEN = 0
"""Spot token index of USDC, the main dex collateral."""
_CATEGORY_CLASSES = {
    "stock": instruments.AssetClass.EQUITY,
    "stocks": instruments.AssetClass.EQUITY,
    "preipo": instruments.AssetClass.EQUITY,
    "indices": instruments.AssetClass.RWA,
    "commodities": instruments.AssetClass.RWA,
    "fx": instruments.AssetClass.RWA,
    "rates": instruments.AssetClass.RWA,
    "crypto": instruments.AssetClass.CRYPTO,
}
"""Asset class of each lowercased ``perpCategories`` category."""


def native_coin(market_id: str) -> str:
    """Returns the venue's coin name for a Joseph venue market id.

    Args:
        market_id: ``BTC`` or ``{dex}/{COIN}`` such as ``xyz/TSLA``.

    Returns:
        ``BTC`` or ``{dex}:{COIN}`` such as ``xyz:TSLA``.
    """
    return market_id.replace("/", ":", 1)


def venue_market_id(coin: str) -> str:
    """Returns the Joseph venue market id of a native coin name.

    Args:
        coin: ``BTC`` or ``{dex}:{COIN}`` such as ``xyz:TSLA``.

    Returns:
        ``BTC`` or ``{dex}/{COIN}`` such as ``xyz/TSLA``.
    """
    return coin.replace(":", "/", 1)


def dex_of(market_id: str) -> str:
    """Returns the perp dex of a Joseph venue market id.

    Args:
        market_id: ``BTC`` or ``{dex}/{COIN}``.

    Returns:
        The builder dex name, or ``MAIN_DEX`` for a main-dex coin.
    """
    dex, separator, _ = market_id.partition("/")
    return dex if separator else MAIN_DEX


def category_class(category: str | None) -> instruments.AssetClass:
    """Maps a ``perpCategories`` category to an asset class.

    Args:
        category: Venue category such as ``stocks``, or ``None``.

    Returns:
        The class; ``UNKNOWN`` for a missing or unrecognized category.
    """
    if category is None:
        return instruments.AssetClass.UNKNOWN
    return _CATEGORY_CLASSES.get(
        category.lower(), instruments.AssetClass.UNKNOWN
    )


def parse_perp_dexs(payload: Any) -> list[str]:
    """Lists the builder dexes of a ``perpDexs`` reply.

    Args:
        payload: ``[null, {"name": "xyz", ...}, ...]``; ``null`` stands for
            the main dex.

    Returns:
        Builder dex names in venue order, skipping malformed entries and
        names an instrument id cannot carry.
    """
    if not isinstance(payload, list):
        return []
    names = [str(row.get("name")) for row in payload if isinstance(row, dict)]
    return [name for name in names if _DEX_COIN.match(f"{name}:X")]


def parse_categories(payload: Any) -> dict[str, str]:
    """Reads a ``perpCategories`` reply.

    Args:
        payload: ``[["xyz:TSLA", "stocks"], ...]``.

    Returns:
        Category keyed by native coin name; malformed pairs are skipped.
    """
    if not isinstance(payload, list):
        return {}
    pairs = [row for row in payload if isinstance(row, list) and len(row) == 2]
    return {str(coin): str(category) for coin, category in pairs}


def parse_token_names(payload: Any) -> dict[int, str]:
    """Reads spot token names from a ``spotMeta`` reply.

    Args:
        payload: ``{"tokens": [{"name": "USDC", "index": 0, ...}], ...}``.

    Returns:
        Token name keyed by spot token index.
    """
    tokens = payload.get("tokens") if isinstance(payload, dict) else None
    if not isinstance(tokens, list):
        return {}
    rows = [
        row
        for row in tokens
        if isinstance(row, dict)
        and isinstance(row.get("index"), int)
        and "name" in row
    ]
    return {int(row["index"]): str(row["name"]) for row in rows}


def _dex_coin(dex: str, name: str) -> str:
    """Returns the native coin name of a universe entry.

    Args:
        dex: Perp dex (``MAIN_DEX`` for the main dex).
        name: Universe ``name``; builder dexes already prefix it.

    Returns:
        ``name`` on the main dex, ``{dex}:{COIN}`` on a builder dex.
    """
    if dex == MAIN_DEX or name.startswith(f"{dex}:"):
        return name
    return f"{dex}:{name}"


def _collateral(reply: Any) -> int:
    """Returns the collateral token index of a ``metaAndAssetCtxs`` reply.

    Args:
        reply: ``[meta, ctxs]`` payload.

    Returns:
        ``meta.collateralToken``, or the USDC index when it is absent.
    """
    meta = reply[0] if isinstance(reply, list) and reply else None
    token = meta.get("collateralToken") if isinstance(meta, dict) else None
    return token if isinstance(token, int) else _USDC_TOKEN


def tick_size(
    mark: decimal.Decimal | None, sz_decimals: int
) -> decimal.Decimal:
    """Derives the price increment from Hyperliquid's precision rule.

    The tick is the coarser of the fifth significant figure of ``mark``
    and the ``6 - sz_decimals`` decimal limit, but never coarser than 1:
    integer prices are always valid, so a mark of 100,000 or more has a
    tick of 1 (``123456`` is a valid price, ``12345.6`` is not).

    Args:
        mark: Current mark price (``None`` or non-positive falls back to the
            decimal limit).
        sz_decimals: Size decimals of the asset.

    Returns:
        Tick size.
    """
    floor_tick = base.pow10(-(_MAX_DECIMALS - sz_decimals))
    if mark is None or mark <= decimals.ZERO:
        return floor_tick
    magnitude = math.floor(math.log10(float(mark)))
    sig_tick = base.pow10(min(max(magnitude - 4, -_MAX_DECIMALS), 0))
    return max(sig_tick, floor_tick)


def parse_universe(
    meta: Mapping[str, Any],
    ctxs: Sequence[Mapping[str, Any]],
    now_ms: int,
    *,
    dex: str = MAIN_DEX,
    categories: Mapping[str, str] | None = None,
    settlement: str = "USDC",
) -> tuple[list[instruments.Instrument], dict[str, Mapping[str, Any]]]:
    """Converts ``metaAndAssetCtxs`` to instruments.

    Main-dex coins are crypto. Builder-dex coins take the class of their
    ``perpCategories`` category (``UNKNOWN`` without one), and coins whose
    ``{dex}:{COIN}`` name an instrument id cannot carry are skipped.

    Args:
        meta: Universe metadata.
        ctxs: Asset contexts aligned with the universe.
        now_ms: Fetch time, epoch milliseconds.
        dex: Perp dex of the universe (``MAIN_DEX`` for the main dex).
        categories: ``perpCategories`` category keyed by native coin.
        settlement: Name of the dex's collateral token.

    Returns:
        Instruments and native metadata (``szDecimals``) keyed by venue
        market id.
    """
    rows: list[instruments.Instrument] = []
    meta_by_coin: dict[str, Mapping[str, Any]] = {}
    for asset, ctx in zip(meta["universe"], ctxs, strict=False):
        coin = _dex_coin(dex, str(asset["name"]))
        if dex == MAIN_DEX:
            canonical_base = coin
            asset_class = instruments.AssetClass.CRYPTO
        elif (match := _DEX_COIN.match(coin)) is not None:
            canonical_base = match.group(2)
            asset_class = category_class((categories or {}).get(coin))
        else:
            continue
        market_id = venue_market_id(coin)
        sz = int(asset["szDecimals"])
        mark = base.opt_dec(ctx.get("markPx"))
        lot = base.pow10(-sz)
        rows.append(
            instruments.Instrument(
                key=instruments.InstrumentKey(
                    instrument_id=instruments.InstrumentId(
                        instruments.Venue.HYPERLIQUID,
                        instruments.MarketType.PERP,
                        market_id,
                    ),
                    canonical_base=canonical_base,
                    quote="USD",
                    settlement=settlement,
                ),
                display_symbol=f"{coin}-PERP",
                tick_size=tick_size(mark, sz),
                lot_size=lot,
                min_qty=lot,
                # Hyperliquid rejects orders worth less than 10 USDC.
                min_notional=decimal.Decimal(10),
                contract_multiplier=decimals.ONE,
                linear=True,
                status=(
                    instruments.InstrumentStatus.DELISTED
                    if asset.get("isDelisted")
                    else instruments.InstrumentStatus.TRADING
                ),
                asset_class=asset_class,
                source="hyperliquid.rest",
                as_of_ms=now_ms,
                funding_interval_hours=1.0,
                max_leverage=base.opt_dec(asset.get("maxLeverage")),
            )
        )
        meta_by_coin[market_id] = {"szDecimals": sz}
    return rows, meta_by_coin


def parse_candle(
    row: Mapping[str, Any],
    instrument_id: instruments.InstrumentId,
    timeframe: timeframes.Timeframe,
    now_ms: int,
    source: str,
) -> market.Candle:
    """Converts a Hyperliquid candle object.

    Args:
        row: ``{t, T, o, c, h, l, v, n, ...}`` (``t`` is the bar start in
            epoch milliseconds).
        instrument_id: Instrument.
        timeframe: Resolution.
        now_ms: Receipt time, epoch milliseconds.
        source: Provenance label; one ending in ``.ws`` marks a WebSocket
            row.

    Returns:
        Candle (final once its end has passed for REST rows; never final for
        WebSocket rows, which are confirmed over REST).
    """
    return base.make_candle(
        instrument_id=instrument_id,
        timeframe=timeframe,
        start_ms=int(row["t"]),
        open_=base.dec(row["o"]),
        high=base.dec(row["h"]),
        low=base.dec(row["l"]),
        close=base.dec(row["c"]),
        base_volume=base.dec(row["v"]),
        trade_count=int(row.get("n", 0)),
        now_ms=now_ms,
        source=source,
        is_final=False if source.endswith(".ws") else None,
    )


def _frame_object(raw: str | bytes) -> Mapping[str, Any]:
    """Decodes a WebSocket frame, which is always a JSON object.

    Args:
        raw: Frame payload.

    Returns:
        The decoded object.

    Raises:
        ValueError: If the frame is not JSON.
        TypeError: If the frame decodes to anything but an object.
    """
    message = json.loads(raw)
    if not isinstance(message, dict):
        raise TypeError(f"frame is a JSON {type(message).__name__}")
    return message


def parse_candle_frame(
    raw: str | bytes,
    instrument_id: instruments.InstrumentId,
    timeframe: timeframes.Timeframe,
    now_ms: int,
) -> list[market.Candle]:
    """Parses a ``candle`` channel frame.

    Args:
        raw: Frame payload.
        instrument_id: Instrument (coin).
        timeframe: Subscribed interval.
        now_ms: Receipt time, epoch milliseconds.

    Returns:
        Never-final candles of this coin and interval (empty for acks,
        pongs and other subscriptions).

    Raises:
        ValueError: If the frame is not JSON.
        TypeError: If the frame is not a JSON object.
        KeyError: If a candle row lacks a field.
    """
    message = _frame_object(raw)
    if message.get("channel") != "candle":
        return []
    data = message.get("data")
    rows = data if isinstance(data, list) else [data]
    return [
        parse_candle(r, instrument_id, timeframe, now_ms, "hyperliquid.ws")
        for r in rows
        if isinstance(r, dict)
        and r.get("s") == native_coin(instrument_id.venue_market_id)
        and r.get("i") == timeframe.value
    ]


def parse_trades_frame(
    raw: str | bytes, instrument_id: instruments.InstrumentId, now_ms: int
) -> list[market.Trade]:
    """Parses a ``trades`` channel frame.

    Args:
        raw: Frame payload.
        instrument_id: Instrument (coin).
        now_ms: Receipt time, epoch milliseconds.

    Returns:
        Trades ascending by time (empty for acks, pongs and other coins);
        ids are ``{time}-{tid}`` because ``tid`` is a hash.

    Raises:
        ValueError: If the frame is not JSON.
        TypeError: If the frame is not a JSON object or its ``data`` is not
            a list of objects.
        KeyError: If a trade row lacks a field.
    """
    message = _frame_object(raw)
    if message.get("channel") != "trades":
        return []
    rows = message["data"]
    if not isinstance(rows, list) or not all(isinstance(r, dict) for r in rows):
        raise TypeError("trades data is not a list of objects")
    coin = native_coin(instrument_id.venue_market_id)
    trades = [
        market.Trade(
            instrument_id=instrument_id,
            trade_id=f"{int(row['time'])}-{row['tid']}",
            venue_event_ts_ms=int(row["time"]),
            received_at_ms=now_ms,
            price=base.dec(row["px"]),
            base_quantity=base.dec(row["sz"]),
            aggressor_side=_SIDES.get(
                str(row["side"]), market.AggressorSide.UNKNOWN
            ),
            is_aggregated=False,
        )
        for row in rows
        if row.get("coin") == coin
    ]
    return sorted(trades, key=lambda t: t.venue_event_ts_ms)


class HyperliquidAdapter(base.BaseVenueAdapter):
    """``MarketDataPort`` for Hyperliquid perpetuals.

    Attributes:
        VENUE: ``hyperliquid``.
    """

    VENUE = instruments.Venue.HYPERLIQUID

    def __init__(
        self,
        http_client: http.VenueHttp,
        clock: clock_lib.Clock,
        connect: ws.ConnectFn = ws.default_connect,
        verified_at_ms: int | None = None,
    ) -> None:
        """Initializes the adapter.

        Args:
            http_client: HTTP client for ``REST_URL``.
            clock: Time source.
            connect: WebSocket connector.
            verified_at_ms: When capabilities were last verified live.
        """
        super().__init__(http_client, clock)
        self._connect = connect
        self._verified_at_ms = verified_at_ms
        self._ctx_cache: dict[str, tuple[int, Any]] = {}

    def capabilities(self) -> capabilities.VenueCapabilities:
        """Returns verified capabilities.

        Returns:
            Capabilities.
        """
        return capabilities.VenueCapabilities(
            venue=self.VENUE,
            display_name="Hyperliquid",
            market_types=(instruments.MarketType.PERP,),
            market_data=capabilities.MarketDataCapabilities(
                rest_history=True,
                native_ws_candles=True,
                native_ws_trades=True,
                book_snapshot=True,
                open_interest=True,
                funding=True,
            ),
            timeframes=_TF,
            trade_built_timeframes=timeframes.SECONDS,
            notes=(
                "HIP-3 builder dex perps are listed as "
                "hyperliquid:perp:{dex}/{COIN} (venue name {dex}:{COIN}); "
                "their asset class comes from perpCategories, else UNKNOWN.",
                "No last-trade price in asset contexts; `last` is null.",
                "The venue's weekly candles start Thursday and it has no "
                "6h, so neither is used natively.",
                "The venue's 1M interval is 30-day epoch buckets, not "
                "calendar months, so it is never relabelled as 1M.",
                "Tick size is derived from the 5-significant-figure rule; "
                "integer prices are always valid, so it is at most 1.",
                "Seconds bars are built from the live trade stream only (no "
                "public trade history; the S3 archive is requester-pays and "
                "needs AWS credentials); outages are recorded as gaps unless "
                "the 30-trade replay on resubscribe overlaps.",
                "Klines publish no taker buy volume (taker_volume is false); "
                "seconds bars built from trades do carry it.",
            ),
            docs_url=(
                "https://hyperliquid.gitbook.io/hyperliquid-docs/"
                "for-developers/api"
            ),
            verified_at_ms=self._verified_at_ms,
        )

    async def _contexts(self, dex: str = MAIN_DEX) -> Any:
        """Fetches a dex's ``metaAndAssetCtxs``, reused for ``_CTX_TTL_MS``.

        Args:
            dex: Perp dex (``MAIN_DEX`` sends no ``dex`` parameter).

        Returns:
            ``[meta, ctxs]`` payload.
        """
        now = self._clock.now_ms()
        cached = self._ctx_cache.get(dex)
        if cached and now - cached[0] < _CTX_TTL_MS:
            return cached[1]
        body = {"type": "metaAndAssetCtxs"}
        if dex != MAIN_DEX:
            body["dex"] = dex
        payload = await self._http.post("/info", body)
        self._ctx_cache[dex] = (now, payload)
        return payload

    async def _optional_info(self, kind: str) -> Any:
        """Fetches an ``info`` request whose failure only degrades metadata.

        Args:
            kind: Request ``type`` such as ``perpCategories``.

        Returns:
            The payload, or ``None`` if the venue failed.
        """
        try:
            return await self._http.post("/info", {"type": kind})
        except errors.JosephError as err:
            _LOG.warning("hyperliquid %s failed: %s", kind, err)
            return None

    def _known_rows(
        self, dex: str
    ) -> tuple[list[instruments.Instrument], dict[str, Mapping[str, Any]]]:
        """Returns the instruments of a dex from the previous load.

        Args:
            dex: Builder dex.

        Returns:
            Instruments and their native metadata keyed by venue market id.
        """
        rows = [
            row
            for market_id, row in self._instruments.items()
            if dex_of(market_id) == dex
        ]
        meta = {
            row.instrument_id.venue_market_id: self._meta.get(
                row.instrument_id.venue_market_id, {}
            )
            for row in rows
        }
        return rows, meta

    async def _load_builder_dexes(
        self, now_ms: int
    ) -> tuple[list[instruments.Instrument], dict[str, Mapping[str, Any]]]:
        """Loads the perps of every HIP-3 builder dex.

        A dex whose request fails keeps the instruments of the previous
        load, so a builder dex outage never hides the main dex or empties a
        listing that was already served.

        Args:
            now_ms: Fetch time, epoch milliseconds.

        Returns:
            Instruments and their ``szDecimals`` keyed by venue market id.
        """
        listed = await self._optional_info("perpDexs")
        dexes = (
            parse_perp_dexs(listed)
            if listed is not None
            else sorted({dex_of(m) for m in self._instruments} - {MAIN_DEX})
        )
        if not dexes:
            return [], {}
        replies = await asyncio.gather(
            *(self._dex_contexts(dex) for dex in dexes)
        )
        loaded = {
            dex: reply
            for dex, reply in zip(dexes, replies, strict=True)
            if reply is not None
        }
        categories = parse_categories(
            await self._optional_info("perpCategories") if loaded else None
        )
        tokens = {_USDC_TOKEN: "USDC"}
        if any(_collateral(reply) != _USDC_TOKEN for reply in loaded.values()):
            spot = await self._optional_info("spotMeta")
            tokens = parse_token_names(spot) | tokens
        rows: list[instruments.Instrument] = []
        meta_by_id: dict[str, Mapping[str, Any]] = {}
        for dex in dexes:
            dex_rows, dex_meta = self._known_rows(dex)
            reply = loaded.get(dex)
            try:
                if reply is not None:
                    dex_rows, dex_meta = parse_universe(
                        reply[0],
                        reply[1],
                        now_ms,
                        dex=dex,
                        categories=categories,
                        settlement=tokens.get(_collateral(reply), "UNKNOWN"),
                    )
            except (LookupError, TypeError, ValueError, ArithmeticError) as err:
                _LOG.warning("hyperliquid dex %s is malformed: %r", dex, err)
            rows.extend(dex_rows)
            meta_by_id.update(dex_meta)
        return rows, meta_by_id

    async def _dex_contexts(self, dex: str) -> Any:
        """Fetches a builder dex's contexts, logging a venue failure.

        Args:
            dex: Builder dex.

        Returns:
            ``[meta, ctxs]`` payload, or ``None`` if the venue failed.
        """
        try:
            return await self._contexts(dex)
        except errors.JosephError as err:
            _LOG.warning("hyperliquid dex %s failed: %s", dex, err)
            return None

    async def _load_instruments(
        self,
    ) -> tuple[list[instruments.Instrument], dict[str, Mapping[str, Any]]]:
        """Loads the main dex and every HIP-3 builder dex.

        Returns:
            Instruments and their ``szDecimals`` keyed by venue market id.
        """
        meta, ctxs = await self._contexts()
        now = self._clock.now_ms()
        rows, meta_by_id = parse_universe(meta, ctxs, now)
        dex_rows, dex_meta = await self._load_builder_dexes(now)
        rows.extend(dex_rows)
        meta_by_id.update(dex_meta)
        return rows, meta_by_id

    async def _ctx_for(self, market_id: str) -> Mapping[str, Any]:
        """Returns the asset context of a coin from its dex's contexts.

        Args:
            market_id: Venue market id (``BTC`` or ``xyz/TSLA``).

        Returns:
            Asset context.

        Raises:
            errors.NotFoundError: If the coin is not in its dex's universe.
        """
        dex = dex_of(market_id)
        coin = native_coin(market_id)
        meta, ctxs = await self._contexts(dex)
        for asset, ctx in zip(meta["universe"], ctxs, strict=False):
            if _dex_coin(dex, str(asset["name"])) == coin:
                found: Mapping[str, Any] = ctx
                return found
        raise errors.NotFoundError(f"unknown hyperliquid coin {coin}")

    async def fetch_candles(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        start_ms: int,
        end_ms: int,
        limit: int | None = None,
    ) -> list[market.Candle]:
        """Fetches candles in one request (Hyperliquid caps it at 5000 bars).

        Args:
            instrument: Instrument.
            timeframe: Resolution.
            start_ms: Inclusive start, epoch milliseconds.
            end_ms: Exclusive end, epoch milliseconds.
            limit: Optional maximum bars (newest kept).

        Returns:
            Ascending candles.

        Raises:
            errors.UnsupportedError: For a resolution Hyperliquid does not
                serve natively, and for seconds bars (built from the live
                stream only).
        """
        self._require_timeframe(timeframe)
        if timeframe.is_seconds:
            return await self._fetch_trade_candles(
                instrument, timeframe, start_ms, end_ms, limit
            )
        await self._require(instrument)
        start = timeframe.floor(start_ms)
        if limit is not None:
            start = base.newest_window_start(timeframe, start_ms, end_ms, limit)
        payload = await self._http.post(
            "/info",
            {
                "type": "candleSnapshot",
                "req": {
                    "coin": native_coin(instrument.venue_market_id),
                    "interval": timeframe.value,
                    "startTime": start,
                    # ``endTime`` is inclusive.
                    "endTime": end_ms - 1,
                },
            },
        )
        now = self._clock.now_ms()
        rows = [
            parse_candle(r, instrument, timeframe, now, "hyperliquid.rest")
            for r in payload
        ]
        return base.clip_range(rows, start_ms, end_ms, limit)

    def _snapshot(
        self,
        instrument: instruments.InstrumentId,
        ctx: Mapping[str, Any],
        book: market.OrderBook | None,
        now_ms: int,
    ) -> market.MarketSnapshot:
        """Assembles a snapshot from an asset context.

        Args:
            instrument: Instrument.
            ctx: Asset context.
            book: Optional book for best bid/ask.
            now_ms: Receipt time, epoch milliseconds.

        Returns:
            Snapshot: no last price, change against ``prevDayPx``, and the
            predicted hourly funding due at the next full hour.
        """
        mark = base.dec(ctx["markPx"])
        prev = base.opt_dec(ctx.get("prevDayPx"))
        change = (
            (mark - prev) / prev * decimals.HUNDRED
            if prev is not None and prev > decimals.ZERO
            else None
        )
        oi_base = base.dec(ctx["openInterest"])
        next_hour = (now_ms // _HOUR_MS + 1) * _HOUR_MS
        return market.MarketSnapshot(
            instrument_id=instrument,
            feed_state=quality.FeedState.LIVE,
            source="hyperliquid.rest",
            as_of_ms=now_ms,
            mark=mark,
            index=base.opt_dec(ctx.get("oraclePx")),
            best_bid=book.best_bid if book else None,
            best_ask=book.best_ask if book else None,
            turnover_24h_quote=base.opt_dec(ctx.get("dayNtlVlm")),
            volume_24h_base=base.opt_dec(ctx.get("dayBaseVlm")),
            change_24h_pct=change,
            funding=market.Funding(
                instrument_id=instrument,
                rate=base.dec(ctx["funding"]),
                interval_hours=1.0,
                kind=market.FundingKind.PREDICTED,
                effective_time_ms=next_hour,
                next_funding_ms=next_hour,
                source="hyperliquid.rest",
                as_of_ms=now_ms,
            ),
            open_interest=market.OpenInterest(
                instrument_id=instrument,
                base_quantity=oi_base,
                notional_usd=oi_base * mark,
                mark_price=mark,
                source="hyperliquid.rest",
                as_of_ms=now_ms,
            ),
        )

    async def fetch_snapshot(
        self, instrument: instruments.InstrumentId
    ) -> market.MarketSnapshot:
        """Fetches context plus the top of book.

        Args:
            instrument: Instrument.

        Returns:
            Snapshot.

        Raises:
            errors.NotFoundError: If the coin is not in the universe.
        """
        await self._require(instrument)
        ctx, book = await asyncio.gather(
            self._ctx_for(instrument.venue_market_id),
            self.fetch_order_book(instrument, 1),
        )
        return self._snapshot(instrument, ctx, book, self._clock.now_ms())

    async def fetch_snapshots(self) -> list[market.MarketSnapshot]:
        """Builds snapshots for the whole universe, one request per dex.

        Returns:
            Snapshots without best bid/ask, skipping delisted coins, coins
            without a mark price and builder dexes that cannot be reached.
        """
        await self.list_instruments()
        meta, ctxs = await self._contexts()
        builder_dexes = sorted(
            {dex_of(market_id) for market_id in self._instruments} - {MAIN_DEX}
        )
        replies = await asyncio.gather(
            *(self._dex_contexts(dex) for dex in builder_dexes)
        )
        now = self._clock.now_ms()
        rows = []
        universes = [(MAIN_DEX, meta, ctxs)] + [
            (dex, reply[0], reply[1])
            for dex, reply in zip(builder_dexes, replies, strict=True)
            if reply is not None
        ]
        for dex, dex_meta, dex_ctxs in universes:
            for asset, ctx in zip(dex_meta["universe"], dex_ctxs, strict=False):
                market_id = venue_market_id(_dex_coin(dex, str(asset["name"])))
                if (
                    asset.get("isDelisted")
                    or not ctx.get("markPx")
                    or (dex != MAIN_DEX and market_id not in self._instruments)
                ):
                    continue
                rows.append(
                    self._snapshot(
                        self.instrument_id(market_id), ctx, None, now
                    )
                )
        return rows

    async def fetch_order_book(
        self, instrument: instruments.InstrumentId, depth: int
    ) -> market.OrderBook:
        """Fetches the L2 book (Hyperliquid returns up to 20 levels).

        Args:
            instrument: Instrument.
            depth: Levels per side (at most 20 are available).

        Returns:
            Order book.
        """
        await self._require(instrument)
        payload = await self._http.post(
            "/info",
            {"type": "l2Book", "coin": native_coin(instrument.venue_market_id)},
        )
        now = self._clock.now_ms()
        bids, asks = payload["levels"]
        return books.snapshot_book(
            instrument,
            [
                (base.dec(lvl["px"]), base.dec(lvl["sz"]))
                for lvl in bids[:depth]
            ],
            [
                (base.dec(lvl["px"]), base.dec(lvl["sz"]))
                for lvl in asks[:depth]
            ],
            ts_ms=int(payload.get("time", now)),
            received_ms=now,
            source="hyperliquid.rest",
        )

    async def fetch_open_interest(
        self, instrument: instruments.InstrumentId
    ) -> market.OpenInterest:
        """Returns open interest from the asset context.

        Args:
            instrument: Instrument.

        Returns:
            Open interest.

        Raises:
            errors.NotFoundError: If the coin is not in the universe.
            errors.MissingDataError: If the snapshot carries no open
                interest (a guard: ``_snapshot`` always sets it).
        """
        await self._require(instrument)
        snapshot = self._snapshot(
            instrument,
            await self._ctx_for(instrument.venue_market_id),
            None,
            self._clock.now_ms(),
        )
        if snapshot.open_interest is None:  # pragma: no cover
            raise errors.MissingDataError("open interest unavailable")
        return snapshot.open_interest

    async def fetch_funding(
        self, instrument: instruments.InstrumentId
    ) -> market.Funding:
        """Returns the predicted hourly funding.

        Args:
            instrument: Instrument.

        Returns:
            Funding.

        Raises:
            errors.NotFoundError: If the coin is not in the universe.
            errors.MissingDataError: If the snapshot carries no funding (a
                guard: ``_snapshot`` always sets it).
        """
        await self._require(instrument)
        snapshot = self._snapshot(
            instrument,
            await self._ctx_for(instrument.venue_market_id),
            None,
            self._clock.now_ms(),
        )
        if snapshot.funding is None:  # pragma: no cover
            raise errors.MissingDataError("funding unavailable")
        return snapshot.funding

    def _trade_spec(
        self, instrument: instruments.InstrumentId
    ) -> ws.WsTradeSpec:
        """Describes the ``trades`` subscription.

        Args:
            instrument: Instrument.

        Returns:
            Trade stream spec.
        """

        def parse(raw: str | bytes, now_ms: int) -> list[market.Trade]:
            """Parses one frame.

            Args:
                raw: Frame payload.
                now_ms: Receipt time, epoch milliseconds.

            Returns:
                Trades.
            """
            return parse_trades_frame(raw, instrument, now_ms)

        return ws.WsTradeSpec(
            url=WS_URL,
            subscribe=(
                json.dumps(
                    {
                        "method": "subscribe",
                        "subscription": {
                            "type": "trades",
                            "coin": native_coin(instrument.venue_market_id),
                        },
                    }
                ),
            ),
            parse=parse,
            ping_message=json.dumps({"method": "ping"}),
            ping_interval_s=5.0,
            idle_timeout_s=30.0,
            replays_recent=True,
        )

    async def stream_candles(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        tracker: health.FeedHealthTracker | None = None,
    ) -> AsyncIterator[market.Candle]:
        """Streams candles with REST confirmation of closed bars.

        Args:
            instrument: Instrument.
            timeframe: Resolution.
            tracker: Optional health tracker.

        Yields:
            Candle updates.
        """
        self._require_timeframe(timeframe)
        if timeframe.is_seconds:
            bars = self._stream_trade_candles(instrument, timeframe, tracker)
            async with contextlib.aclosing(bars):
                async for bar in bars:
                    yield bar
            return
        await self._require(instrument)
        coin = native_coin(instrument.venue_market_id)

        def parse(raw: str | bytes, now_ms: int) -> list[market.Candle]:
            """Parses one frame.

            Args:
                raw: Frame payload.
                now_ms: Receipt time, epoch milliseconds.

            Returns:
                Candles of this coin and interval (none for other frames);
                a malformed frame raises, and the stream records and skips
                it.
            """
            return parse_candle_frame(raw, instrument, timeframe, now_ms)

        async def backfill(start: int, end: int) -> list[market.Candle]:
            """Fetches missed or closing bars over REST.

            Args:
                start: Inclusive start, epoch milliseconds.
                end: Exclusive end, epoch milliseconds.

            Returns:
                Candles.
            """
            return await self.fetch_candles(instrument, timeframe, start, end)

        spec = ws.WsCandleSpec(
            url=WS_URL,
            subscribe=(
                json.dumps(
                    {
                        "method": "subscribe",
                        "subscription": {
                            "type": "candle",
                            "coin": coin,
                            "interval": timeframe.value,
                        },
                    }
                ),
            ),
            parse=parse,
            timeframe=timeframe,
            venue_marks_final=False,
            # Hyperliquid closes a connection that sent nothing for 60 s.
            ping_message=json.dumps({"method": "ping"}),
            ping_interval_s=30.0,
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
