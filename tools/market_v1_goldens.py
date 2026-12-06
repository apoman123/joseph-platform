# Copyright 2026 Joseph Platform contributors
# SPDX-License-Identifier: MIT

r"""Records Python Market v1 responses as goldens for the Rust service.

Runs the existing Python Market application in process with the recorded
Binance USD-M fixtures (no network) and a fixed clock, then writes the
responses of ``/v1/instruments``, ``/v1/market/snapshot`` and ``/v1/candles``
request cases (including ``10m`` bars the engine folds from ``5m``), plus
serializer round-trip fixtures, under ``crates/market-engine/fixtures/v1/``.
Trace IDs are removed from error bodies because they are random per request.

It also records the deterministic DEMO venue (``mock``) at two fixed clocks,
one inside an XNYS session and one on a weekend, in ``demo-venue.json``:
venues, instruments, candles of every DEMO instrument at several
timeframes, snapshots and order books. Its data is a pure function of time,
so the Rust DEMO venue must reproduce it value for value.

It records the static capabilities of the keyless crypto venues as well
(``venue-capabilities.json``), which the Rust ``/v1/venues`` lists.

Run from the repository root::

    uv run --project joseph-market-engine \
        python tools/market_v1_goldens.py
    uv run --project joseph-market-engine \
        python tools/market_v1_goldens.py --check
"""

from __future__ import annotations

import argparse
import decimal
import json
import pathlib
import sys
from typing import Any

import httpx
import respx
from fastapi import testclient

from joseph import bootstrap
from joseph.domain import clock
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import quality
from joseph.domain import timeframes
from joseph.market_data.app import service
from joseph.platform import config

ROOT = pathlib.Path(__file__).resolve().parents[1]
VENUE = ROOT / "joseph-market-engine" / "fixtures" / "venues" / "binance"
OUT = ROOT / "crates" / "market-engine" / "fixtures" / "v1"
NOW_MS = 1_795_277_530_000
"""Fixed service clock, shortly after the recorded Binance responses."""

INSTRUMENT_CASES = [
    {},
    {"q": "btc"},
    {"q": " Usd ", "limit": "2"},
    {"venue": "binance", "market_type": "perp", "limit": "3"},
    {"market_type": "spot"},
    {"q": "tesla"},
    {"limit": "0"},
    {"limit": "5001"},
    {"limit": "many"},
    {"venue": "nowhere"},
    {"market_type": "swap"},
    {"venue": "okx"},
]
"""Query cases of ``/v1/instruments``."""

SNAPSHOT_CASES = [
    {"instrument_id": "binance:perp:BTCUSDT"},
    {},
    {"instrument_id": "BTCUSDT"},
    {"instrument_id": "okx:spot:BTC-USDT"},
]
"""Query cases of ``/v1/market/snapshot``."""

CANDLE_CASES = [
    {"tf": "5m"},
    {"instrument_id": "binance:perp:BTCUSDT"},
    {"instrument_id": "BTCUSDT", "tf": "5m"},
    {"instrument_id": "binance:perp:BTCUSDT", "tf": "7m"},
    {"instrument_id": "binance:perp:BTCUSDT", "tf": "5m", "limit": "0"},
    {"instrument_id": "binance:perp:BTCUSDT", "tf": "5m", "limit": "5001"},
    {"instrument_id": "binance:perp:BTCUSDT", "tf": "5m", "from_ms": "x"},
    {
        "instrument_id": "binance:perp:BTCUSDT",
        "tf": "5m",
        "from_ms": "1795277100000",
        "to_ms": "1795277100000",
    },
    {"instrument_id": "binance:perp:BTCUSDT", "tf": "5m", "feed_mode": "FAST"},
    {
        "instrument_id": "binance:perp:BTCUSDT",
        "tf": "5m",
        "feed_mode": "REPLAY",
    },
    {"instrument_id": "okx:spot:BTC-USDT", "tf": "5m"},
]
"""Error cases of ``/v1/candles``; the success case is perpetual-5m-v1.json."""

AGGREGATED_CASES = [
    {
        "instrument_id": "binance:perp:BTCUSDT",
        "tf": "10m",
        "from_ms": "1795276800000",
        "to_ms": "1795277700000",
    },
    {
        "instrument_id": "binance:perp:BTCUSDT",
        "tf": "10m",
        "from_ms": "1795276800000",
        "to_ms": "1795277700000",
        "limit": "1",
    },
]
"""Cases of ``/v1/candles`` at ``10m``, which Binance does not publish: the
engine folds the recorded ``5m`` klines (the only ones the fixture serves)."""


def _fixture(name: str) -> Any:
    """Loads a recorded Binance response.

    Args:
        name: File stem under the Binance fixture directory.

    Returns:
        Parsed JSON.
    """
    return json.loads((VENUE / f"{name}.json").read_text())


def _binance(request: httpx.Request) -> httpx.Response:
    """Serves the recorded Binance USD-M responses by request path.

    Args:
        request: Request to the Binance futures host.

    Returns:
        The matching fixture, or 404 for any other path.
    """
    path = request.url.path
    single = "symbol" in request.url.params
    rows = {
        "/exchangeInfo": "exchange_info",
        "/fundingInfo": "funding_info",
        "/klines": "klines_5m",
        "/openInterest": "open_interest",
    }
    for suffix, name in rows.items():
        if path.endswith(suffix):
            return httpx.Response(200, json=_fixture(name))
    listed = {
        "/premiumIndex": "premium_index",
        "/ticker/bookTicker": "book_ticker",
    }
    for suffix, name in listed.items():
        if path.endswith(suffix):
            row = _fixture(name)
            return httpx.Response(200, json=row if single else [row])
    if path.endswith("/ticker/24hr"):
        name = "ticker_24hr" if single else "ticker_24hr_all"
        return httpx.Response(200, json=_fixture(name))
    return httpx.Response(404)


def _record(response: httpx.Response) -> dict[str, object]:
    """Captures a response without its random trace ID.

    Args:
        response: Response of the Python application.

    Returns:
        ``{"status": int, "body": object}``.
    """
    body = response.json()
    if isinstance(body, dict):
        body.pop("trace_id", None)
    return {"status": response.status_code, "body": body}


def _cases(
    client: testclient.TestClient, path: str, cases: list[dict[str, str]]
) -> list[dict[str, object]]:
    """Requests every query case of a route.

    Args:
        client: Client of the Python application.
        path: Route path.
        cases: Query parameter sets.

    Returns:
        One ``{"query", "status", "body"}`` record per case.
    """
    return [
        {"query": query, **_record(client.get(path, params=query))}
        for query in cases
    ]


def _batch_roundtrip() -> dict[str, object]:
    """Serializes an adjusted, incomplete batch with the Python serializer.

    Returns:
        Contract ``CandleBatch`` with SPLIT basis fields, gaps, a revised
        final bar and an open bar.
    """
    instrument = instruments.InstrumentId.parse("binance:spot:BTCUSDT")
    timeframe = timeframes.Timeframe.H1

    def bar(start: int, close: str, *, final: bool, revision: int) -> Any:
        """Builds an hourly test bar.

        Args:
            start: Bar start, epoch milliseconds.
            close: Close as a decimal string.
            final: Whether the bar is closed.
            revision: Revision count.

        Returns:
            Candle.
        """
        return market.Candle(
            instrument_id=instrument,
            timeframe=timeframe,
            start_ms=start,
            end_ms=start + 3_600_000,
            open=decimal.Decimal("190.10"),
            high=decimal.Decimal("191.000"),
            low=decimal.Decimal("189.5"),
            close=decimal.Decimal(close),
            base_volume=decimal.Decimal("12000"),
            is_final=final,
            source="binance.rest",
            feed_state=quality.FeedState.LIVE,
            received_at_ms=NOW_MS,
            revision=revision,
            quote_turnover=decimal.Decimal("2281200.50"),
            trade_count=321,
            event_ts_ms=start + 3_599_999 if final else None,
        )

    base = 1_795_266_000_000
    batch = service.CandleBatchResult(
        instrument_id=instrument,
        timeframe=timeframe,
        candles=(
            bar(base, "190.75", final=True, revision=1),
            bar(base + 7_200_000, "190.80", final=False, revision=0),
        ),
        feed_state=quality.FeedState.LIVE,
        source="binance.rest",
        as_of_ms=NOW_MS,
        gaps=((base + 3_600_000, base + 7_200_000),),
        price_adjustment=market.PriceAdjustment.SPLIT,
    )
    return batch.to_contract()


DEMO_CLOCKS = {
    # Tuesday 24 Nov 2026 11:47:13.250 ET, inside the XNYS session.
    "in_session": 1_795_538_833_250,
    # Saturday 28 Nov 2026 10:00:00.500 ET, after the early close of the
    # day after Thanksgiving.
    "weekend": 1_795_878_000_500,
}
"""Fixed service clocks of the DEMO venue goldens."""

_BTC = "mock:perp:BTCUSD"
_ACME = "mock:stock:ACME"

DEMO_CASES: list[tuple[str, dict[str, str]]] = [
    ("/v1/venues", {}),
    ("/v1/instruments", {}),
    ("/v1/instruments", {"q": "BTC"}),
    ("/v1/instruments", {"venue": "mock", "market_type": "stock"}),
    ("/v1/candles", {"instrument_id": _BTC, "tf": "1m", "limit": "30"}),
    ("/v1/candles", {"instrument_id": _BTC, "tf": "5m", "limit": "120"}),
    ("/v1/candles", {"instrument_id": _BTC, "tf": "15m", "limit": "20"}),
    ("/v1/candles", {"instrument_id": _BTC, "tf": "1h", "limit": "48"}),
    ("/v1/candles", {"instrument_id": _BTC, "tf": "4h", "limit": "12"}),
    ("/v1/candles", {"instrument_id": _BTC, "tf": "1d", "limit": "10"}),
    ("/v1/candles", {"instrument_id": _BTC, "tf": "1w", "limit": "4"}),
    ("/v1/candles", {"instrument_id": _BTC, "tf": "1M", "limit": "3"}),
    ("/v1/candles", {"instrument_id": _BTC, "tf": "10m", "limit": "30"}),
    ("/v1/candles", {"instrument_id": _BTC, "tf": "45m", "limit": "20"}),
    ("/v1/candles", {"instrument_id": _BTC, "tf": "1s", "limit": "120"}),
    ("/v1/candles", {"instrument_id": _BTC, "tf": "5s", "limit": "60"}),
    (
        "/v1/candles",
        {"instrument_id": "mock:perp:ETHUSD", "tf": "15s", "limit": "40"},
    ),
    (
        "/v1/candles",
        {"instrument_id": "mock:perp:SOLUSD", "tf": "30s", "limit": "30"},
    ),
    (
        "/v1/candles",
        {
            "instrument_id": _BTC,
            "tf": "1m",
            "from_ms": "1795455000000",
            "to_ms": "1795455600000",
            "limit": "5000",
        },
    ),
    (
        "/v1/candles",
        {"instrument_id": "mock:perp:ETHUSD", "tf": "5m", "limit": "12"},
    ),
    (
        "/v1/candles",
        {"instrument_id": "mock:perp:SOLUSD", "tf": "1h", "limit": "12"},
    ),
    ("/v1/candles", {"instrument_id": _ACME, "tf": "1m", "limit": "20"}),
    ("/v1/candles", {"instrument_id": _ACME, "tf": "1h", "limit": "20"}),
    ("/v1/candles", {"instrument_id": _ACME, "tf": "1d", "limit": "10"}),
    ("/v1/candles", {"instrument_id": _ACME, "tf": "1w", "limit": "3"}),
    ("/v1/candles", {"instrument_id": _ACME, "tf": "1M", "limit": "2"}),
    ("/v1/candles", {"instrument_id": _ACME, "tf": "10m", "limit": "12"}),
    ("/v1/candles", {"instrument_id": _ACME, "tf": "45m", "limit": "10"}),
    ("/v1/candles", {"instrument_id": _ACME, "tf": "1s", "limit": "90"}),
    ("/v1/candles", {"instrument_id": _ACME, "tf": "15s", "limit": "40"}),
    ("/v1/market/snapshot", {"instrument_id": _BTC}),
    ("/v1/market/snapshot", {"instrument_id": "mock:perp:ETHUSD"}),
    ("/v1/market/snapshot", {"instrument_id": "mock:perp:SOLUSD"}),
    ("/v1/market/snapshot", {"instrument_id": _ACME}),
    ("/v1/market/orderbook", {"instrument_id": _BTC, "depth": "20"}),
    ("/v1/market/orderbook", {"instrument_id": _ACME, "depth": "5"}),
]
"""Request cases of the DEMO venue goldens, at every clock."""


CRYPTO_VENUES = (
    "binance,bybit,okx,coinbase,kraken,hyperliquid,bitget,deriv,mexc,lighter"
)
"""Keyless venues whose static capabilities the Rust ``/v1/venues`` reuses."""


def build_venue_capabilities() -> list[object]:
    """Records the contract capabilities of every keyless crypto venue.

    The venues are built offline (every request answers 503) without trade
    recording, so only the adapters' static capabilities and the engine's
    aggregated timeframes appear; feed health is runtime state and is left
    out.

    Returns:
        The ``capabilities`` object of each venue in configuration order.
    """
    settings = config.Settings.from_env(
        {
            "JOSEPH_ENABLED_VENUES": CRYPTO_VENUES,
            "JOSEPH_DATABASE_URL": "sqlite://",
            "JOSEPH_TRADE_RECORDING": "false",
        }
    )
    with respx.mock(assert_all_called=False) as routes:
        routes.route().mock(return_value=httpx.Response(503))
        container = bootstrap.build_container(
            settings, clock=clock.ManualClock(NOW_MS)
        )
        app = bootstrap.create_application(container)
        with testclient.TestClient(app) as client:
            response = client.get("/v1/venues")
            response.raise_for_status()
            return [row["capabilities"] for row in response.json()["venues"]]


def build_demo() -> dict[str, object]:
    """Runs the Python application with the DEMO venue at fixed clocks.

    Returns:
        Clock name to ``{"now_ms", "cases"}``, each case
        ``{"path", "query", "status", "body"}``.
    """
    settings = config.Settings.from_env(
        {
            "JOSEPH_ENABLED_VENUES": "mock",
            "JOSEPH_DEMO_ONLY": "true",
            "JOSEPH_DATABASE_URL": "sqlite://",
            "JOSEPH_TRADE_RECORDING": "false",
        }
    )
    documents: dict[str, object] = {}
    for name, now_ms in DEMO_CLOCKS.items():
        container = bootstrap.build_container(
            settings, clock=clock.ManualClock(now_ms)
        )
        app = bootstrap.create_application(container)
        with testclient.TestClient(app) as client:
            cases = [
                {
                    "path": path,
                    "query": query,
                    **_record(client.get(path, params=query)),
                }
                for path, query in DEMO_CASES
            ]
        documents[name] = {"now_ms": now_ms, "cases": cases}
    return documents


def build() -> dict[str, object]:
    """Runs the Python application over the fixtures and collects goldens.

    Returns:
        File name to JSON document.
    """
    settings = config.Settings.from_env(
        {
            "JOSEPH_ENABLED_VENUES": "binance",
            "JOSEPH_DATABASE_URL": "sqlite://",
            "JOSEPH_TRADE_RECORDING": "false",
        }
    )
    with respx.mock(assert_all_called=False) as routes:
        routes.route(host="fapi.binance.com").mock(side_effect=_binance)
        routes.route().mock(return_value=httpx.Response(503))
        container = bootstrap.build_container(
            settings, clock=clock.ManualClock(NOW_MS)
        )
        app = bootstrap.create_application(container)
        with testclient.TestClient(app) as client:
            catalog = client.get("/v1/instruments", params={"limit": "5000"})
            catalog.raise_for_status()
            documents: dict[str, object] = {
                "instruments-catalog.json": catalog.json(),
                "instruments-cases.json": _cases(
                    client, "/v1/instruments", INSTRUMENT_CASES
                ),
                "snapshot-cases.json": _cases(
                    client, "/v1/market/snapshot", SNAPSHOT_CASES
                ),
                "candles-error-cases.json": _cases(
                    client, "/v1/candles", CANDLE_CASES
                ),
                "candles-aggregated-cases.json": _cases(
                    client, "/v1/candles", AGGREGATED_CASES
                ),
            }
    documents["candle-batch-split.json"] = _batch_roundtrip()
    documents["demo-venue.json"] = build_demo()
    documents["venue-capabilities.json"] = build_venue_capabilities()
    documents["meta.json"] = {
        "now_ms": NOW_MS,
        "stale_after_ms": settings.snapshot_stale_after_ms,
        "venues": ["binance"],
    }
    return documents


def main() -> int:
    """Writes the goldens, or with ``--check`` compares them.

    Returns:
        Process exit status: 1 when ``--check`` finds a difference.
    """
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    OUT.mkdir(parents=True, exist_ok=True)
    stale = []
    for name, document in build().items():
        text = json.dumps(document, indent=2, ensure_ascii=False) + "\n"
        path = OUT / name
        if args.check:
            if not path.exists() or path.read_text() != text:
                stale.append(name)
        else:
            path.write_text(text)
    if stale:
        print("stale goldens: " + ", ".join(stale), file=sys.stderr)  # noqa: T201 - CLI script output
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
