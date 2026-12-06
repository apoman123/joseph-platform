# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Market helpers: catalog, candle plans, backfill, readback and streams.

Every request goes through a Market service's public v1 API (Python or
Rust), never to a venue directly, so the services' own rate limiters pace
the venues. The backfill runs one worker per venue and pauses between
requests.
"""

from __future__ import annotations

import asyncio
import concurrent.futures
import dataclasses
import gzip
import json
import logging
import pathlib
import random
import re
import threading
import time
from collections.abc import Iterable
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any

import httpx
import rh_common
import websockets

_LOG = logging.getLogger("rehearsal.market")

TF_MS = {
    "1m": 60_000,
    "5m": 300_000,
    "15m": 900_000,
    "1h": 3_600_000,
    "4h": 14_400_000,
    "1d": 86_400_000,
}
"""Timeframes the plans use, in milliseconds."""
DAY_MS = 86_400_000
KNOWN_DIFFERENCES = {("kraken", "trade_count")}
"""``(venue, field)`` pairs allowed to differ: both services now keep the
trade count of Kraken's OHLC rows, but the seed's reference history was
recorded by a Python service that dropped it."""
KNOWN_UNSUPPORTED: set[tuple[str, str]] = set()
"""``(venue, timeframe)`` pairs one service serves and the other does not;
none since the Rust service folds timeframes a venue lacks (Coinbase
``4h``)."""
CONTRACT_ID = re.compile(
    r"^[a-z]+:(perp|spot|future|stock|etf|rate):[A-Za-z0-9._/-]{1,64}$"
)
"""The contract ``InstrumentId`` pattern (venue list left open)."""
WINDOW_BARS = 1_000
"""Bars per backfill request."""
CANDLE_FIELDS = (
    "start_ms",
    "end_ms",
    "open",
    "high",
    "low",
    "close",
    "base_volume",
    "quote_turnover",
    "trade_count",
    "taker_buy_base_volume",
    "taker_buy_method",
    "is_final",
)
"""Candle fields compared across services (provenance and receive times
are left out)."""

# Bases picked for the broad set, in rough order of activity.
_BASES = (
    "BTC",
    "ETH",
    "SOL",
    "XRP",
    "DOGE",
    "ADA",
    "LINK",
    "AVAX",
    "LTC",
    "BCH",
    "DOT",
    "TRX",
    "SUI",
    "NEAR",
    "UNI",
    "AAVE",
    "XLM",
    "HBAR",
    "ETC",
    "FIL",
)
# Venue id templates of a base on each venue; Kraken uses XBT for BTC.
_IDS = {
    "binance": ("binance:perp:{b}USDT",),
    "bybit": ("bybit:perp:{b}USDT", "bybit:spot:S_{b}USDT"),
    "okx": ("okx:spot:{b}-USDT",),
    "coinbase": ("coinbase:spot:{b}-USD",),
    "kraken": ("kraken:spot:{k}USD",),
    "hyperliquid": ("hyperliquid:perp:{b}",),
}
# Deepest 1m history per venue in days for the "full" scale; Hyperliquid
# keeps only its newest 5,000 bars and Kraken its newest 720.
_DEEP_1M_DAYS = {
    "binance": 90,
    "bybit": 60,
    "okx": 21,
    "coinbase": 45,
    "kraken": 0,
    "hyperliquid": 3,
}
_DEEP = (
    "binance:perp:BTCUSDT",
    "binance:perp:ETHUSDT",
    "binance:perp:SOLUSDT",
    "binance:perp:XRPUSDT",
    "binance:perp:DOGEUSDT",
    "bybit:perp:BTCUSDT",
    "bybit:perp:ETHUSDT",
    "okx:spot:BTC-USDT",
    "coinbase:spot:BTC-USD",
    "coinbase:spot:ETH-USD",
    "hyperliquid:perp:BTC",
    "hyperliquid:perp:ETH",
)
# Broad timeframes: (timeframe, days at full scale); OKX pages 100 bars
# and gets shallower windows.
_BROAD = (("5m", 30), ("15m", 60), ("1h", 365), ("4h", 730), ("1d", 1095))
_BROAD_OKX = (("5m", 7), ("1h", 120), ("1d", 1095))
# Seconds between backfill windows per venue, well below each venue's
# public limit to leave room for other clients on the same IP: Binance
# USDⓈ-M klines of 1,500 bars weigh 10 of 2,400 a minute, an OKX window is
# ten 100-bar pages, a Coinbase window four 300-bar pages, and Hyperliquid's
# candleSnapshot weighs about 40 of 1,200 a minute.
PAUSE_S = {
    "binance": 2.0,
    "bybit": 0.5,
    "okx": 3.0,
    "coinbase": 1.5,
    "kraken": 3.0,
    "hyperliquid": 6.0,
}
HYPERLIQUID_BARS = 5_000
"""Newest bars Hyperliquid's candleSnapshot serves per interval."""
_KRAKEN_TFS = ("5m", "15m", "1h", "4h", "1d")


@dataclasses.dataclass(frozen=True)
class Series:
    """A candle series of a plan.

    Attributes:
        instrument_id: Canonical instrument.
        tf: Timeframe.
        days: History depth in days.
    """

    instrument_id: str
    tf: str
    days: float

    @property
    def venue(self) -> str:
        """Venue of the instrument."""
        return self.instrument_id.split(":", 1)[0]

    @property
    def key(self) -> str:
        """File-safe series key."""
        return f"{self.instrument_id}@{self.tf}".replace(":", "_").replace(
            "/", "_"
        )


def headers(token: str) -> dict[str, str]:
    """Returns bearer headers.

    Args:
        token: Bearer token.

    Returns:
        Request headers.
    """
    return {"Authorization": f"Bearer {token}"}


def fetch_catalog(base_url: str, token: str) -> dict[str, list[Any]]:
    """Reads every venue's instrument list from a Market service.

    Args:
        base_url: Market origin.
        token: Bearer token.

    Returns:
        Instruments by venue, in the service's ranking order.
    """
    catalog = {}
    with httpx.Client(timeout=120.0, headers=headers(token)) as client:
        for venue in rh_common.VENUES:
            response = client.get(
                f"{base_url}/v1/instruments",
                params={"venue": venue, "limit": "5000"},
            )
            response.raise_for_status()
            catalog[venue] = response.json()["instruments"]
    return catalog


def save_instrument_file(
    catalog: Mapping[str, Sequence[Any]], path: pathlib.Path
) -> int:
    """Writes a merged contract ``InstrumentList`` for the Rust service.

    Args:
        catalog: Instruments by venue.
        path: Target file.

    Returns:
        Number of instruments.
    """
    merged = [i for venue in rh_common.VENUES for i in catalog.get(venue, ())]
    rh_common.write_json(
        path, {"instruments": merged, "as_of_ms": rh_common.now_ms()}
    )
    return len(merged)


def known_ids(catalog: Mapping[str, Sequence[Any]]) -> set[str]:
    """Returns the instrument ids of a catalog.

    Args:
        catalog: Instruments by venue.

    Returns:
        Ids of trading instruments.
    """
    return {
        i["instrument_id"]
        for venue in catalog.values()
        for i in venue
        if i.get("status") == "TRADING"
    }


def candle_plan(
    catalog: Mapping[str, Sequence[Any]], scale: str
) -> list[Series]:
    """Builds the backfill plan from a catalog.

    Args:
        catalog: Instruments by venue.
        scale: ``full`` (production-like months of history), ``medium`` or
            ``small`` (a quick check).

    Returns:
        Series; only instruments present in the catalog.
    """
    factor = {"full": 1.0, "medium": 0.25, "small": 0.03}[scale]
    bases = {"full": 20, "medium": 10, "small": 4}[scale]
    ids = known_ids(catalog)
    plan: list[Series] = []
    for instrument in _DEEP:
        venue = instrument.split(":", 1)[0]
        if instrument in ids and _DEEP_1M_DAYS[venue]:
            plan.append(
                Series(
                    instrument, "1m", max(0.5, _DEEP_1M_DAYS[venue] * factor)
                )
            )
    for venue, templates in _IDS.items():
        for base in _BASES[:bases]:
            for template in templates:
                kraken_base = "XBT" if base == "BTC" else base
                instrument = template.format(b=base, k=kraken_base)
                if instrument not in ids:
                    continue
                if venue == "kraken":
                    plan += [Series(instrument, tf, 0) for tf in _KRAKEN_TFS]
                    continue
                broad = _BROAD_OKX if venue == "okx" else _BROAD
                plan += [
                    Series(instrument, tf, max(1.0, days * factor))
                    for tf, days in broad
                ]
    return plan


def windows(series: Series, end_ms: int) -> list[tuple[int, int]]:
    """Splits a series' history into request windows, newest first.

    Kraken keeps only its newest 720 bars, so its series get one window.

    Args:
        series: Series.
        end_ms: Exclusive end, aligned down to the timeframe.

    Returns:
        ``[from_ms, to_ms)`` windows of at most ``WINDOW_BARS`` bars.
    """
    tf_ms = TF_MS[series.tf]
    end = end_ms - end_ms % tf_ms
    if series.venue == "kraken":
        return [(end - 700 * tf_ms, end)]
    start = end - int(series.days * DAY_MS)
    if series.venue == "hyperliquid":
        start = max(start, end - HYPERLIQUID_BARS * tf_ms)
    start -= start % tf_ms
    result = []
    to_ms = end
    while to_ms > start:
        from_ms = max(start, to_ms - WINDOW_BARS * tf_ms)
        result.append((from_ms, to_ms))
        to_ms = from_ms
    return result


def normalize(candle: Mapping[str, Any]) -> dict[str, Any]:
    """Projects a candle onto the compared fields.

    Args:
        candle: Contract ``Candle``.

    Returns:
        The compared fields.
    """
    return {k: candle.get(k) for k in CANDLE_FIELDS}


@dataclasses.dataclass
class BackfillResult:
    """Counters of a backfill.

    Attributes:
        series: Series requested.
        requests: Requests sent.
        bars: Final bars received.
        errors: Failed requests by error code.
        seconds: Wall time.
    """

    series: int = 0
    requests: int = 0
    bars: int = 0
    errors: dict[str, int] = dataclasses.field(default_factory=dict)
    seconds: float = 0.0


def _fetch_window(
    client: httpx.Client,
    base_url: str,
    series: Series,
    window: tuple[int, int],
) -> tuple[list[dict[str, Any]], list[Any], str | None]:
    """Reads one window, retrying throttled requests.

    Args:
        client: HTTP client.
        base_url: Market origin.
        series: Series.
        window: ``[from_ms, to_ms)``.

    Returns:
        Final candles, gaps and an error code (``None`` on success).
    """
    params = {
        "instrument_id": series.instrument_id,
        "tf": series.tf,
        "from_ms": str(window[0]),
        "to_ms": str(window[1]),
        "limit": str(WINDOW_BARS),
    }
    for attempt in range(4):
        try:
            response = client.get(f"{base_url}/v1/candles", params=params)
        except httpx.HTTPError as err:
            code = type(err).__name__
        else:
            if response.status_code == 200:
                body = response.json()
                finals = [c for c in body["candles"] if c.get("is_final")]
                return finals, body.get("gaps", []), None
            try:
                code = str(response.json().get("code"))
            except ValueError:
                code = f"HTTP{response.status_code}"
            if code not in ("RATE_LIMITED", "VENUE_UNAVAILABLE", "TIMEOUT"):
                return [], [], code
        # A throttled venue gets a long pause: Binance bans an IP that
        # keeps sending after HTTP 429.
        time.sleep((60.0 if code == "RATE_LIMITED" else 5.0) * (attempt + 1))
    return [], [], code


def backfill(
    base_url: str,
    token: str,
    plan: Sequence[Series],
    end_ms: int,
    reference_dir: pathlib.Path | None = None,
) -> BackfillResult:
    """Requests every window of a plan, one worker per venue.

    Args:
        base_url: Market origin.
        token: Bearer token.
        plan: Series.
        end_ms: Exclusive end of the history.
        reference_dir: When set, writes each series' final bars as
            gzip JSON lines (``<key>.jsonl.gz``) and its gaps
            (``<key>.gaps.json``).

    Returns:
        Counters.
    """
    result = BackfillResult(series=len(plan))
    lock = threading.Lock()
    by_venue: dict[str, list[Series]] = {}
    for series in plan:
        by_venue.setdefault(series.venue, []).append(series)

    def run_venue(items: list[Series]) -> None:
        """Backfills one venue's series in order."""
        with httpx.Client(timeout=180.0, headers=headers(token)) as client:
            for series in items:
                bars: dict[int, dict[str, Any]] = {}
                gaps: list[Any] = []
                for window in windows(series, end_ms):
                    finals, window_gaps, error = _fetch_window(
                        client, base_url, series, window
                    )
                    with lock:
                        result.requests += 1
                        result.bars += len(finals)
                        if error:
                            result.errors[error] = (
                                result.errors.get(error, 0) + 1
                            )
                    for candle in finals:
                        bars[candle["start_ms"]] = normalize(candle)
                    gaps += window_gaps
                    time.sleep(PAUSE_S[series.venue])
                if reference_dir is not None:
                    _write_reference(reference_dir, series, bars, gaps)
                _LOG.info(
                    "backfilled %s %s: %d bars",
                    series.instrument_id,
                    series.tf,
                    len(bars),
                )

    begin = time.monotonic()
    with concurrent.futures.ThreadPoolExecutor(len(by_venue) or 1) as pool:
        for future in [pool.submit(run_venue, v) for v in by_venue.values()]:
            future.result()
    result.seconds = time.monotonic() - begin
    return result


def _write_reference(
    directory: pathlib.Path,
    series: Series,
    bars: Mapping[int, Mapping[str, Any]],
    gaps: Sequence[Any],
) -> None:
    """Writes a series' final bars and gaps.

    Args:
        directory: Reference directory.
        series: Series.
        bars: Bars by start.
        gaps: Gaps reported by the service.
    """
    directory.mkdir(parents=True, exist_ok=True)
    with gzip.open(directory / f"{series.key}.jsonl.gz", "wt") as out:
        for start in sorted(bars):
            out.write(json.dumps(bars[start], sort_keys=True) + "\n")
    rh_common.write_json(directory / f"{series.key}.gaps.json", list(gaps))


def read_reference(
    directory: pathlib.Path, series: Series
) -> dict[int, dict[str, Any]]:
    """Reads a series' reference bars.

    Args:
        directory: Reference directory.
        series: Series.

    Returns:
        Bars by start; empty when the series has no reference.
    """
    path = directory / f"{series.key}.jsonl.gz"
    if not path.exists():
        return {}
    with gzip.open(path, "rt") as source:
        rows = [json.loads(line) for line in source]
    return {row["start_ms"]: row for row in rows}


def sample_windows(
    plan: Sequence[Series], end_ms: int, per_series: int, seed: int
) -> list[tuple[Series, int, int]]:
    """Picks reproducible closed windows of 500 bars from a plan.

    Args:
        plan: Series.
        end_ms: Exclusive end of the history.
        per_series: Windows per series.
        seed: Generator seed.

    Returns:
        ``(series, from_ms, to_ms)`` triples, all closed before ``end_ms``.
    """
    rng = random.Random(seed)  # noqa: S311 - reproducible generated data, not security.
    picks = []
    for series in plan:
        tf_ms = TF_MS[series.tf]
        span = 500 * tf_ms
        end = end_ms - end_ms % tf_ms
        depth = (
            690 * tf_ms if series.venue == "kraken" else series.days * DAY_MS
        )
        if series.venue == "hyperliquid":
            depth = min(depth, (HYPERLIQUID_BARS - 200) * tf_ms)
        lowest = end - int(depth) + span
        for _ in range(per_series):
            to_ms = end if lowest >= end else rng.randrange(lowest, end)
            to_ms -= to_ms % tf_ms
            picks.append((series, to_ms - span, to_ms))
    return picks


def read_windows(
    base_url: str,
    token: str,
    picks: Sequence[tuple[Series, int, int]],
) -> dict[str, Any]:
    """Reads windows for comparison.

    Args:
        base_url: Market origin.
        token: Bearer token.
        picks: ``(series, from_ms, to_ms)`` triples.

    Returns:
        ``{"<instrument>@<tf>@<from>": {"bars": [...], "gaps": [...],
        "complete": bool}}`` or ``{"error": code}`` per window.
    """
    out: dict[str, Any] = {}
    with httpx.Client(timeout=180.0, headers=headers(token)) as client:
        for series, from_ms, to_ms in picks:
            key = f"{series.instrument_id}@{series.tf}@{from_ms}"
            finals, gaps, error = _fetch_window(
                client, base_url, series, (from_ms, to_ms)
            )
            # A read may reach the venue (a cold cache), so it is paced too.
            time.sleep(PAUSE_S[series.venue] / 2)
            if error:
                out[key] = {"error": error}
                continue
            out[key] = {
                "bars": [normalize(c) for c in finals],
                "gaps": gaps,
            }
    return out


def compare_windows(
    left: Mapping[str, Any], right: Mapping[str, Any]
) -> dict[str, Any]:
    """Compares two window readbacks bar by bar.

    Args:
        left: Readback of one service.
        right: Readback of the other.

    Returns:
        Counts of equal and different bars, windows missing on one side,
        and up to 20 examples of differences.
    """
    report: dict[str, Any] = {
        "windows": len(left),
        "bars_compared": 0,
        "bars_equal": 0,
        "bars_only_left": 0,
        "bars_only_right": 0,
        "bars_different": 0,
        "bars_known_difference": 0,
        "gap_mismatch_windows": 0,
        "errors": {},
        "known_unsupported_windows": 0,
        "examples": [],
    }
    for key, lhs in left.items():
        rhs = right.get(key, {"error": "missing"})
        venue = key.split(":", 1)[0]
        tf = key.split("@")[1]
        if "error" in lhs or "error" in rhs:
            if (venue, tf) in KNOWN_UNSUPPORTED:
                report["known_unsupported_windows"] += 1
                continue
            pair = f"{lhs.get('error', 'ok')}/{rhs.get('error', 'ok')}"
            report["errors"][pair] = report["errors"].get(pair, 0) + 1
            continue
        lbars = {b["start_ms"]: b for b in lhs["bars"]}
        rbars = {b["start_ms"]: b for b in rhs["bars"]}
        for start in sorted(set(lbars) | set(rbars)):
            if start not in rbars:
                report["bars_only_left"] += 1
            elif start not in lbars:
                report["bars_only_right"] += 1
            elif lbars[start] == rbars[start]:
                report["bars_equal"] += 1
            elif _known(venue, lbars[start], rbars[start]):
                report["bars_known_difference"] += 1
            else:
                report["bars_different"] += 1
                if len(report["examples"]) < 20:
                    report["examples"].append(
                        {
                            "window": key,
                            "left": lbars[start],
                            "right": rbars[start],
                        }
                    )
            report["bars_compared"] += 1
        if lhs["gaps"] != rhs["gaps"]:
            report["gap_mismatch_windows"] += 1
            if len(report["examples"]) < 20:
                report["examples"].append(
                    {"window": key, "gaps": [lhs["gaps"], rhs["gaps"]]}
                )
    return report


def _known(
    venue: str, left: Mapping[str, Any], right: Mapping[str, Any]
) -> bool:
    """Tells whether two bars differ only in documented fields.

    Args:
        venue: Venue of the bars.
        left: One bar.
        right: The other.

    Returns:
        True when every differing field is a known difference.
    """
    fields = {k for k in left if left[k] != right.get(k)}
    return bool(fields) and all((venue, f) in KNOWN_DIFFERENCES for f in fields)


def compare_reference(
    reference_dir: pathlib.Path,
    readback: Mapping[str, Any],
    plan: Iterable[Series],
) -> dict[str, Any]:
    """Compares a readback with the reference bars written at seed time.

    Args:
        reference_dir: Reference directory.
        readback: Output of ``read_windows``.
        plan: Series of the readback.

    Returns:
        Counts of equal, different and unreferenced bars.
    """
    by_key = {f"{s.instrument_id}@{s.tf}": s for s in plan}
    cache: dict[str, dict[int, dict[str, Any]]] = {}
    report = {
        "bars": 0,
        "equal": 0,
        "different": 0,
        "known_difference": 0,
        "not_in_reference": 0,
    }
    examples: list[Any] = []
    for key, window in readback.items():
        if "error" in window:
            continue
        series_key = key.rsplit("@", 1)[0]
        if series_key not in cache:
            cache[series_key] = read_reference(
                reference_dir, by_key[series_key]
            )
        reference = cache[series_key]
        for bar in window["bars"]:
            report["bars"] += 1
            ref = reference.get(bar["start_ms"])
            if ref is None:
                report["not_in_reference"] += 1
            elif ref == bar:
                report["equal"] += 1
            elif _known(key.split(":", 1)[0], ref, bar):
                report["known_difference"] += 1
            else:
                report["different"] += 1
                if len(examples) < 10:
                    examples.append(
                        {"window": key, "reference": ref, "now": bar}
                    )
    return {**report, "examples": examples}


def catalog_digest(catalog: Mapping[str, Sequence[Any]]) -> dict[str, Any]:
    """Projects a catalog for comparison, dropping read times.

    Args:
        catalog: Instruments by venue.

    Returns:
        Instruments by venue, in service order, without ``as_of_ms``.
    """
    return {
        venue: [{k: v for k, v in i.items() if k != "as_of_ms"} for i in items]
        for venue, items in catalog.items()
    }


def compare_catalogs(
    left: Mapping[str, Sequence[Any]], right: Mapping[str, Sequence[Any]]
) -> dict[str, Any]:
    """Compares two catalogs instrument by instrument.

    Args:
        left: Instruments by venue.
        right: Instruments by venue.

    Returns:
        Per venue: counts, ids on one side only, different objects and
        whether the ranking order is equal.
    """
    lhs = catalog_digest(left)
    rhs = catalog_digest(right)
    report = {}
    for venue in sorted(set(lhs) | set(rhs)):
        lmap = {i["instrument_id"]: i for i in lhs.get(venue, [])}
        rmap = {i["instrument_id"]: i for i in rhs.get(venue, [])}
        different = [k for k in lmap.keys() & rmap.keys() if lmap[k] != rmap[k]]
        invalid = {
            k for k in lmap.keys() | rmap.keys() if not CONTRACT_ID.match(k)
        }
        lorder = [i["instrument_id"] for i in lhs.get(venue, [])]
        rorder = [i["instrument_id"] for i in rhs.get(venue, [])]
        report[venue] = {
            "left": len(lmap),
            "right": len(rmap),
            "only_left": sorted(lmap.keys() - rmap.keys() - invalid)[:20],
            "only_right": sorted(rmap.keys() - lmap.keys() - invalid)[:20],
            "contract_invalid_ids": sorted(invalid),
            "different": len(different),
            "different_examples": [
                {"left": lmap[k], "right": rmap[k]} for k in different[:3]
            ],
            "same_order": [k for k in lorder if k not in invalid]
            == [k for k in rorder if k not in invalid],
        }
    return report


def search(base_url: str, token: str, queries: Sequence[str]) -> dict[str, Any]:
    """Runs instrument searches and keeps the top 20 ids of each.

    Args:
        base_url: Market origin.
        token: Bearer token.
        queries: Search texts.

    Returns:
        Ranked ids by query.
    """
    result = {}
    with httpx.Client(timeout=60.0, headers=headers(token)) as client:
        for text in queries:
            response = client.get(
                f"{base_url}/v1/instruments", params={"q": text, "limit": "20"}
            )
            response.raise_for_status()
            result[text] = [
                i["instrument_id"] for i in response.json()["instruments"]
            ]
    return result


async def _record(
    ws_url: str,
    channels: Sequence[Mapping[str, str]],
    seconds: float,
    sink: list[dict[str, Any]],
) -> None:
    """Records envelopes until the time is up, resuming dropped sockets.

    A dropped socket reconnects and resubscribes with the last sequence
    seen, as the Terminal does; each drop is recorded as a ``{"recv_ms",
    "dropped"}`` row.

    Args:
        ws_url: Stream URL with token.
        channels: Channel specs.
        seconds: Recording time.
        sink: Receives ``{"recv_ms", "envelope"}`` rows.
    """
    deadline = time.monotonic() + seconds
    last_sequence = None
    while deadline - time.monotonic() > 0:
        try:
            async with websockets.connect(ws_url, max_size=2**24) as socket:
                await socket.send(
                    json.dumps(
                        {
                            "action": "subscribe",
                            "channels": list(channels),
                            "last_sequence": last_sequence,
                        }
                    )
                )
                while (left := deadline - time.monotonic()) > 0:
                    try:
                        raw = await asyncio.wait_for(
                            socket.recv(), timeout=left
                        )
                    except TimeoutError:
                        break
                    envelope = json.loads(raw)
                    if envelope.get("sequence"):
                        last_sequence = envelope["sequence"]
                    sink.append(
                        {"recv_ms": rh_common.now_ms(), "envelope": envelope}
                    )
        except (websockets.exceptions.WebSocketException, OSError) as err:
            sink.append({"recv_ms": rh_common.now_ms(), "dropped": str(err)})
            await asyncio.sleep(1.0)


def record_stream(
    base_url: str,
    token: str,
    series: Sequence[tuple[str, str]],
    seconds: float,
    out_path: pathlib.Path | None = None,
) -> dict[str, Any]:
    """Records the market stream of candle channels.

    Args:
        base_url: Market origin (``http://``).
        token: Bearer token.
        series: ``(instrument_id, tf)`` pairs.
        seconds: Recording time.
        out_path: Optional gzip JSON lines file of every envelope.

    Returns:
        Counts by envelope type, final bars by channel and the sequence
        range.
    """
    ws_url = (
        f"{base_url.replace('http', 'ws', 1)}/v1/stream/market?token={token}"
    )
    channels = [
        {"channel": "candles", "instrument_id": i, "timeframe": tf}
        for i, tf in series
    ]
    rows: list[dict[str, Any]] = []
    asyncio.run(_record(ws_url, channels, seconds, rows))
    if out_path is not None:
        out_path.parent.mkdir(parents=True, exist_ok=True)
        with gzip.open(out_path, "wt") as out:
            for row in rows:
                out.write(json.dumps(row) + "\n")
    types: dict[str, int] = {}
    finals: dict[str, int] = {}
    sequences = []
    drops = [row["dropped"] for row in rows if "dropped" in row]
    for row in rows:
        if "dropped" in row:
            continue
        envelope = row["envelope"]
        kind = envelope.get("type", "?")
        types[kind] = types.get(kind, 0) + 1
        if envelope.get("sequence"):
            sequences.append(envelope["sequence"])
        payload = envelope.get("payload") or {}
        if kind == "candle.updated" and payload.get("is_final"):
            channel = str(envelope.get("channel"))
            finals[channel] = finals.get(channel, 0) + 1
    return {
        "envelopes": len(rows),
        "types": types,
        "final_bars": finals,
        "sequence_first": min(sequences, default=0),
        "sequence_last": max(sequences, default=0),
        "sequence_increasing": sequences == sorted(sequences),
        "drops": drops,
    }
