# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for recovery of the Rust Binance candle stream."""

from __future__ import annotations

import contextlib
import functools
import json
from collections.abc import AsyncIterator
from collections.abc import Sequence

import httpx
import pytest

from joseph.domain import clock as clock_lib
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import timeframes
from joseph.market_data.adapters import http
from joseph.market_data.adapters import rust_binance
from joseph.market_data.adapters import ws
from joseph.market_data.domain import health

_ID = instruments.InstrumentId.parse("binance:perp:BTCUSDT")
_TF = timeframes.Timeframe.M5
_T0 = 1_795_276_800_000
_T1 = _T0 + 300_000
_CHANNEL = "candles:binance:perp:BTCUSDT:5m:NATIVE_WS"


def _payload(start: int, **fields: object) -> dict[str, object]:
    """Builds a live v1 candle as the Rust service sends it.

    Args:
        start: Bar start, epoch milliseconds.
        **fields: Replacement fields.

    Returns:
        The candle payload.
    """
    payload: dict[str, object] = {
        "instrument_id": str(_ID),
        "timeframe": _TF.value,
        "start_ms": start,
        "end_ms": start + 300_000,
        "open": "59910.3",
        "high": "59959.6",
        "low": "59825.7",
        "close": "59855.1",
        "base_volume": "478.777",
        "is_final": True,
        "revision": 0,
        "source": "binance.ws",
        "feed_state": "LIVE",
        "received_at_ms": start + 300_001,
    }
    payload.update(fields)
    return payload


def _event(
    kind: str, payload: object = None, channel: str | None = _CHANNEL
) -> str:
    """Builds a v1 stream envelope.

    Args:
        kind: Event type.
        payload: Event payload.
        channel: Channel key, or None for control events.

    Returns:
        The frame text.
    """
    return json.dumps(
        {
            "schema_version": 1,
            "type": kind,
            "channel": channel,
            "payload": payload,
        }
    )


class _Connection:
    """Scripted connection that disconnects after its last frame.

    Attributes:
        frames: Frames left to deliver.
        sent: Every message sent, in order.
    """

    def __init__(self, frames: Sequence[str]) -> None:
        """Initializes the connection.

        Args:
            frames: Frames to deliver.
        """
        self.frames = list(frames)
        self.sent: list[str] = []

    async def send(self, message: str) -> None:
        """Records a sent message.

        Args:
            message: Message text.
        """
        self.sent.append(message)

    async def recv(self) -> str:
        """Returns the next frame.

        Returns:
            The frame text.

        Raises:
            OSError: No frame is left.
        """
        if not self.frames:
            raise OSError("disconnected")
        return self.frames.pop(0)


class _Connector:
    """Opens one scripted connection per attempt.

    Attributes:
        scripts: Frame lists left, one per connection.
        connections: Every connection opened, in order.
    """

    def __init__(self, scripts: Sequence[Sequence[str]]) -> None:
        """Initializes the connector.

        Args:
            scripts: One frame list per connection attempt.
        """
        self.scripts = list(scripts)
        self.connections: list[_Connection] = []

    @contextlib.asynccontextmanager
    async def __call__(self, url: str) -> AsyncIterator[_Connection]:
        """Opens the next scripted connection.

        Args:
            url: Stream URL; it must be the helper's market stream.

        Yields:
            The connection.

        Raises:
            OSError: No script is left.
        """
        assert url == "ws://127.0.0.1:8040/v1/stream/market"
        if not self.scripts:
            raise OSError("no more scripts")
        connection = _Connection(self.scripts.pop(0))
        self.connections.append(connection)
        yield connection


async def _no_sleep(delay_s: float) -> None:
    """Skips a reconnect backoff.

    Args:
        delay_s: Requested delay (ignored).
    """
    del delay_s


async def _stream(
    monkeypatch: pytest.MonkeyPatch,
    scripts: Sequence[Sequence[str]],
    count: int,
) -> tuple[list[market.Candle], health.FeedHealthTracker, _Connector, int]:
    """Collects candles from a scripted Rust candle stream.

    Args:
        monkeypatch: Replaces the reconnect backoff.
        scripts: One frame list per connection.
        count: Candles to collect before stopping.

    Returns:
        The candles, the health tracker, the connector and the number of
        history requests made for backfill.
    """
    history: list[httpx.Request] = []

    def answer(request: httpx.Request) -> httpx.Response:
        """Answers a history request with a valid empty batch.

        Args:
            request: History request.

        Returns:
            The batch.
        """
        history.append(request)
        return httpx.Response(
            200,
            json={
                "schema_version": 1,
                "instrument_id": str(_ID),
                "timeframe": _TF.value,
                "feed_state": "LIVE",
                "source": "binance.rest",
                "price_adjustment": "RAW",
                "candles": [],
            },
        )

    monkeypatch.setattr(
        ws,
        "stream_with_recovery",
        functools.partial(ws.stream_with_recovery, sleep=_no_sleep),
    )
    connector = _Connector(scripts)
    tracker = health.FeedHealthTracker(instruments.Venue.BINANCE)
    feed = rust_binance.RustBinanceCandles(
        http.VenueHttp(
            instruments.Venue.BINANCE,
            "http://127.0.0.1:8040",
            client=httpx.AsyncClient(transport=httpx.MockTransport(answer)),
        ),
        clock_lib.ManualClock(_T1 + 300_001),
        connector,
    )
    candles: list[market.Candle] = []
    updates = feed.stream_candles(_ID, _TF, tracker)
    async with contextlib.aclosing(updates):
        async for candle in updates:
            candles.append(candle)
            if len(candles) >= count:
                break
    return candles, tracker, connector, len(history)


async def test_malformed_frames_are_skipped_and_recorded(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Bad frames neither end the stream nor force a reconnect."""
    candles, tracker, connector, _ = await _stream(
        monkeypatch,
        [
            [
                "{not json",
                json.dumps({"schema_version": 2, "type": "candle.updated"}),
                _event("candle.updated", _payload(_T0, feed_state="DEMO")),
                _event("candle.updated", _payload(_T0, source="mock.ws")),
                _event("candle.updated", _payload(_T0, open="abc")),
                _event("candle.updated", "not a candle"),
                _event("candle.updated", _payload(_T0)),
            ]
        ],
        1,
    )
    assert [candle.start_ms for candle in candles] == [_T0]
    assert len(connector.connections) == 1
    assert tracker.reconnects == 0
    assert (tracker.last_error or "").startswith("unparseable frame")


async def test_error_frame_is_an_error_not_a_reconnect(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """An error frame records the error and keeps the connection."""
    candles, tracker, connector, history = await _stream(
        monkeypatch,
        [
            [
                _event(
                    "error",
                    {"code": "VENUE_UNAVAILABLE", "message": "upstream"},
                    None,
                ),
                _event("candle.updated", _payload(_T0)),
            ]
        ],
        1,
    )
    assert [candle.start_ms for candle in candles] == [_T0]
    assert len(connector.connections) == 1
    assert tracker.reconnects == 0
    assert tracker.last_error == "Rust Binance stream error: VENUE_UNAVAILABLE"
    assert history == 0


async def test_channel_mismatch_resubscribes(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A candle for another channel forces a fresh subscription."""
    other = "candles:binance:perp:BTCUSDT:1m:NATIVE_WS"
    candles, tracker, connector, history = await _stream(
        monkeypatch,
        [
            [_event("candle.updated", _payload(_T0), other)],
            [_event("candle.updated", _payload(_T1))],
        ],
        1,
    )
    assert [candle.start_ms for candle in candles] == [_T1]
    assert len(connector.connections) == 2
    assert all(len(row.sent) == 1 for row in connector.connections)
    assert tracker.reconnects == 1
    assert history == 1


async def test_snapshot_required_resubscribes_and_backfills(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """``snapshot_required`` reconnects, refetches history and resumes."""
    candles, tracker, connector, history = await _stream(
        monkeypatch,
        [
            [
                _event("subscribed", {"channels": [_CHANNEL]}, None),
                _event("candle.updated", _payload(_T0)),
                _event("snapshot_required", {"channels": [_CHANNEL]}, None),
            ],
            [_event("candle.updated", _payload(_T1))],
        ],
        2,
    )
    assert [candle.start_ms for candle in candles] == [_T0, _T1]
    assert len(connector.connections) == 2
    assert json.loads(connector.connections[1].sent[0]) == {
        "action": "subscribe",
        "channels": [
            {
                "channel": "candles",
                "instrument_id": str(_ID),
                "timeframe": _TF.value,
                "feed_mode": "NATIVE_WS",
            }
        ],
    }
    assert tracker.reconnects == 1
    assert tracker.last_error == "OSError"
    assert history == 1
