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

``scripts-cases.json`` records the scripts API on the DEMO venue, in order,
for two tenants and without the Docker runtime: tenant script versions,
validation, library pins, imports, archiving and the refusals of tenant
source, the catalog, a run, a batch and the NDJSON batch stream (its frames
sorted by index), and runs of a sample of the Rust built-ins, under their
ids and under retired aliases (it needs the market engine's ``rust``
extra). ``created_at_ms`` (wall time), ``etag`` (a hash of each
service's own encoding) and ``run_id`` (freshly generated per
persisted run) are left out. Its ``patches`` then record live batch
refreshes that patch results the client holds (``base_etag``) while the
service clock advances: an unchanged result, a moved provisional bar, a new
bar, another tenant's etag, an unknown or malformed etag and the NDJSON
stream. Their ``base_etag`` placeholders name an earlier step and study;
each service fills in the etag it sent.

It also records the static capabilities of every live venue the Rust
``/v1/venues`` lists — the keyless crypto venues and the exchange and
rate venues (``venue-capabilities.json``).

Run from the repository root::

    uv run --project joseph-market-engine \
        python tools/market_v1_goldens.py
    uv run --project joseph-market-engine \
        python tools/market_v1_goldens.py --check
"""

from __future__ import annotations

import argparse
import itertools
import decimal
import json
import pathlib
import sys
import time
from typing import Any
from unittest import mock

import httpx
import respx
from fastapi import testclient

from joseph import bootstrap
from joseph.api import errors as api_errors
from joseph.domain import clock
from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import quality
from joseph.domain import timeframes
from joseph.market_data.adapters import factory
from joseph.market_data.app import service
from joseph.platform import config
from joseph.scripts import runner
from joseph.scripts import worker
from joseph.screening import service as screening_service
from joseph.screening import setups as screener_setups
from joseph.watchlists import service as watchlist_service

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
    {"q": "binance:"},
    {"q": "BINANCE:perp:eth"},
    {"q": "okx:btc"},
    {"q": "bitcoin"},
    {"q": "etherium"},
    {"q": "usdt eth"},
    {"q": "btc", "prefer": "binance:perp:ETHUSDT, binance:perp:BTCUSDT"},
    {"q": "", "prefer": "binance:perp:SOLUSDT"},
]
"""Query cases of ``/v1/instruments``."""

SNAPSHOTS_CASES = [
    {
        "instrument_ids": (
            "binance:perp:BTCUSDT,binance:perp:ETHUSDT,binance:perp:BTCUSDT"
        )
    },
    {"instrument_ids": "BTCUSDT, okx:spot:BTC-USDT,binance:perp:NOPEUSDT"},
    {},
    {"instrument_ids": " , "},
    {
        "instrument_ids": ",".join(
            f"binance:perp:C{index}USDT" for index in range(51)
        )
    },
]
"""Query cases of ``/v1/market/snapshots``."""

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

EXCHANGE_RATE_VENUES = "twse,tpex,nasdaq,nyse,cboe,treasury"
"""Exchange and rate venues whose static capabilities the Rust ``/v1/venues`` reuses.

They are recorded without trade recording, like the crypto venues, so
their listings carry the adapters' static descriptions only. The US
venues pass the credential gate with fixture keys (no request carries
them; every route answers 503), as a keyed deployment lists them, and
``Settings.active_venues`` never activates the TWSE/TPEx official
sources, so their descriptions are recorded straight from the adapters
the factory builds for them.
"""

_ALPACA_FIXTURE_KEYS = {
    "JOSEPH_ALPACA_KEY_ID": "golden-key-id",
    "JOSEPH_ALPACA_SECRET_KEY": "***",
}
"""Fixture keys activating the US venues in the recording: the settings
list them only with keys configured, and a keyed deployment is the state
the Rust service mirrors. No request carries them (every route answers
503)."""


def build_venue_capabilities() -> list[object]:
    """Records the contract capabilities of every listed live venue.

    The venues are built offline (every request answers 503) without
    trade recording, so only the adapters' static capabilities and the
    engine's aggregated timeframes appear; feed health is runtime state
    and is left out.

    Returns:
        The ``capabilities`` object of each venue in configuration order.
    """
    settings = config.Settings.from_env(
        {
            "JOSEPH_ENABLED_VENUES": f"{CRYPTO_VENUES},{EXCHANGE_RATE_VENUES}",
            "JOSEPH_DATABASE_URL": "sqlite://",
            "JOSEPH_TRADE_RECORDING": "false",
            **_ALPACA_FIXTURE_KEYS,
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
            records = [row["capabilities"] for row in response.json()["venues"]]
    # The official-source TWSE/TPEx listings are never active (the
    # settings enable them only under Fugle), and the Rust service lists
    # them for its default official source: record their adapters'
    # static descriptions straight from the factory.
    adapters = factory.build_adapters(
        (instruments.Venue.TWSE, instruments.Venue.TPEX),
        clock.ManualClock(NOW_MS),
    )
    taiwan = [
        adapters[venue].capabilities().to_contract()
        for venue in (instruments.Venue.TWSE, instruments.Venue.TPEX)
    ]
    first_us = next(
        index
        for index, record in enumerate(records)
        if record["venue"] == instruments.Venue.NASDAQ.value
    )
    records[first_us:first_us] = taiwan
    return records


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


_INDICATOR = (
    "from joseph_script import Indicator\n\n\n"
    "class MyEma(Indicator):\n"
    "    def on_bar(self, ctx):\n"
    "        ctx.plot('Close', ctx.bar['close'])\n"
)
"""Source of a tenant indicator."""

_LIBRARY = (
    "from joseph_script import Library\n\n\n"
    "class Helpers(Library):\n"
    "    def exports(self):\n"
    "        return {'double': lambda value: 2 * value}\n"
)
"""Source of a tenant library."""

_STRATEGY = (
    "from joseph_script import Strategy\n\n\n"
    "class Mine(Strategy):\n"
    "    def on_bar(self, ctx):\n"
    "        ctx.entry('long')\n"
)
"""Source of a tenant strategy."""

_FILTER = (
    "from joseph_script import Filter\n\n\n"
    "class Mine(Filter):\n"
    "    def matches(self, ctx):\n"
    "        return True\n"
)
"""Source of a tenant filter."""

_PINE_LIBRARY = """//@version=6
library("pine_utils")
// Returns the midpoint of two values.
export mid(float a, float b) => (a + b) / 2
"""
"""Source of a tenant Pine library."""

_PINE_BANDS = """//@version=6
indicator("Pine Bands", "PB", overlay=true, precision=2)
import me/pine_utils/1 as utils
length = input.int(20, "Length", minval=1, maxval=200, group="Bands")
mult = input.float(2.0, "Multiplier", step=0.5, group="Bands", inline="m")
src = input.source(close, "Source")
show = input.bool(true, "Show crosses", confirm=false)
basis = ta.sma(src, length)
dev = mult * ta.stdev(src, length)
upper = plot(basis + dev, "Upper", color=color.teal)
plot(basis, "Basis", color=close > basis ? color.green : color.red, linewidth=2)
lower = plot(basis - dev, "Lower", color=color.teal)
fill(upper, lower, color=color.new(color.teal, 90), title="Band")
plot(utils.mid(high, low), "Mid", display=display.data_window)
higher = request.security(syminfo.tickerid, "15", close)
plot(higher, "Close 15m", color=color.gray, style=plot.style_stepline)
other = request.security("mock:perp:ETHUSD", "5", close)
plot(other, "ETH", display=display.data_window)
plotshape(show and ta.crossover(close, basis), "Cross", shape.triangleup, location.belowbar, color.green)
plotchar(close > basis + dev ? 1 : na, "Above", "*", location.abovebar, color.red)
bgcolor(close > basis + dev ? color.new(color.red, 85) : na)
alertcondition(ta.crossover(close, basis), "Cross up", "{{ticker}} crossed the basis")
if ta.crossunder(close, basis)
    alert("crossed down at " + str.tostring(close, "#.##"), alert.freq_once_per_bar_close)
if barstate.islast
    label.new(bar_index, high, str.tostring(close, "#.##"), style=label.style_label_down)
    line.new(bar_index - 10, basis[10], bar_index, basis, color=color.orange, extend=extend.right)
    box.new(bar_index - 5, basis + dev, bar_index, basis - dev, bgcolor=color.new(color.blue, 90))
    t = table.new(position.top_right, 2, 1)
    table.cell(t, 0, 0, "Basis")
    table.cell(t, 1, 0, str.tostring(basis, "#.##"))
    log.info("basis {0}", basis)
"""
"""Source of a tenant Pine indicator using every kind of output."""

_PINE_STRATEGY = """//@version=6
strategy("Pine Cross", overlay=true, initial_capital=10000)
fast = ta.ema(close, 5)
slow = ta.ema(close, 13)
if ta.crossover(fast, slow)
    strategy.entry("Long", strategy.long)
if ta.crossunder(fast, slow)
    strategy.close("Long")
plot(fast, "Fast")
plot(slow, "Slow")
"""
"""Source of a tenant Pine strategy."""

_PINE_FAILS = """//@version=6
indicator("Pine Fails")
log.warning("about to fail")
if bar_index == 30
    runtime.error("stopped on purpose")
plot(close)
"""
"""Source of a Pine indicator that stops with a runtime error."""


_PINE_IMPORT = {
    "files": [
        {
            "path": "pine/import_utils.pine",
            "source": '//@version=6\nlibrary("import_utils")\n'
            "export twice(float x) => 2 * x\n",
        },
        {
            "path": "pine/Doubled_Close.pine",
            "source": '//@version=6\nindicator("Doubled close")\n'
            "import me/import_utils/1 as u\nplot(u.twice(close))\n",
        },
        {"path": "pine/empty.pine", "source": "// nothing declared\n"},
        {"path": "pine/readme.txt", "source": "notes"},
    ]
}
"""An import of Pine files: a library, a script using it and failures."""


def _pine(script_id: str, kind: str, source: str, **extra: Any) -> Any:
    """Builds a Pine ``ScriptInput`` request body.

    Args:
        script_id: Tenant slug.
        kind: Script role.
        source: Pine source.
        **extra: Further fields.

    Returns:
        The body.
    """
    return _script(script_id, kind, source, language="pine", **extra)


_OWNER = "golden-a"
"""Token of the tenant that authors the scripts."""

_OTHER = "golden-b"
"""Token of another tenant."""


def _script(script_id: str, kind: str, source: str, **extra: Any) -> Any:
    """Builds a ``ScriptInput`` request body.

    Args:
        script_id: Tenant slug.
        kind: Script role.
        source: Python source.
        **extra: Further fields.

    Returns:
        The body.
    """
    return {
        "script_id": script_id,
        "kind": kind,
        "name": script_id.replace("-", " ").title(),
        "source": source,
        **extra,
    }


_RUN = {"instrument_id": "mock:perp:BTCUSD", "tf": "5m", "limit": 100}
"""Shared run settings of the script goldens."""

_BATCH = {
    **_RUN,
    "include_open": True,
    "runs": [
        {"script_id": "builtin:ema"},
        {"script_id": "builtin:ema-trend-long"},
        {"script_id": "builtin:nothing"},
        {"script_id": "my-ema"},
    ],
}
"""A batch mixing an indicator, a strategy, a missing and a tenant study."""

_RUST_BATCH = {
    **_RUN,
    "include_open": True,
    "runs": [
        {"script_id": "builtin:ichimoku"},
        {"script_id": "builtin:vwap"},
        {"script_id": "builtin:rsi", "inputs": {"upper": 80, "length": 9}},
        {"script_id": "builtin:pivot_points", "inputs": {"pivots_back": 3}},
        {"script_id": "builtin:zigzag"},
        {"script_id": "builtin:macd"},
        {"script_id": "builtin:vpsv"},
        {"script_id": "builtin:kc"},
    ],
}
"""A sample of the Rust built-ins (overlays, panes, levels, fills and
drawings), some under retired ids and inputs, which both services must
compute identically."""

SCRIPT_CASES: list[tuple[str, str, str, Any]] = [
    ("POST", "/v1/scripts", _OWNER, _script("my-ema", "indicator", _INDICATOR)),
    ("POST", "/v1/scripts", _OWNER, _script("my-ema", "indicator", _INDICATOR)),
    ("POST", "/v1/scripts", _OWNER, {"script_id": "x", "kind": "indicator"}),
    (
        "POST",
        "/v1/scripts",
        _OWNER,
        _script("Bad Id", "gadget", _INDICATOR, surprise=1),
    ),
    ("POST", "/v1/scripts", _OWNER, _script("wrong", "indicator", _STRATEGY)),
    ("POST", "/v1/scripts/validate", _OWNER, _script("x", "indicator", "def")),
    (
        "POST",
        "/v1/scripts/validate",
        _OWNER,
        _script("x", "indicator", _INDICATOR + "        x = [1,\n"),
    ),
    (
        "POST",
        "/v1/scripts/validate",
        _OWNER,
        _script(
            "x",
            "indicator",
            _INDICATOR.replace("on_bar(self, ctx)", "on_bar(self)"),
        ),
    ),
    (
        "POST",
        "/v1/scripts/validate",
        _OWNER,
        _script(
            "x",
            "indicator",
            _INDICATOR,
            libraries={"_hidden": {"script_id": "my-lib", "version": 1}},
        ),
    ),
    (
        "POST",
        "/v1/scripts/validate",
        _OWNER,
        _script("x", "indicator", _INDICATOR),
    ),
    ("POST", "/v1/scripts", _OWNER, _script("my-lib", "library", _LIBRARY)),
    (
        "POST",
        "/v1/scripts/validate",
        _OWNER,
        _script(
            "uses-lib",
            "indicator",
            _INDICATOR,
            libraries={"helpers": {"script_id": "my-lib", "version": 1}},
        ),
    ),
    (
        "POST",
        "/v1/scripts/validate",
        _OWNER,
        _script(
            "uses-ema",
            "indicator",
            _INDICATOR,
            libraries={"helpers": {"script_id": "my-ema", "version": 1}},
        ),
    ),
    (
        "POST",
        "/v1/scripts/validate",
        _OWNER,
        _script(
            "uses-missing",
            "indicator",
            _INDICATOR,
            libraries={"helpers": {"script_id": "my-lib", "version": 7}},
        ),
    ),
    (
        "POST",
        "/v1/scripts/my-ema/versions",
        _OWNER,
        _script("my-ema", "indicator", _INDICATOR, expected_version=9),
    ),
    (
        "POST",
        "/v1/scripts/my-ema/versions",
        _OWNER,
        _script("my-ema", "indicator", _INDICATOR + "\n", expected_version=1),
    ),
    (
        "POST",
        "/v1/scripts/my-ema/versions",
        _OWNER,
        _script("my-ema", "strategy", _STRATEGY, expected_version=2),
    ),
    (
        "POST",
        "/v1/scripts/my-ema/versions",
        _OWNER,
        _script("other", "indicator", _INDICATOR, expected_version=2),
    ),
    ("GET", "/v1/scripts", _OWNER, None),
    ("GET", "/v1/scripts?limit=1", _OWNER, None),
    ("GET", "/v1/scripts?limit=0", _OWNER, None),
    ("GET", "/v1/scripts", _OTHER, None),
    ("GET", "/v1/scripts/my-ema/versions", _OWNER, None),
    ("GET", "/v1/scripts/my-ema/versions/1", _OWNER, None),
    ("GET", "/v1/scripts/my-ema/versions/0", _OWNER, None),
    ("GET", "/v1/scripts/my-ema", _OTHER, None),
    ("POST", "/v1/scripts/my-ema/run", _OWNER, _RUN),
    ("POST", "/v1/scripts/my-lib/run", _OWNER, _RUN),
    (
        "POST",
        "/v1/scripts",
        _OWNER,
        _script("declared", "indicator", _INDICATOR, declared=True),
    ),
    (
        "POST",
        "/v1/scripts/import",
        _OWNER,
        {"files": [{"path": "pkg/ema.py", "source": _INDICATOR}]},
    ),
    (
        "POST",
        "/v1/scripts/import",
        _OWNER,
        {"files": [{"path": "notes.txt", "source": "hello"}]},
    ),
    ("POST", "/v1/scripts/import", _OWNER, {"files": []}),
    ("POST", "/v1/scripts", _OWNER, _script("my-strat", "strategy", _STRATEGY)),
    (
        "POST",
        "/v1/strategy-activations",
        _OWNER,
        {
            "script_id": "my-strat",
            "instrument_ids": ["mock:perp:BTCUSD"],
            "tf": "5m",
            "mode": "PAPER",
        },
    ),
    ("POST", "/v1/scripts", _OWNER, _script("my-filter", "filter", _FILTER)),
    ("POST", "/v1/scripts/my-filter/scan", _OWNER, {"venue": "mock"}),
    ("GET", "/v1/strategy-activations", _OWNER, None),
    ("POST", "/v1/scripts/builtin:ema/run", _OWNER, _RUN),
    ("POST", "/v1/scripts/run-batch", _OWNER, _BATCH),
    ("POST", "/v1/scripts/builtin:supertrend/run", _OWNER, _RUN),
    (
        "POST",
        "/v1/scripts/builtin:rust-macd/run",
        _OWNER,
        {**_RUN, "inputs": {"fast": 8}},
    ),
    (
        "POST",
        "/v1/scripts/builtin:bollinger_bands/run",
        _OWNER,
        {**_RUN, "inputs": {"length": 10, "basis_color": "#ffffff"}},
    ),
    ("POST", "/v1/scripts/run-batch", _OWNER, _RUST_BATCH),
    ("GET", "/v1/scripts/catalog?kind=indicator", _OWNER, None),
    ("DELETE", "/v1/scripts/my-ema", _OWNER, None),
    ("GET", "/v1/scripts/my-ema", _OWNER, None),
    ("DELETE", "/v1/scripts/my-ema", _OWNER, None),
    ("GET", "/v1/scripts/my-ema/versions/2", _OWNER, None),
    ("POST", "/v1/scripts", _OWNER, _script("my-ema", "indicator", _INDICATOR)),
    (
        "POST",
        "/v1/scripts/validate",
        _OWNER,
        _pine(
            "x", "indicator", '//@version=6\nindicator("x")\nplot(close +)\n'
        ),
    ),
    (
        "POST",
        "/v1/scripts/validate",
        _OWNER,
        _pine("x", "indicator", _PINE_STRATEGY),
    ),
    (
        "POST",
        "/v1/scripts/validate",
        _OWNER,
        _pine("x", "indicator", _PINE_BANDS),
    ),
    (
        "POST",
        "/v1/scripts/validate",
        _OWNER,
        _pine("x", "indicator", _PINE_FAILS, modules={"helper": "x = 1"}),
    ),
    (
        "POST",
        "/v1/scripts",
        _OWNER,
        _pine("pine-utils", "library", _PINE_LIBRARY),
    ),
    (
        "POST",
        "/v1/scripts/validate",
        _OWNER,
        _pine("x", "indicator", _PINE_BANDS),
    ),
    (
        "POST",
        "/v1/scripts",
        _OWNER,
        _pine("pine-bands", "indicator", _PINE_BANDS),
    ),
    ("GET", "/v1/scripts/pine-bands", _OWNER, None),
    ("POST", "/v1/scripts/pine-bands/run", _OWNER, _RUN),
    (
        "POST",
        "/v1/scripts/pine-bands/run",
        _OWNER,
        {**_RUN, "include_open": True, "inputs": {"length": 10, "src": "hl2"}},
    ),
    ("POST", "/v1/scripts/pine-utils/run", _OWNER, _RUN),
    ("POST", "/v1/scripts/pine-bands/run", _OTHER, _RUN),
    (
        "POST",
        "/v1/scripts",
        _OWNER,
        _pine("pine-cross", "strategy", _PINE_STRATEGY),
    ),
    ("POST", "/v1/scripts/pine-cross/run", _OWNER, _RUN),
    (
        "POST",
        "/v1/scripts/pine-cross/run",
        _OWNER,
        {
            **_RUN,
            "strategy_properties": {
                "initial_capital": 5000,
                "commission_type": "percent",
                "commission_value": 0.1,
            },
        },
    ),
    (
        "POST",
        "/v1/scripts/pine-cross/run",
        _OWNER,
        {**_RUN, "benchmark_instrument": "mock:perp:ETHUSD"},
    ),
    (
        "POST",
        "/v1/scripts/run-batch",
        _OWNER,
        {
            **_RUN,
            "persist": True,
            "runs": [
                {"script_id": "pine-cross"},
                {"script_id": "pine-cross"},
            ],
        },
    ),
    ("POST", "/v1/scripts/import", _OWNER, _PINE_IMPORT),
    ("POST", "/v1/scripts/import", _OWNER, _PINE_IMPORT),
    ("POST", "/v1/scripts/doubled-close/run", _OWNER, _RUN),
    (
        "POST",
        "/v1/scripts",
        _OWNER,
        _pine("pine-fails", "indicator", _PINE_FAILS),
    ),
    ("POST", "/v1/scripts/pine-fails/run", _OWNER, _RUN),
    (
        "POST",
        "/v1/scripts/run-batch",
        _OWNER,
        {
            **_RUN,
            "include_open": True,
            "runs": [
                {"script_id": "pine-bands"},
                {"script_id": "pine-fails"},
                {"script_id": "builtin:ema"},
            ],
        },
    ),
]
"""Script API requests in order: method, path, token and JSON body."""


def _held(step: int, index: int) -> dict[str, int]:
    """Names the etag a patch step holds.

    Args:
        step: Earlier patch step whose response sent the result.
        index: Study index in that response.

    Returns:
        A placeholder each service replaces with its own etag.
    """
    return {"step": step, "index": index}


def _live(*runs: dict[str, Any]) -> dict[str, Any]:
    """Builds a live one-minute batch of the DEMO perpetual.

    Args:
        *runs: Study entries.

    Returns:
        The batch body.
    """
    return {
        "instrument_id": "mock:perp:BTCUSD",
        "tf": "1m",
        "limit": 60,
        "include_open": True,
        "runs": list(runs),
    }


PATCH_STEPS: list[tuple[int, str, str, Any]] = [
    (
        0,
        _OWNER,
        "/v1/scripts/run-batch",
        _live(
            {"script_id": "builtin:ema"},
            {"script_id": "builtin:bollinger_bands"},
            {"script_id": "builtin:nothing"},
        ),
    ),
    (
        0,
        _OWNER,
        "/v1/scripts/run-batch",
        _live(
            {"script_id": "builtin:ema", "base_etag": _held(0, 0)},
            {"script_id": "builtin:bollinger_bands", "base_etag": _held(0, 1)},
            {"script_id": "builtin:nothing", "base_etag": "0" * 32},
        ),
    ),
    (
        20_000,
        _OWNER,
        "/v1/scripts/run-batch",
        _live(
            {"script_id": "builtin:ema", "base_etag": _held(1, 0)},
            {"script_id": "builtin:bollinger_bands", "base_etag": _held(1, 1)},
        ),
    ),
    (
        60_000,
        _OWNER,
        "/v1/scripts/run-batch",
        _live(
            {"script_id": "builtin:ema", "base_etag": _held(2, 0)},
            {"script_id": "builtin:bollinger_bands", "base_etag": _held(2, 1)},
        ),
    ),
    (
        0,
        _OTHER,
        "/v1/scripts/run-batch",
        _live(
            {"script_id": "builtin:ema", "base_etag": _held(2, 0)},
            {"script_id": "builtin:bollinger_bands", "base_etag": "0" * 32},
        ),
    ),
    (
        30_000,
        _OWNER,
        "/v1/scripts/run-batch/stream",
        _live(
            {"script_id": "builtin:ema", "base_etag": _held(3, 0)},
            {"script_id": "builtin:bollinger_bands", "base_etag": _held(3, 1)},
            {"script_id": "builtin:ema", "inputs": {"length": 5}},
        ),
    ),
    (
        0,
        _OWNER,
        "/v1/scripts/run-batch",
        _live({"script_id": "builtin:ema", "base_etag": "0" * 31}),
    ),
]
"""Batch patch steps in order after the cases: clock advance in ms, token,
path and body. ``base_etag`` placeholders name the step and study index of
the result the client holds; each service substitutes the etag it sent.
"""


def _substitute(body: Any, etags: list[list[str | None]]) -> Any:
    """Replaces held-etag placeholders with the etags a service sent.

    Args:
        body: Batch body with placeholders.
        etags: Etags of each earlier step by study index.

    Returns:
        The body to send.
    """
    runs = []
    for run in body["runs"]:
        held = run.get("base_etag")
        runs.append(
            {**run, "base_etag": etags[held["step"]][held["index"]]}
            if isinstance(held, dict)
            else run
        )
    return {**body, "runs": runs}


def _strip(value: Any) -> Any:
    """Drops ``created_at_ms``, ``etag`` and ``run_id`` from a body.

    Args:
        value: Decoded JSON.

    Returns:
        The value without those keys, at any depth. ``run_id`` is
        freshly generated per persisted run, so a recorded body cannot
        name one.
    """
    if isinstance(value, dict):
        return {
            key: _strip(item)
            for key, item in value.items()
            if key not in {"created_at_ms", "etag", "trace_id", "run_id"}
        }
    if isinstance(value, list):
        return [_strip(item) for item in value]
    return value


_WL = "wl_000000000000000"
"""Prefix of the pinned watchlist ids (``wl_0000000000000001``, ...)."""

_BTC = "mock:perp:BTCUSD"
_ETH = "mock:perp:ETHUSD"
_SOL = "mock:perp:SOLUSD"

WATCHLIST_CASES: list[tuple[str, str, str | None, Any]] = [
    ("GET", "/v1/watchlists", _OWNER, None),
    ("GET", "/v1/watchlists", None, None),
    ("POST", "/v1/watchlists", _OWNER, {"name": "  Majors "}),
    (
        "POST",
        "/v1/watchlists",
        _OWNER,
        {
            "name": "Sectioned",
            "sections": [
                {"instrument_ids": [_BTC]},
                {"section_id": "alts", "title": " Alts ", "collapsed": True},
                {"title": "Later", "instrument_ids": [_SOL]},
            ],
        },
    ),
    ("GET", f"/v1/watchlists/{_WL}1", _OWNER, None),
    ("GET", f"/v1/watchlists/{_WL}1", _OTHER, None),
    ("GET", f"/v1/watchlists/{_WL}9", _OWNER, None),
    ("POST", f"/v1/watchlists/{_WL}1/items", _OWNER, {"instrument_id": _BTC}),
    ("POST", f"/v1/watchlists/{_WL}1/items", _OWNER, {"instrument_id": _BTC}),
    (
        "POST",
        f"/v1/watchlists/{_WL}2/items",
        _OWNER,
        {"instrument_id": _ETH, "section_id": "alts"},
    ),
    (
        "POST",
        f"/v1/watchlists/{_WL}2/items",
        _OWNER,
        {"instrument_id": _ETH, "section_id": "nope"},
    ),
    ("POST", f"/v1/watchlists/{_WL}2/items", _OWNER, {"instrument_id": "BTC"}),
    ("POST", f"/v1/watchlists/{_WL}9/items", _OWNER, {"instrument_id": _BTC}),
    ("PUT", f"/v1/watchlists/{_WL}1", _OWNER, {"name": "Core"}),
    ("PUT", f"/v1/watchlists/{_WL}1", _OWNER, {"name": "X", "revision": 1}),
    (
        "PUT",
        f"/v1/watchlists/{_WL}1",
        _OWNER,
        {
            "name": "Core",
            "revision": 3,
            "sections": [
                {"section_id": "s2", "instrument_ids": [_ETH]},
                {"title": "Coins", "instrument_ids": [_BTC]},
            ],
        },
    ),
    ("PUT", f"/v1/watchlists/{_WL}1", _OWNER, {"name": "   "}),
    ("PUT", f"/v1/watchlists/{_WL}1", _OWNER, {"name": "L", "sections": []}),
    (
        "PUT",
        f"/v1/watchlists/{_WL}1",
        _OWNER,
        {"name": "L", "sections": [{"section_id": "bad id"}]},
    ),
    (
        "PUT",
        f"/v1/watchlists/{_WL}1",
        _OWNER,
        {"name": "L", "sections": [{"section_id": "a"}, {"section_id": "a"}]},
    ),
    (
        "PUT",
        f"/v1/watchlists/{_WL}1",
        _OWNER,
        {"name": "L", "sections": [{"title": "t" * 65}]},
    ),
    (
        "PUT",
        f"/v1/watchlists/{_WL}1",
        _OWNER,
        {"name": "L", "sections": [{}, {"title": " "}]},
    ),
    (
        "PUT",
        f"/v1/watchlists/{_WL}1",
        _OWNER,
        {"name": "L", "sections": [{"instrument_ids": [_BTC, "x:y:z"]}]},
    ),
    (
        "PUT",
        f"/v1/watchlists/{_WL}1",
        _OWNER,
        {
            "name": "L",
            "sections": [
                {"instrument_ids": [_BTC]},
                {"title": "Dup", "instrument_ids": [_BTC]},
            ],
        },
    ),
    (
        "DELETE",
        f"/v1/watchlists/{_WL}1/items?instrument_id={_BTC}",
        _OWNER,
        None,
    ),
    (
        "DELETE",
        f"/v1/watchlists/{_WL}1/items?instrument_id={_BTC}",
        _OWNER,
        None,
    ),
    ("GET", "/v1/watchlists", _OWNER, None),
    ("GET", "/v1/watchlists", _OTHER, None),
    ("DELETE", f"/v1/watchlists/{_WL}2", _OTHER, None),
    ("DELETE", f"/v1/watchlists/{_WL}2", _OWNER, None),
    ("DELETE", f"/v1/watchlists/{_WL}2", _OWNER, None),
    ("GET", "/v1/watchlists", _OWNER, None),
]
"""Watchlist requests in order: method, path, token and JSON body."""


def build_watchlists() -> dict[str, object]:
    """Records the watchlist API with pinned ids and a fixed clock.

    Returns:
        ``{"now_ms", "tokens", "cases"}``.
    """
    tokens = f"{_OWNER}:tenant-a:user-a,{_OTHER}:tenant-b:user-b"
    settings = config.Settings.from_env(
        {
            "JOSEPH_ENABLED_VENUES": "mock",
            "JOSEPH_DEMO_ONLY": "true",
            "JOSEPH_DATABASE_URL": "sqlite://",
            "JOSEPH_TRADE_RECORDING": "false",
            "JOSEPH_STRATEGY_ACTIVATIONS_ENABLED": "false",
            "JOSEPH_SCRIPT_RUNTIME": "disabled",
            "JOSEPH_SCRIPT_PLUGIN_PACKAGES": "none",
            "JOSEPH_DEV_TOKENS": tokens,
        }
    )
    now_ms = DEMO_CLOCKS["in_session"]
    numbers = itertools.count(1)
    cases = []
    with mock.patch.object(
        watchlist_service,
        "new_watchlist_id",
        lambda: f"{_WL}{next(numbers)}",
    ):
        container = bootstrap.build_container(
            settings, clock=clock.ManualClock(now_ms)
        )
        app = bootstrap.create_application(container)
        with testclient.TestClient(app) as client:
            for method, path, token, body in WATCHLIST_CASES:
                headers = {} if token is None else {"Authorization": f"Bearer {token}"}
                response = client.request(
                    method, path, headers=headers, json=body
                )
                recorded: dict[str, object] = {"status": response.status_code}
                if response.content:
                    recorded["body"] = _strip(response.json())
                cases.append(
                    {
                        "method": method,
                        "path": path,
                        "token": token,
                        "request": body,
                        **recorded,
                    }
                )
    return {"now_ms": now_ms, "tokens": tokens, "cases": cases}

_SCREEN_PINE = """//@version=6
indicator("RSI screen")
length = input.int(14, "Length", minval=1)
r = ta.rsi(close, length)
plot(r, "RSI")
plot(ta.sma(r, 5), "RSI MA", display = display.data_window + display.pine_screener)
plot(close, "Close", display = display.all - display.pine_screener)
alertcondition(ta.crossover(r, 50), "RSI up", "RSI crossed above 50")
"""
"""A generic Pine study read by the screener goldens."""

_SJ = "0" * 31
"""Prefix of the pinned screen job ids (``...0001``, ``...0002``, ...)."""

_SS = "ss_000000000000000"
"""Prefix of the pinned screener setup ids."""

_SCREEN = {
    "universe": {"kind": "preset", "preset_id": "demo-all"},
    "columns": [
        {"column_id": "rsi", "script_id": "builtin:rsi", "tf": "1h"},
        {
            "column_id": "rsi_ma",
            "script_id": "rsi-screen",
            "tf": "1h",
            "plot": "RSI MA",
            "title": "RSI MA",
        },
        {
            "column_id": "rsi_up",
            "script_id": "rsi-screen",
            "tf": "1h",
            "alertcondition": "RSI up",
        },
        {
            "column_id": "fast",
            "script_id": "builtin:ema",
            "inputs": {"length": 9},
            "tf": "15m",
        },
        {"column_id": "liquid", "script_id": "builtin:liquidity-qualification"},
    ],
    "filters": [{"column": "price", "op": "above", "value": 0}],
}
"""A preset screen with built-in, Pine plot, Pine alert and Filter columns."""

_SCREEN_FILTERED = {
    "universe": {"kind": "watchlist", "watchlist_id": f"{_WL}1"},
    "columns": [
        {"column_id": "rsi", "script_id": "builtin:rsi", "tf": "1h"},
        {
            "column_id": "rsi_ma",
            "script_id": "rsi-screen",
            "tf": "1h",
            "plot": "RSI MA",
        },
        {
            "column_id": "up",
            "script_id": "rsi-screen",
            "tf": "15m",
            "alertcondition": "RSI up",
        },
    ],
    "filters": [
        {"column": "perf_1y", "op": "between", "value": -100, "value2": 1000},
        {"column": "up", "op": "crossed_above", "value": 0.5, "within": 20},
        {
            "column": "rsi",
            "op": "crossed_above",
            "against": "rsi_ma",
            "within": 20,
        },
        {
            "column": "rsi",
            "op": "crossed_below",
            "value": 50,
            "within": 20,
            "closed": True,
        },
    ],
    "history_bars": 120,
}
"""A watchlist screen with cross filters and an unknown instrument."""


def _bad(**changes: Any) -> dict[str, Any]:
    """Builds a screen that breaks one rule.

    Args:
        **changes: Top-level fields to replace in ``_SCREEN``.

    Returns:
        The screen.
    """
    return {**_SCREEN, **changes}


def _column(**fields: Any) -> dict[str, Any]:
    """Builds a screen with one value column.

    Args:
        **fields: The column.

    Returns:
        The screen.
    """
    return _bad(columns=[fields])


def _filter(**fields: Any) -> dict[str, Any]:
    """Builds a screen with one filter.

    Args:
        **fields: The filter.

    Returns:
        The screen.
    """
    return _bad(filters=[fields])


_REFUSED_SCREENS = [
    _bad(universe={"kind": "watchlist"}),
    _bad(universe={"kind": "watchlist", "watchlist_id": "x", "query": "b"}),
    _bad(universe={"kind": "preset"}),
    _bad(universe={"kind": "preset", "preset_id": "p", "venue": "mock"}),
    _bad(universe={"kind": "venue"}),
    _bad(universe={"kind": "venue", "venue": "mock", "preset_id": "p"}),
    _bad(universe={"kind": "venue", "venue": "mock", "query": "q" * 121}),
    _bad(max_symbols=0),
    _bad(history_bars=49),
    _bad(
        columns=[
            {"column_id": f"c{index}", "script_id": "builtin:rsi"}
            for index in range(16)
        ]
    ),
    _column(column_id="Bad", script_id="builtin:rsi"),
    _column(column_id="price", script_id="builtin:rsi"),
    _bad(
        columns=[
            {"column_id": "a", "script_id": "builtin:rsi"},
            {"column_id": "a", "script_id": "builtin:ema"},
        ]
    ),
    _column(column_id="a", script_id="Bad id"),
    _column(column_id="a", script_id="my", version=0),
    _column(column_id="a", script_id="builtin:rsi", plot="RSI", alertcondition="x"),
    _column(column_id="a", script_id="builtin:rsi", plot=""),
    _column(column_id="a", script_id="builtin:rsi", alertcondition="x" * 65),
    _column(column_id="a", script_id="builtin:rsi", title="t" * 65),
    _bad(filters=[{"column": "price", "op": "above", "value": 1}] * 21),
    _filter(column="nope", op="above", value=1),
    _filter(column="price", op="between", against="rsi"),
    _filter(column="price", op="outside", value=1),
    _filter(column="price", op="between", value=2, value2=1),
    _filter(column="price", op="above", value=1, value2=2),
    _filter(column="price", op="above"),
    _filter(column="price", op="above", value=1, against="rsi"),
    _filter(column="price", op="below", against="nope"),
    _filter(column="rsi", op="crossed_above", value=50, within=21),
    _filter(column="rsi", op="above", value=50, within=2),
    _column(column_id="a", script_id="nope"),
    _column(column_id="a", script_id="builtin:rsi", inputs={"nothing": 1}),
    _column(column_id="a", script_id="builtin:price", plot="x"),
    _bad(universe={"kind": "watchlist", "watchlist_id": f"{_WL}9"}),
    _bad(universe={"kind": "preset", "preset_id": "x"}),
    _bad(universe={"kind": "venue", "venue": "binance"}),
]
"""Screens each service refuses, one broken rule each, in check order."""

SCREEN_CASES: list[tuple[str, str, str | None, Any]] = [
    ("GET", "/v1/screener/presets", _OWNER, None),
    ("GET", "/v1/screener/presets", None, None),
    ("GET", "/v1/screener/outputs?script_id=builtin:rsi", _OWNER, None),
    (
        "POST",
        "/v1/scripts",
        _OWNER,
        _pine("rsi-screen", "indicator", _SCREEN_PINE),
    ),
    ("GET", "/v1/screener/outputs?script_id=rsi-screen", _OWNER, None),
    (
        "GET",
        "/v1/screener/outputs?script_id=rsi-screen&version=1",
        _OWNER,
        None,
    ),
    ("GET", "/v1/screener/outputs?script_id=nope", _OWNER, None),
    (
        "POST",
        "/v1/watchlists",
        _OWNER,
        {
            "name": "Screen me",
            "sections": [
                {
                    "instrument_ids": [
                        "mock:perp:BTCUSD",
                        "mock:perp:NOPEUSD",
                        "mock:perp:ETHUSD",
                        "mock:stock:ACME",
                    ]
                }
            ],
        },
    ),
    ("POST", "/v1/screens", _OWNER, _SCREEN),
    ("WAIT", f"/v1/screens/{_SJ}1", _OWNER, None),
    ("GET", f"/v1/screens/{_SJ}1", _OTHER, None),
    ("POST", f"/v1/screens/{_SJ}1/retry", _OWNER, None),
    ("POST", f"/v1/screens/{_SJ}1/cancel", _OWNER, None),
    ("POST", "/v1/screens", _OWNER, _SCREEN_FILTERED),
    ("WAIT", f"/v1/screens/{_SJ}2", _OWNER, None),
    ("POST", f"/v1/screens/{_SJ}2/retry", _OWNER, None),
    ("WAIT", f"/v1/screens/{_SJ}2", _OWNER, None),
    (
        "POST",
        "/v1/screens",
        _OWNER,
        {
            "universe": {
                "kind": "venue",
                "venue": "mock",
                "market_type": "perp",
            },
            "order_by": "turnover",
            "max_symbols": 2,
            "filters": [
                {
                    "column": "perf_1m",
                    "op": "outside",
                    "value": -1,
                    "value2": 1,
                },
                {"column": "change_pct", "op": "not_equal", "value": 0},
                {"column": "price", "op": "at_most", "value": 5000},
            ],
        },
    ),
    ("WAIT", f"/v1/screens/{_SJ}3", _OWNER, None),
    ("GET", "/v1/screens/missing", _OWNER, None),
    *(("POST", "/v1/screens", _OWNER, body) for body in _REFUSED_SCREENS),
    ("GET", "/v1/screener-setups", _OWNER, None),
    (
        "POST",
        "/v1/screener-setups",
        _OWNER,
        {
            "name": "  Momentum ",
            "screen": _SCREEN_FILTERED,
            "view": {
                "sort_column": "rsi",
                "hidden": ["volume"],
                "mode": "pine",
            },
        },
    ),
    (
        "POST",
        "/v1/screener-setups",
        _OWNER,
        {"name": "Plain", "screen": _SCREEN},
    ),
    ("GET", f"/v1/screener-setups/{_SS}1", _OWNER, None),
    ("GET", f"/v1/screener-setups/{_SS}1", _OTHER, None),
    (
        "PUT",
        f"/v1/screener-setups/{_SS}1",
        _OWNER,
        {"name": "Renamed", "screen": _SCREEN, "revision": 1},
    ),
    (
        "PUT",
        f"/v1/screener-setups/{_SS}1",
        _OWNER,
        {"name": "Stale", "screen": _SCREEN, "revision": 1},
    ),
    (
        "PUT",
        f"/v1/screener-setups/{_SS}1",
        _OWNER,
        {"name": " ", "screen": _SCREEN},
    ),
    (
        "PUT",
        f"/v1/screener-setups/{_SS}1",
        _OWNER,
        {"name": "V", "screen": _SCREEN, "view": {"hidden": ["nope"]}},
    ),
    (
        "PUT",
        f"/v1/screener-setups/{_SS}1",
        _OWNER,
        {"name": "V", "screen": _SCREEN, "view": {"hidden": ["price"] * 26}},
    ),
    (
        "PUT",
        f"/v1/screener-setups/{_SS}1",
        _OWNER,
        {"name": "V", "screen": _bad(max_symbols=0)},
    ),
    (
        "PUT",
        f"/v1/screener-setups/{_SS}9",
        _OWNER,
        {"name": "V", "screen": _SCREEN},
    ),
    ("DELETE", f"/v1/screener-setups/{_SS}2", _OWNER, None),
    ("DELETE", f"/v1/screener-setups/{_SS}2", _OWNER, None),
    ("GET", "/v1/screener-setups", _OWNER, None),
    ("GET", "/v1/screener-setups", _OTHER, None),
]
"""Screener requests in order: method (``WAIT`` polls a screen until it
ends and records its final state), path, token and JSON body."""


def _wait(
    client: testclient.TestClient, path: str, headers: dict[str, str]
) -> httpx.Response:
    """Polls a screen until it is neither pending nor running.

    Args:
        client: Test client.
        path: Screen path.
        headers: Request headers.

    Returns:
        The last response.
    """
    response = client.get(path, headers=headers)
    for _ in range(6000):
        if response.json().get("status") not in {"pending", "running"}:
            break
        time.sleep(0.05)
        response = client.get(path, headers=headers)
    return response


def build_screener() -> dict[str, object]:
    """Records the screener API on the DEMO venue in the XNYS session.

    Screen jobs, setups and watchlists get pinned ids; the clock is fixed.

    Returns:
        ``{"now_ms", "tokens", "cases"}``.
    """
    tokens = f"{_OWNER}:tenant-a:user-a,{_OTHER}:tenant-b:user-b"
    settings = config.Settings.from_env(
        {
            "JOSEPH_ENABLED_VENUES": "mock",
            "JOSEPH_DEMO_ONLY": "true",
            "JOSEPH_DATABASE_URL": "sqlite://",
            "JOSEPH_TRADE_RECORDING": "false",
            "JOSEPH_STRATEGY_ACTIVATIONS_ENABLED": "false",
            "JOSEPH_SCRIPT_RUNTIME": "disabled",
            "JOSEPH_SCRIPT_PLUGIN_PACKAGES": "none",
            "JOSEPH_SCRIPT_PROCESSES": "0",
            "JOSEPH_DEV_TOKENS": tokens,
        }
    )
    now_ms = DEMO_CLOCKS["in_session"]
    lists = itertools.count(1)
    jobs = itertools.count(1)
    saved = itertools.count(1)
    cases = []
    with (
        mock.patch.object(
            watchlist_service,
            "new_watchlist_id",
            lambda: f"{_WL}{next(lists)}",
        ),
        mock.patch.object(
            screening_service, "new_job_id", lambda: f"{next(jobs):032d}"
        ),
        mock.patch.object(
            screener_setups, "new_setup_id", lambda: f"{_SS}{next(saved)}"
        ),
    ):
        container = bootstrap.build_container(
            settings, clock=clock.ManualClock(now_ms)
        )
        app = bootstrap.create_application(container)
        with testclient.TestClient(app) as client:
            for method, path, token, body in SCREEN_CASES:
                headers = (
                    {} if token is None else {"Authorization": f"Bearer {token}"}
                )
                if method == "WAIT":
                    response = _wait(client, path, headers)
                else:
                    response = client.request(
                        method, path, headers=headers, json=body
                    )
                recorded: dict[str, object] = {"status": response.status_code}
                if response.content:
                    recorded["body"] = _strip(response.json())
                cases.append(
                    {
                        "method": method,
                        "path": path,
                        "token": token,
                        "request": body,
                        **recorded,
                    }
                )
    return {"now_ms": now_ms, "tokens": tokens, "cases": cases}


def build_scripts() -> dict[str, object]:
    """Records the scripts API on the DEMO venue in the XNYS session.

    Returns:
        ``{"now_ms", "tokens", "cases", "catalog", "stream"}``.
    """
    tokens = f"{_OWNER}:tenant-a:user-a,{_OTHER}:tenant-b:user-b"
    settings = config.Settings.from_env(
        {
            "JOSEPH_ENABLED_VENUES": "mock",
            "JOSEPH_DEMO_ONLY": "true",
            "JOSEPH_DATABASE_URL": "sqlite://",
            "JOSEPH_TRADE_RECORDING": "false",
            "JOSEPH_STRATEGY_ACTIVATIONS_ENABLED": "false",
            "JOSEPH_SCRIPT_RUNTIME": "disabled",
            # The classic plugin entry point belongs to the recorded
            # catalog; the Rust replay loads the plugins the same way.
            "JOSEPH_SCRIPT_PLUGIN_PACKAGES": "*",
            "JOSEPH_DEV_TOKENS": tokens,
        }
    )
    now_ms = DEMO_CLOCKS["in_session"]
    manual = clock.ManualClock(now_ms)
    container = bootstrap.build_container(settings, clock=manual)
    app = bootstrap.create_application(container)
    cases = []
    with testclient.TestClient(app) as client:
        for method, path, token, body in SCRIPT_CASES:
            response = client.request(
                method,
                path,
                headers={"Authorization": f"Bearer {token}"},
                json=body,
            )
            recorded: dict[str, object] = {"status": response.status_code}
            if response.content:
                recorded["body"] = _strip(response.json())
            cases.append(
                {
                    "method": method,
                    "path": path,
                    "token": token,
                    "request": body,
                    **recorded,
                }
            )
        owner = {"Authorization": f"Bearer {_OWNER}"}
        catalog = client.get("/v1/scripts/catalog", headers=owner)
        catalog.raise_for_status()
        listed = {script["script_id"] for script in catalog.json()["scripts"]}
        if "builtin:supertrend" not in listed:
            raise SystemExit(
                "the Rust built-ins did not load: record with the market "
                "engine's rust extra (uv sync --extra rust)"
            )
        stream = client.post(
            "/v1/scripts/run-batch/stream", headers=owner, json=_BATCH
        )
        stream.raise_for_status()
        frames = [json.loads(line) for line in stream.text.splitlines()]
        patches = _record_patches(client, manual)
    frames.sort(key=lambda frame: frame["index"])
    return {
        "now_ms": now_ms,
        "tokens": tokens,
        "cases": cases,
        "catalog": catalog.json(),
        "stream": {
            "request": _BATCH,
            "content_type": stream.headers["content-type"],
            "frames": _strip(frames),
        },
        "patches": patches,
    }


def _record_patches(
    client: testclient.TestClient, manual: clock.ManualClock
) -> list[dict[str, object]]:
    """Records the batch patch steps, advancing the service clock.

    Args:
        client: Client of the running application.
        manual: Its clock.

    Returns:
        Each step with its status and, without etags, its body (batches)
        or its frames sorted by index (streams).
    """
    etags: list[list[str | None]] = []
    steps: list[dict[str, object]] = []
    for advance_ms, token, path, body in PATCH_STEPS:
        manual.advance(advance_ms)
        response = client.post(
            path,
            headers={"Authorization": f"Bearer {token}"},
            json=_substitute(body, etags),
        )
        step: dict[str, object] = {
            "advance_ms": advance_ms,
            "token": token,
            "path": path,
            "request": body,
            "status": response.status_code,
        }
        if path.endswith("/stream"):
            frames = sorted(
                (json.loads(line) for line in response.text.splitlines()),
                key=lambda frame: frame["index"],
            )
            entries = [frame["entry"] for frame in frames]
            step["frames"] = _strip(frames)
        else:
            entries = response.json().get("results", [])
            step["body"] = _strip(response.json())
        etags.append([entry.get("etag") for entry in entries])
        steps.append(step)
    return steps


_REPLY_HEAD = (
    "from joseph_script import Indicator\n\n\nclass Probe(Indicator):\n"
    "    def on_bar(self, ctx):\n"
)
"""Source lines 1-5 of the reply scripts; their body starts on line 6."""

_REPLY_SCRIPTS: list[tuple[str, str, str]] = [
    (
        "runtime-error",
        "indicator",
        _REPLY_HEAD + "        print('bar', ctx.bar_index)\n"
        "        if ctx.bar_index == 2:\n"
        "            raise ValueError('third bar ü')\n",
    ),
    (
        "sdk-error",
        "indicator",
        _REPLY_HEAD + "        ctx.plot('x', ctx.sma(length=-1))\n",
    ),
    (
        "entry-error",
        "filter",
        (
            "from joseph_script import Filter\n\n\nclass Probe(Filter):\n"
            "    def matches(self, ctx):\n        return 1\n"
        ),
    ),
    (
        "compile-error",
        "indicator",
        "x = (\n",
    ),
    (
        "printing",
        "indicator",
        _REPLY_HEAD + "        print('close', ctx.bar['close'])\n"
        "        ctx.plot('Close', ctx.bar['close'])\n",
    ),
    (
        "console-limits",
        "indicator",
        _REPLY_HEAD + "        print('x' * 150)\n        print('y' * 2500)\n",
    ),
]
"""Tenant scripts whose real worker replies the host must read alike."""

_GOOD_DIAGNOSTIC = {
    "severity": "error",
    "message": "ValueError: boom",
    "line": 3,
    "column": 2,
}
"""A minimal valid diagnostic for the hand-made replies."""

_RAW_REPLIES: list[tuple[str, str, int]] = [
    (
        "filtered-diagnostics",
        json.dumps(
            {
                "ok": False,
                "error": "ValueError: boom",
                "diagnostics": [
                    _GOOD_DIAGNOSTIC,
                    {**_GOOD_DIAGNOSTIC, "line": 0},
                    {**_GOOD_DIAGNOSTIC, "line": True},
                    {**_GOOD_DIAGNOSTIC, "column": 1.0},
                    {**_GOOD_DIAGNOSTIC, "severity": "fatal"},
                    {**_GOOD_DIAGNOSTIC, "message": "m" * 1001},
                    {**_GOOD_DIAGNOSTIC, "code": "c" * 65},
                    {**_GOOD_DIAGNOSTIC, "end_line": 0},
                    {**_GOOD_DIAGNOSTIC, "extra": 1},
                    {key: _GOOD_DIAGNOSTIC[key] for key in ("message", "line")},
                    "text",
                    *[{**_GOOD_DIAGNOSTIC, "line": n} for n in range(4, 30)],
                ],
                "console": {"lines": ["x"] * 201, "truncated": False},
            }
        ),
        1,
    ),
    (
        "bad-console-line",
        json.dumps(
            {
                "ok": False,
                "error": "E",
                "diagnostics": [],
                "console": {"lines": ["z" * 2001], "truncated": True},
            }
        ),
        1,
    ),
    (
        "console-extra-field",
        json.dumps(
            {
                "ok": False,
                "error": "E",
                "diagnostics": [],
                "console": {"lines": [], "truncated": False, "more": 1},
            }
        ),
        1,
    ),
    (
        "diagnostics-not-a-list",
        json.dumps({"ok": False, "error": "E", "diagnostics": {"a": 1}}),
        1,
    ),
    ("old-worker-error", '{"ok": false, "error": "ValueError: boom"}', 1),
    ("non-text-error", '{"ok": false, "error": {"a": 1}}', 1),
    ("null-error", '{"ok": false, "error": null, "diagnostics": []}', 1),
    ("long-error", json.dumps({"ok": False, "error": "e" * 500}), 1),
    ("ok-but-failed-status", '{"ok": true, "result": {}}', 1),
    ("ok-not-boolean", '{"ok": 1, "result": {}}', 0),
    ("result-not-object", '{"ok": true, "result": []}', 0),
    ("not-an-object", "[1, 2]", 0),
    ("not-json", "plain text", 0),
    ("nan-constant", '{"ok": true, "result": {"x": NaN}}', 0),
    ("lone-surrogate", '{"ok": true, "result": {"x": "\\ud800"}}', 0),
    ("empty", "", 0),
    (
        "success",
        '{"ok": true, "result": '
        '{"console": {"lines": [], "truncated": false}}}',
        0,
    ),
]
"""Hand-made worker outputs and exit statuses, malformed ones included."""


def _read(output: str, status: int) -> dict[str, object]:
    """Reads one worker output as the Python host does.

    Args:
        output: The worker's standard output.
        status: The container's exit status.

    Returns:
        ``{"result"}``, or ``{"status", "error"}`` with the error's
        ``ErrorResponse`` body without its trace id.
    """
    try:
        result = runner.read_reply(output.encode(), status)
    except errors.JosephError as exc:
        return {
            "status": api_errors.STATUS_BY_CODE.get(exc.code, 400),
            "error": _strip(api_errors.domain_body(exc, "")),
        }
    return {"result": result}


def build_script_replies() -> dict[str, object]:
    """Records how the host reads worker replies, for the Rust service.

    The replies of real tenant runs come from the worker itself, run in
    this process over fixed bars; the others are hand-made, malformed ones
    included.

    Returns:
        ``{"cases": [{"name", "output", "status", "expected"}]}``.
    """
    bars = [
        {
            "time_ms": index * 60_000,
            "end_ms": (index + 1) * 60_000,
            "is_final": True,
            "open": 1.0,
            "high": 3.0,
            "low": 0.5,
            "close": 1.5 + index,
            "volume": 1.0,
        }
        for index in range(3)
    ]
    outputs = []
    for name, kind, source in _REPLY_SCRIPTS:
        reply = worker.respond(
            {
                "script_id": "probe",
                "kind": kind,
                "source": source,
                "source_hash": f"sha256:{name}",
                "libraries": {},
                "bars": bars,
                "inputs": {},
                "_console": True,
            }
        )
        outputs.append(
            (name, json.dumps(reply, allow_nan=False), 0 if reply["ok"] else 1)
        )
    cases = [
        {
            "name": name,
            "output": output,
            "status": status,
            "expected": _read(output, status),
        }
        for name, output, status in [*outputs, *_RAW_REPLIES]
    ]
    return {"cases": cases}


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
                "snapshots-cases.json": _cases(
                    client, "/v1/market/snapshots", SNAPSHOTS_CASES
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
    documents["scripts-cases.json"] = build_scripts()
    documents["watchlists-cases.json"] = build_watchlists()
    documents["screener-cases.json"] = build_screener()
    documents["script-replies.json"] = build_script_replies()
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
