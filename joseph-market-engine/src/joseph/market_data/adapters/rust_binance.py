# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Calls the Rust candle feed from the Binance market-data adapter."""

from __future__ import annotations

import contextlib
import json
from collections.abc import AsyncGenerator
from collections.abc import Mapping

from joseph.domain import clock as clock_lib
from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import quality
from joseph.domain import sessions
from joseph.domain import timeframes
from joseph.market_data.adapters import http
from joseph.market_data.adapters import rust_helper
from joseph.market_data.adapters import ws
from joseph.market_data.domain import codec
from joseph.market_data.domain import health

_MAX_BATCH = 5_000
_DEFAULT_WINDOW = 10_000
_REST = "binance.rest"
_WS = "binance.ws"
_TIMEFRAMES = frozenset(
    tf
    for tf in timeframes.MINUTE_AND_ABOVE
    if tf not in (timeframes.Timeframe.M10, timeframes.Timeframe.M45)
)


def supports(
    instrument: instruments.InstrumentId, timeframe: timeframes.Timeframe
) -> bool:
    """Checks whether the Rust service handles this candle series.

    Args:
        instrument: Canonical instrument identifier.
        timeframe: UTC candle interval.

    Returns:
        True for a Binance BTCUSDT native UTC candle interval supported
        by both the relay and the selected product.
    """
    return (
        instrument.venue is instruments.Venue.BINANCE
        and instrument.market_type
        in (instruments.MarketType.PERP, instruments.MarketType.SPOT)
        and instrument.venue_market_id == "BTCUSDT"
        and timeframe in _TIMEFRAMES
        and (
            instrument.market_type is instruments.MarketType.SPOT
            or timeframe is not timeframes.Timeframe.H8
        )
    )


class RustBinanceCandles:
    """Fetches and subscribes to the selected Binance series over Joseph v1."""

    def __init__(
        self,
        client: http.VenueHttp,
        clock: clock_lib.Clock,
        connect: ws.ConnectFn,
    ) -> None:
        """Stores the Rust HTTP client and constructs its WebSocket URL.

        Args:
            client: Owned HTTP client targeting the configured Rust service.
            clock: Receipt clock, in UTC milliseconds.
            connect: Connector for the Joseph market WebSocket.

        Raises:
            ValueError: If the client does not target an HTTP(S) origin.
        """
        url = rust_helper.origin(client)
        self._http = client
        self._clock = clock
        self._connect = connect
        self._ws_url = url._replace(
            scheme="wss" if url.scheme == "https" else "ws",
            path="/v1/stream/market",
        ).geturl()

    async def fetch_candles(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        start_ms: int,
        end_ms: int,
        limit: int | None = None,
    ) -> list[market.Candle]:
        """Reads raw K-lines through the Rust service's bounded v1 endpoint.

        Args:
            instrument: Supported Binance instrument identifier.
            timeframe: Supported UTC timeframe.
            start_ms: Inclusive UTC epoch milliseconds.
            end_ms: Exclusive UTC epoch milliseconds.
            limit: Optional maximum number of newest bars. When omitted,
                up to the first 10,000 time slots are read.

        Returns:
            Ascending candles with their original timestamps and provenance.

        Raises:
            errors.UnsupportedError: If the Rust service lacks the series.
            errors.VenueUnavailableError: If the service fails or sends
                mismatched, invalid, or non-live data.
            errors.RateLimitedError: If the service is rate limited.
        """
        if not supports(instrument, timeframe):
            raise errors.UnsupportedError(
                "series outside the Rust Binance feed"
            )
        if end_ms <= start_ms or (limit is not None and limit <= 0):
            return []
        start = sessions.CONTINUOUS.ceil(timeframe, start_ms)
        if limit is None:
            end_ms = min(end_ms, timeframe.shift(start, _DEFAULT_WINDOW))
        else:
            start = max(
                start, timeframe.shift(timeframe.floor(end_ms - 1), 1 - limit)
            )
        candles: list[market.Candle] = []
        while start < end_ms:
            end = min(end_ms, timeframe.shift(start, _MAX_BATCH))
            payload = await self._http.get(
                "/v1/candles",
                {
                    "instrument_id": str(instrument),
                    "tf": timeframe.value,
                    "from_ms": start,
                    "to_ms": end,
                    "limit": _MAX_BATCH,
                },
            )
            for row in _candle_rows(payload, instrument, timeframe):
                try:
                    candle = _decode(row, instrument, timeframe, (_REST,))
                except ValueError as err:
                    raise errors.VenueUnavailableError(
                        "invalid live Rust Binance candle"
                    ) from err
                if not start <= candle.start_ms < end or (
                    candles and candle.start_ms <= candles[-1].start_ms
                ):
                    raise errors.VenueUnavailableError(
                        "Rust Binance candles are out of range or order"
                    )
                candles.append(candle)
            start = end
        return candles

    async def stream_candles(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        tracker: health.FeedHealthTracker | None,
    ) -> AsyncGenerator[market.Candle, None]:
        """Relays native v1 candles and reuses Joseph's reconnect guard.

        Args:
            instrument: Supported Binance instrument identifier.
            timeframe: Supported UTC timeframe.
            tracker: Optional health accumulator for the local subscription.

        Yields:
            Confirmed, provisional and repaired bars in update order.

        Raises:
            errors.UnsupportedError: If the Rust service lacks the series.
            errors.VenueUnavailableError: If the stream cannot recover.
        """
        if not supports(instrument, timeframe):
            raise errors.UnsupportedError(
                "series outside the Rust Binance feed"
            )
        expected = f"candles:{instrument}:{timeframe.value}:NATIVE_WS"
        channel = {
            "channel": "candles",
            "instrument_id": str(instrument),
            "timeframe": timeframe.value,
            "feed_mode": "NATIVE_WS",
        }

        def parse(raw: str | bytes, now_ms: int) -> list[market.Candle]:
            """Decodes a single v1 envelope and updates the recovery tracker.

            Args:
                raw: JSON text or UTF-8 bytes received from the Rust service.
                now_ms: Local receipt time in UTC milliseconds.

            Returns:
                A candle update, or an empty list for control messages.

            Raises:
                OSError: If a fresh subscription and snapshot are needed:
                    the service asked for one or sent another channel.
                ValueError: If the frame is not a v1 event or its candle is
                    malformed, synthetic or mismatched; the stream skips it.
            """
            event = json.loads(raw)
            if not isinstance(event, dict) or event.get("schema_version") != 1:
                raise ValueError("invalid Rust Binance event envelope")
            kind = event.get("type")
            if kind == "snapshot_required":
                raise OSError("Rust Binance snapshot required")
            if kind == "error":
                # The service keeps the connection open after an error
                # frame, so the frame is an error, not a reconnect.
                if tracker is not None:
                    tracker.record_error(now_ms, _stream_error(event))
                return []
            if kind != "candle.updated":
                return []
            if event.get("channel") != expected:
                raise OSError(
                    "Rust Binance returned a different candle channel"
                )
            return [
                _decode(
                    event.get("payload"), instrument, timeframe, (_WS, _REST)
                )
            ]

        async def backfill(start: int, end: int) -> list[market.Candle]:
            """Reads the UTC half-open interval after a relay connection drops.

            Args:
                start: Inclusive epoch milliseconds.
                end: Exclusive epoch milliseconds.

            Returns:
                Ascending candles from the original Rust feed.

            Raises:
                errors.VenueUnavailableError: If history cannot be fetched.
            """
            return await self.fetch_candles(instrument, timeframe, start, end)

        spec = ws.WsCandleSpec(
            url=self._ws_url,
            subscribe=(
                json.dumps({"action": "subscribe", "channels": [channel]}),
            ),
            parse=parse,
            timeframe=timeframe,
            venue_marks_final=True,
        )
        updates = ws.stream_with_recovery(
            spec,
            backfill=backfill,
            clock=self._clock,
            connect=self._connect,
            tracker=tracker,
        )
        async with contextlib.aclosing(updates):
            async for candle in updates:
                yield candle

    async def close(self) -> None:
        """Releases the helper's HTTP resources.

        Returns:
            None.
        """
        await self._http.close()


def _candle_rows(
    payload: object,
    instrument: instruments.InstrumentId,
    timeframe: timeframes.Timeframe,
) -> list[object]:
    """Validates the v1 history batch header and extracts its candle rows.

    Args:
        payload: Decoded JSON response.
        instrument: Requested supported Binance instrument.
        timeframe: Requested supported interval.

    Returns:
        Candle payloads in provider order.

    Raises:
        errors.VenueUnavailableError: If the batch is malformed or its
            identity, price basis, or provenance differs from the request.
    """
    if (
        not isinstance(payload, dict)
        or payload.get("schema_version") != 1
        or payload.get("instrument_id") != str(instrument)
        or payload.get("timeframe") != timeframe.value
        or payload.get("feed_state") != quality.FeedState.LIVE.value
        or payload.get("source") != _REST
        or payload.get("price_adjustment") != market.PriceAdjustment.RAW.value
        or not isinstance(rows := payload.get("candles"), list)
    ):
        raise errors.VenueUnavailableError(
            "invalid live Rust Binance candle batch"
        )
    return rows


def _decode(
    payload: object,
    instrument: instruments.InstrumentId,
    timeframe: timeframes.Timeframe,
    sources: tuple[str, ...],
) -> market.Candle:
    """Validates one wire observation before decoding it as a domain candle.

    Args:
        payload: Decoded JSON candle candidate.
        instrument: Expected canonical instrument.
        timeframe: Expected UTC interval.
        sources: Allowed source labels for this transport.

    Returns:
        A live candle with explicit finality and intact source metadata.

    Raises:
        ValueError: On malformed, synthetic, or mismatched data.
    """
    if (
        not isinstance(payload, Mapping)
        or payload.get("instrument_id") != str(instrument)
        or payload.get("timeframe") != timeframe.value
        or payload.get("source") not in sources
        or payload.get("feed_state") != quality.FeedState.LIVE.value
        or not isinstance(payload.get("is_final"), bool)
    ):
        raise ValueError("invalid live Rust Binance candle")
    try:
        return codec.candle_from_contract(payload)
    except (ValueError, TypeError) as err:
        raise ValueError("invalid Rust Binance candle fields") from err


def _stream_error(event: Mapping[str, object]) -> str:
    """Summarizes a v1 ``error`` frame for the feed health tracker.

    Args:
        event: Decoded ``error`` envelope.

    Returns:
        The error code when the payload carries one.
    """
    payload = event.get("payload")
    code = payload.get("code") if isinstance(payload, Mapping) else None
    return f"Rust Binance stream error: {code or 'unknown'}"
