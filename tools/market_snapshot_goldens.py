# Copyright 2026 Joseph Platform contributors
# SPDX-License-Identifier: MIT

r"""Records Python venue snapshots as goldens for the Rust ticker adapters.

Each case in ``joseph-market-engine/fixtures/snapshots/{venue}/*.json``
lists the venue REST ``responses`` a snapshot needs (``method``, full
``url`` with its query, optional POST ``json`` body, ``status`` and the
``body`` text), an ``instrument_id`` and a fixed ``now_ms``; a WebSocket
venue (Deriv) lists ``ws`` request/``reply`` pairs instead, matched on the
request without its ``req_id``. This tool runs
the Python adapter's ``fetch_snapshot`` against those responses only (no
network) at ``now_ms`` and writes, under ``expected``, the contract
``MarketSnapshot`` (stale after 30 s) or the error code, and under
``python_requests`` the requests Python made. The Rust ticker adapters
replay the same responses and must produce the same ``expected`` JSON.

Run from the repository root::

    uv run --project joseph-market-engine \
        python tools/market_snapshot_goldens.py
    uv run --project joseph-market-engine \
        python tools/market_snapshot_goldens.py --check
"""

from __future__ import annotations

import argparse
import asyncio
import contextlib
import json
import pathlib
import sys
from collections.abc import AsyncIterator
from typing import Any

import httpx

from joseph.domain import clock
from joseph.domain import errors
from joseph.domain import instruments
from joseph.market_data.adapters import base
from joseph.market_data.adapters import factory

ROOT = pathlib.Path(__file__).resolve().parents[1]
CASES = ROOT / "joseph-market-engine" / "fixtures" / "snapshots"
STALE_AFTER_MS = 30_000
"""Snapshot age limit of the goldens, the services' default."""


def request_key(method: str, url: httpx.URL | str, body: Any) -> str:
    """Returns the lookup key of a request.

    Args:
        method: HTTP method.
        url: Full URL; query parameters are compared in sorted order.
        body: Parsed JSON body of a POST, or ``None``.

    Returns:
        ``METHOD host/path?sorted-query [body]``.
    """
    parsed = httpx.URL(str(url))
    query = "&".join(
        f"{key}={value}" for key, value in sorted(parsed.params.multi_items())
    )
    text = f"{method.upper()} {parsed.host}{parsed.path}?{query}"
    if body is not None:
        text += " " + json.dumps(body, sort_keys=True, separators=(",", ":"))
    return text


def ws_key(payload: Any) -> str:
    """Returns the lookup key of a WebSocket request.

    Args:
        payload: Request object; ``req_id`` is ignored.

    Returns:
        ``WS`` and the compact, key-sorted request.
    """
    fields = {k: v for k, v in payload.items() if k != "req_id"}
    return "WS " + json.dumps(fields, sort_keys=True, separators=(",", ":"))


class _Replay:
    """WebSocket connection answering requests from recorded replies."""

    def __init__(self, replies: dict[str, Any], made: list[str]) -> None:
        """Initializes the connection.

        Args:
            replies: Recorded reply per request key.
            made: Request keys seen, appended to.
        """
        self._replies = replies
        self._made = made
        self._queue: asyncio.Queue[str] = asyncio.Queue()

    async def send(self, message: str) -> None:
        """Queues the recorded reply of ``message`` with its ``req_id``.

        Args:
            message: Request text.
        """
        payload = json.loads(message)
        key = ws_key(payload)
        self._made.append(key)
        reply = self._replies.get(
            key, {"error": {"code": "Unexpected", "message": key}}
        )
        await self._queue.put(
            json.dumps({**reply, "req_id": payload.get("req_id")})
        )

    async def recv(self) -> str:
        """Returns the next queued reply.

        Returns:
            Reply text.
        """
        return await self._queue.get()


async def _run(case: dict[str, Any]) -> dict[str, Any]:
    """Runs one case through the Python adapter.

    Args:
        case: Snapshot case.

    Returns:
        ``{"expected": ..., "python_requests": [...]}``.
    """
    responses = {
        request_key(item["method"], item["url"], item.get("json")): item
        for item in case.get("responses", [])
    }
    made: list[str] = []
    replies = {
        ws_key(item["request"]): item["reply"] for item in case.get("ws", [])
    }

    @contextlib.asynccontextmanager
    async def connect(url: str) -> AsyncIterator[_Replay]:
        """Opens a replaying connection.

        Args:
            url: Ignored endpoint.

        Yields:
            The connection.
        """
        del url  # Unused.
        yield _Replay(replies, made)

    def handler(request: httpx.Request) -> httpx.Response:
        """Serves the recorded response of ``request``.

        Args:
            request: Adapter request.

        Returns:
            The recorded response, or 404 for any other request.
        """
        body = json.loads(request.content) if request.content else None
        key = request_key(request.method, request.url, body)
        made.append(key)
        item = responses.get(key)
        if item is None:
            return httpx.Response(404, text='{"unexpected":true}')
        return httpx.Response(item.get("status", 200), text=item["body"])

    instrument = instruments.InstrumentId.parse(case["instrument_id"])
    async with httpx.AsyncClient(
        transport=httpx.MockTransport(handler)
    ) as client:
        adapters = factory.build_adapters(
            [instrument.venue],
            clock.ManualClock(case["now_ms"]),
            client=client,
            connect=connect,
        )
        adapter = adapters[instrument.venue]
        try:
            # The service guards replies the same way (malformed: 503).
            snapshot = await base.guard_payload(
                instrument.venue, adapter.fetch_snapshot(instrument)
            )
            expected: Any = snapshot.to_contract(
                case["now_ms"], STALE_AFTER_MS
            )
        except errors.JosephError as err:
            expected = {"error": err.code}
        finally:
            await adapter.close()
    return {"expected": expected, "python_requests": sorted(set(made))}


def build(path: pathlib.Path) -> str:
    """Returns the case at ``path`` with fresh goldens.

    Args:
        path: Case file.

    Returns:
        JSON text of the updated case.
    """
    case = json.loads(path.read_text(encoding="utf-8"))
    case.update(asyncio.run(_run(case)))
    return json.dumps(case, indent=2, ensure_ascii=False) + "\n"


def main() -> int:
    """Writes the goldens, or with ``--check`` compares them.

    Returns:
        Process exit status: 1 when ``--check`` finds a difference.
    """
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    parser.add_argument("paths", nargs="*", type=pathlib.Path)
    args = parser.parse_args()
    paths = args.paths or sorted(CASES.glob("*/*.json"))
    stale = []
    for path in paths:
        text = build(path)
        if args.check:
            if path.read_text(encoding="utf-8") != text:
                stale.append(str(path.relative_to(ROOT)))
        else:
            path.write_text(text, encoding="utf-8")
    if stale:
        print("stale goldens: " + ", ".join(stale), file=sys.stderr)  # noqa: T201 - CLI script output
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
