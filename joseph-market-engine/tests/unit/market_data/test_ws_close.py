# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Venue sockets close promptly even when the venue never answers the close.

Binance answers a close frame about nine seconds late, so stopping a feed
session (and with it a SIGTERM with stream clients) used to wait for the
library's ten-second close timeout per session.
"""

from __future__ import annotations

import asyncio
import base64
import hashlib
import time

from joseph.market_data.adapters import ws

_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"


async def _silent_venue(
    reader: asyncio.StreamReader, writer: asyncio.StreamWriter
) -> None:
    """Accepts a WebSocket upgrade, then never answers a frame.

    Args:
        reader: Client stream.
        writer: Server stream.
    """
    request = await reader.readuntil(b"\r\n\r\n")
    key = ""
    for line in request.decode().split("\r\n"):
        name, _, value = line.partition(":")
        if name.strip().lower() == "sec-websocket-key":
            key = value.strip()
    digest = hashlib.sha1((key + _GUID).encode()).digest()
    accept = base64.b64encode(digest).decode()
    writer.write(
        "HTTP/1.1 101 Switching Protocols\r\n"
        "Upgrade: websocket\r\nConnection: Upgrade\r\n"
        f"Sec-WebSocket-Accept: {accept}\r\n\r\n".encode()
    )
    await writer.drain()
    while await reader.read(1024):
        pass
    writer.close()


async def test_closing_a_venue_socket_does_not_wait_for_the_venue() -> None:
    """A venue that never sends its close frame is dropped within seconds."""
    server = await asyncio.start_server(_silent_venue, "127.0.0.1", 0)
    port = server.sockets[0].getsockname()[1]
    try:
        async with ws.default_connect(f"ws://127.0.0.1:{port}/"):
            began = time.monotonic()
        assert time.monotonic() - began < ws.CLOSE_TIMEOUT_S + 1.0
    finally:
        server.close()
        await server.wait_closed()
