# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""One authenticated, multiplexed Alpaca stream connection.

The free plan allows one connection per endpoint and 30
symbols, so a single ``AlpacaStream`` serves every
subscription: subscribers receive ``(kind, payload)`` events
for the messages of their symbol and channels, plus frame,
reset and error proofs.
"""

from __future__ import annotations

import asyncio
import contextlib
import dataclasses
import json
import logging
import random
from collections.abc import Awaitable
from collections.abc import Callable
from collections.abc import Iterable
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any
from typing import TypeAlias

import websockets

from joseph.domain import clock as clock_lib
from joseph.domain import errors
from joseph.market_data.adapters import ws
from joseph.market_data.adapters.alpaca import constants
from joseph.market_data.adapters.alpaca import credentials

_LOG = logging.getLogger(__name__)


_HALT_CODES = frozenset({"H", "P", "Q", "2"})
"""Status codes (``sc``) that stop trading: halt, pause, quotation only."""

_RESUME_CODES = frozenset({"T", "3"})
"""Status codes (``sc``) that resume trading."""

Sleep: TypeAlias = Callable[[float], Awaitable[None]]
"""Asynchronous sleep taking seconds (``asyncio.sleep``)."""


@dataclasses.dataclass(slots=True)
class _Sub:
    """One stream subscriber.

    Attributes:
        symbol: Alpaca symbol.
        channels: Channels (``trades``, ``quotes``, ``bars``, ...).
        queue: Delivered events.
    """

    symbol: str
    channels: frozenset[str]
    queue: asyncio.Queue[tuple[str, Any]]


# Subscription channel of each stream message type (``T``).
_TYPE_CHANNEL = {
    "t": "trades",
    "q": "quotes",
    "b": "bars",
    "u": "updatedBars",
    "d": "dailyBars",
    "s": "statuses",
}

# Market-data message types (trade corrections and cancels included); the
# others (``success``, ``subscription``, ``error``) are control messages.
_DATA_TYPES = frozenset({*_TYPE_CHANNEL, "c", "x"})


class AlpacaStream:
    """One authenticated, multiplexed Alpaca stream connection.

    Subscribers receive ``(kind, payload)`` events: ``("msg", message)``
    for data messages of their symbol and channels, ``("frame", now_ms)``
    after every received frame (delivery proof), ``("reset", now_ms)``
    after a reconnect (data may have been missed) and ``("error", err)``
    when the stream gave up.

    Attributes:
        halted: Trading halt state per symbol from ``statuses`` messages
            (True while halted or paused; absent until a status arrived).
    """

    def __init__(
        self,
        config: credentials.AlpacaConfig,
        clock: clock_lib.Clock,
        connect: ws.ConnectFn = ws.default_connect,
        *,
        sleep: Sleep = asyncio.sleep,
        max_failures: int = 5,
    ) -> None:
        """Initializes the stream (connects on the first subscription).

        Args:
            config: Credentials and feed.
            clock: Time source.
            connect: WebSocket connector.
            sleep: Sleep function (backoff).
            max_failures: Consecutive failures before giving up; a
                connection that delivered market data or stayed up
                ``ws.HEALTHY_CONNECTION_MS`` resets the count.
        """
        self._config = config
        self._clock = clock
        self._connect = connect
        self._sleep = sleep
        self._max_failures = max_failures
        self._subs: list[_Sub] = []
        self._connection: ws.WsConnection | None = None
        self._task: asyncio.Task[None] | None = None
        self.halted: dict[str, bool] = {}

    @property
    def url(self) -> str:
        """The WebSocket URL of the configured feed."""
        return constants.STREAM_URL.format(feed=self._config.feed.value)

    def _wanted(self) -> dict[str, set[str]]:
        """Returns the symbols wanted per channel.

        Returns:
            Channel to symbols.
        """
        wanted: dict[str, set[str]] = {}
        for sub in self._subs:
            for channel in sub.channels:
                wanted.setdefault(channel, set()).add(sub.symbol)
        return wanted

    async def subscribe(self, symbol: str, channels: Iterable[str]) -> _Sub:
        """Adds a subscriber (connecting or extending the subscription).

        Args:
            symbol: Alpaca symbol.
            channels: Channels.

        Returns:
            Subscription handle.
        """
        sub = _Sub(symbol, frozenset(channels), asyncio.Queue())
        self._subs.append(sub)
        if self._task is None or self._task.done():
            self._task = asyncio.create_task(self._run())
        elif self._connection is not None:
            await self._send_subscription(
                "subscribe", {c: [symbol] for c in sub.channels}
            )
        return sub

    async def unsubscribe(self, sub: _Sub) -> None:
        """Removes a subscriber (and its symbols nobody else needs).

        Args:
            sub: Subscription handle.
        """
        if sub in self._subs:
            self._subs.remove(sub)
        wanted = self._wanted()
        unused = {
            c: [sub.symbol]
            for c in sub.channels
            if sub.symbol not in wanted.get(c, set())
        }
        if not self._subs:
            await self.close()
            return
        if unused and self._connection is not None:
            await self._send_subscription("unsubscribe", unused)

    async def _send_subscription(
        self, action: str, channels: Mapping[str, Sequence[str]]
    ) -> None:
        """Sends a subscribe or unsubscribe message.

        Args:
            action: ``subscribe`` or ``unsubscribe``.
            channels: Channel to symbols.
        """
        if self._connection is None or not channels:
            return
        message = {
            "action": action,
            **{c: sorted(s) for c, s in channels.items()},
        }
        # A failed send means the connection is dropping; the reconnect
        # subscribes everything wanted again.
        with contextlib.suppress(OSError, websockets.WebSocketException):
            await self._connection.send(json.dumps(message))

    def _broadcast(self, kind: str, payload: Any) -> None:
        """Delivers an event to every subscriber.

        Args:
            kind: Event kind.
            payload: Payload.
        """
        for sub in self._subs:
            sub.queue.put_nowait((kind, payload))

    def _dispatch(self, message: Mapping[str, Any]) -> None:
        """Routes one data message.

        Args:
            message: Message with ``T`` and ``S``.
        """
        kind = str(message.get("T", ""))
        symbol = str(message.get("S", ""))
        if kind == "s":
            code = str(message.get("sc", ""))
            if code in _HALT_CODES:
                self.halted[symbol] = True
            elif code in _RESUME_CODES:
                self.halted[symbol] = False
        channel = _TYPE_CHANNEL.get(kind)
        # Trade corrections (c) and cancels (x) come with a trades
        # subscription.
        if kind in ("c", "x"):
            channel = "trades"
        if channel is None:
            return
        for sub in self._subs:
            if sub.symbol == symbol and channel in sub.channels:
                sub.queue.put_nowait(("msg", message))

    async def _handshake(
        self, connection: ws.WsConnection
    ) -> dict[str, set[str]]:
        """Authenticates and subscribes everything wanted.

        Args:
            connection: Open connection.

        Returns:
            The channels and symbols subscribed.

        Raises:
            errors.VenueUnavailableError: On an authentication or
                subscription error message, or when three frames passed
                without authentication.
            TimeoutError: When a frame takes longer than 10 s.
        """
        config = self._config
        await connection.send(
            json.dumps(
                {
                    "action": "auth",
                    "key": config.key_id,
                    "secret": config.secret_key,
                }
            )
        )
        for _ in range(3):
            frame = await asyncio.wait_for(connection.recv(), 10)
            for message in json.loads(frame):
                if message.get("T") == "error":
                    # 402 auth failed, 406 connection limit exceeded and
                    # 409 insufficient subscription: a retry cannot help.
                    raise errors.VenueUnavailableError(
                        f"alpaca stream error {message.get('code')}: "
                        f"{message.get('msg')}",
                        retryable=message.get("code") not in (402, 406, 409),
                    )
                if message.get("msg") == "authenticated":
                    wanted = self._wanted()
                    await connection.send(
                        json.dumps(
                            {
                                "action": "subscribe",
                                **{c: sorted(s) for c, s in wanted.items()},
                            }
                        )
                    )
                    return wanted
        raise errors.VenueUnavailableError("alpaca stream did not authenticate")

    async def _run(self) -> None:
        """Connects, authenticates and dispatches until no one listens.

        A failed connection is retried after a full-jitter backoff of up to
        ``0.5 s * 2**failures`` (capped at 30 s). Only a healthy connection
        resets the failure count (``ws.failures_after``): one that delivered
        market data, or stayed up ``ws.HEALTHY_CONNECTION_MS``. A connection
        that drops right after subscribing, or sends an error and closes,
        counts, so it backs off and ends the stream after ``max_failures``
        attempts. There is no idle timeout: a quiet market (overnight, a
        sparse symbol) keeps its connection and sends no ``reset``, so
        subscribers do not reseed. A dead connection is found by WebSocket
        protocol pings (``ws.default_connect`` pings every 20 s and drops a
        connection that does not answer within 20 s), and the drop
        reconnects. After ``max_failures`` consecutive failures, or on a
        non-retryable error, subscribers get an ``error`` event and the task
        ends.
        """
        failures = 0
        connected_before = False
        while self._subs:
            connected_at: int | None = None
            delivered = False
            try:
                async with self._connect(self.url) as connection:
                    sent = await self._handshake(connection)
                    self._connection = connection
                    connected_at = self._clock.now_ms()
                    # Subscribers added during the handshake.
                    await self._send_subscription(
                        "subscribe",
                        {
                            c: sorted(s - sent.get(c, set()))
                            for c, s in self._wanted().items()
                            if s - sent.get(c, set())
                        },
                    )
                    if connected_before:
                        self._broadcast("reset", self._clock.now_ms())
                    connected_before = True
                    while True:
                        # No idle timeout: protocol pings prove the link.
                        frame = await connection.recv()
                        try:
                            messages = json.loads(frame)
                        except ValueError:
                            continue
                        for message in (
                            messages if isinstance(messages, list) else []
                        ):
                            if message.get("T") == "error":
                                _LOG.warning(
                                    "alpaca stream error %s: %s",
                                    message.get("code"),
                                    message.get("msg"),
                                )
                                continue
                            if message.get("T") in _DATA_TYPES:
                                delivered = True
                            self._dispatch(message)
                        self._broadcast("frame", self._clock.now_ms())
            except errors.VenueUnavailableError as err:
                self._connection = None
                if not err.retryable:
                    self._broadcast("error", err)
                    return
                failures = ws.failures_after(
                    failures, connected_at, delivered, self._clock.now_ms()
                )
            except (
                OSError,
                TimeoutError,
                websockets.WebSocketException,
            ) as err:
                self._connection = None
                failures = ws.failures_after(
                    failures, connected_at, delivered, self._clock.now_ms()
                )
                _LOG.warning(
                    "alpaca stream failed (%s), attempt %d",
                    type(err).__name__,
                    failures,
                )
            if failures >= self._max_failures:
                self._broadcast(
                    "error",
                    errors.VenueUnavailableError(
                        f"alpaca stream unavailable after {failures} attempts"
                    ),
                )
                return
            await self._sleep(min(30.0, 0.5 * 2**failures) * random.random())  # noqa: S311 - backoff jitter, not cryptography

    async def close(self) -> None:
        """Stops the connection task."""
        task, self._task = self._task, None
        self._connection = None
        if task is not None:
            task.cancel()
            # Closing never fails: the task already reported its errors to
            # the subscribers.
            with contextlib.suppress(asyncio.CancelledError, Exception):
                await task
