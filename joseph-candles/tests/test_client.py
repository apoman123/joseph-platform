# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The client against a local stand-in for ``GET /v1/candles``."""

from __future__ import annotations

import json
import threading
import urllib.parse
from collections.abc import Iterator
from http import server
from typing import Any, ClassVar

import numpy as np
import pytest

import joseph_candles

HOUR = 3_600_000
START = 1_700_000_000_000 - 1_700_000_000_000 % HOUR
TOTAL = 12_000


def _bar(index: int, *, final: bool = True) -> dict[str, Any]:
    start = START + index * HOUR
    return {
        "start_ms": start,
        "end_ms": start + HOUR,
        "open": f"{100 + index}",
        "high": f"{101 + index}.5",
        "low": f"{99 + index}",
        "close": f"{100 + index}.25",
        "base_volume": "12.5",
        "is_final": final,
    }


class _Engine(server.BaseHTTPRequestHandler):
    requests: ClassVar[list[dict[str, str]]] = []

    def do_GET(self) -> None:
        parsed = urllib.parse.urlparse(self.path)
        query = dict(urllib.parse.parse_qsl(parsed.query))
        type(self).requests.append(
            {**query, "auth": self.headers.get("Authorization") or ""}
        )
        if query["instrument_id"] == "bad:id":
            self._send(
                422, {"code": "VALIDATION_FAILED", "message": "bad instrument"}
            )
            return
        bars = [_bar(i) for i in range(TOTAL)] + [_bar(TOTAL, final=False)]
        if "to_ms" in query:
            bars = [b for b in bars if b["start_ms"] < int(query["to_ms"])]
        bars = bars[-int(query["limit"]) :]
        self._send(
            200,
            {
                "candles": bars,
                "source": "stand-in",
                "gaps": [{"from_ms": 1, "to_ms": 2}],
            },
        )

    def _send(self, status: int, body: dict[str, Any]) -> None:
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *args: object) -> None:
        del args


@pytest.fixture
def engine() -> Iterator[str]:
    _Engine.requests = []
    httpd = server.ThreadingHTTPServer(("127.0.0.1", 0), _Engine)
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()
    yield f"http://127.0.0.1:{httpd.server_address[1]}"
    httpd.shutdown()


def test_latest_closed_bars_as_arrays(engine: str) -> None:
    bars = joseph_candles.Client(engine, token="t0k").candles(
        "binance:perp:BTCUSDT", "1h", 3
    )
    assert len(bars) == 3
    assert bars.time_ms.dtype == np.int64
    assert bars.ohlcv.shape == (3, 5)
    assert bars.ohlcv.dtype == np.float64
    assert list(bars.time_ms) == [
        START + i * HOUR for i in (11997, 11998, 11999)
    ]
    assert bars.is_final.all()
    assert bars.column("close")[-1] == 100 + 11999 + 0.25
    matrix = bars.array()
    assert matrix.shape == (3, 6)
    assert matrix[0, 0] == START + 11997 * HOUR
    assert bars.datetimes().dtype == np.dtype("datetime64[ms]")
    assert bars.source == "stand-in"
    assert bars.gaps == ((1, 2),)
    assert _Engine.requests[0]["auth"] == "Bearer t0k"


def test_open_bar_on_request(engine: str) -> None:
    bars = joseph_candles.candles(
        "binance:perp:BTCUSDT", "1h", 2, base_url=engine, include_open=True
    )
    assert list(bars.is_final) == [True, False]


def test_large_counts_page_backwards_without_duplicates(engine: str) -> None:
    bars = joseph_candles.Client(engine).candles(
        "binance:perp:BTCUSDT", "1h", 11_000
    )
    assert len(bars) == 11_000
    assert np.all(np.diff(bars.time_ms) == HOUR)
    assert bars.time_ms[-1] == START + 11999 * HOUR
    assert len(_Engine.requests) == 3
    assert all(int(row["limit"]) <= 5000 for row in _Engine.requests)


def test_short_history_returns_what_exists(engine: str) -> None:
    bars = joseph_candles.Client(engine).candles(
        "binance:perp:BTCUSDT", "1h", 50, end_ms=START + 10 * HOUR
    )
    assert len(bars) == 10
    assert bars.time_ms[0] == START


def test_engine_errors_are_raised(engine: str) -> None:
    with pytest.raises(joseph_candles.CandlesError) as caught:
        joseph_candles.Client(engine).candles("bad:id", "1h", 5)
    assert caught.value.status == 422
    assert caught.value.code == "VALIDATION_FAILED"
    assert str(caught.value) == "bad instrument"


def test_unreachable_engine_and_bad_count() -> None:
    client = joseph_candles.Client("http://127.0.0.1:9", timeout_s=2)
    with pytest.raises(joseph_candles.CandlesError):
        client.candles("binance:perp:BTCUSDT", "1h", 5)
    with pytest.raises(ValueError):
        client.candles("binance:perp:BTCUSDT", "1h", 0)
