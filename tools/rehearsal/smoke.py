# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

r"""Credentialed live smoke of the US and Taiwan sources and the vault.

``market`` starts the Rust Market service and then the Python Market
service on PostgreSQL with the operator's Alpaca (IEX) and Fugle keys and
reads the same closed candle windows through both: SPY and S&P 500 names on
Nasdaq and NYSE, 2330, 0050 and a TPEx name, at every v1 timeframe. Rust
reads each window twice (cold, then from its candle cache). It compares the
bars field by field (receipt times excepted), checks the XNYS and XTAI
session rules (no bars on holidays and weekends, the early close, the 1d
close against the last minute, corporate actions without price jumps), the
latest reads that reach today, snapshots, and the S&P 500 board with Alpaca
and the tenant entitlement of the licensed membership file.

``vault`` starts the Python and then the Rust Execution service on one
scratch PostgreSQL database with the operator's vault key, connects a FAKE
Binance key through each, and verifies each account through the other
service against a local mock of the Binance futures testnet, which checks
that the request carries the stored key and a valid HMAC signature. No
request leaves the machine. The database is dropped afterwards.

Credentials come from the environment only and are passed to the services;
nothing here prints or stores them, and every log is scanned for them at the
end::

    set -a; . /path/to/credentials.env; set +a
    export JOSEPH_REHEARSAL_PG=postgresql://joseph:joseph@127.0.0.1:5432/joseph
    PY=joseph-market-engine/.venv/bin/python
    $PY tools/rehearsal/smoke.py market --port 18600
    $PY tools/rehearsal/smoke.py vault --port 18700

Readbacks hold vendor data and stay under ``$JOSEPH_REHEARSAL_DATA/smoke``
(never commit them); ``report.json`` holds counts and verdicts only.
"""

from __future__ import annotations

import argparse
import collections
import datetime
import hmac
import http.server
import json
import logging
import os
import pathlib
import secrets
import sys
import threading
import time
import urllib.parse
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any

import httpx
import rh_common

_LOG = logging.getLogger("rehearsal.smoke")

US = (
    "nyse:etf:SPY",
    "nasdaq:stock:AAPL",
    "nasdaq:stock:MSFT",
    "nasdaq:stock:NVDA",
    "nyse:stock:JPM",
    "nyse:stock:BRK.B",
)
"""US series: an ETF and S&P 500 names (NVDA split 10:1 on 2024-06-10)."""
TW = ("twse:stock:2330", "twse:etf:0050", "tpex:stock:6488")
"""Taiwan series (0050 split 4:1 on 2025-06-18)."""
LOOKBACK_DAYS = {
    "1m": 14,
    "3m": 14,
    "5m": 14,
    "15m": 35,
    "30m": 35,
    "1h": 96,
    "2h": 96,
    "4h": 96,
    "6h": 96,
    "8h": 96,
    "12h": 96,
    "1d": 1_100,
    "1w": 2_400,
    "1M": 3_700,
}
"""Days of closed history read per v1 timeframe, ending at ``--end``."""
SP500_MEMBERS = (
    ("AAPL", "Apple Inc.", "nasdaq", "Information Technology"),
    ("MSFT", "Microsoft Corp.", "nasdaq", "Information Technology"),
    ("NVDA", "NVIDIA Corp.", "nasdaq", "Information Technology"),
    ("JPM", "JPMorgan Chase & Co.", "nyse", "Financials"),
    ("BRK.B", "Berkshire Hathaway Inc. Class B", "nyse", "Financials"),
    ("XOM", "Exxon Mobil Corp.", "nyse", "Energy"),
)
"""Membership file of the board check (names and sectors, no prices)."""
ALLOWED = rh_common.Tenant("tn-smokeallow", "usr-smokeallow", "", "active")
"""Tenant entitled to the licensed S&P 500 board (token set at run time)."""
OTHER = rh_common.Tenant("tn-smokeother", "usr-smokeother", "", "casual")
"""Tenant without the entitlement."""
CREDENTIAL_NAMES = (
    "JOSEPH_ALPACA_KEY_ID",
    "JOSEPH_ALPACA_SECRET_KEY",
    "JOSEPH_FUGLE_API_KEY",
    "JOSEPH_VAULT_MASTER_KEY",
)
"""Environment variables whose values must never appear in a log."""
_UTC = datetime.UTC
_DAY_MS = 86_400_000


def _tenants() -> list[rh_common.Tenant]:
    """Returns the two smoke tenants with fresh tokens.

    Returns:
        The entitled tenant, then the other one.
    """
    return [
        rh_common.Tenant(
            tenant.tenant_id,
            tenant.user_id,
            f"smoke_{secrets.token_urlsafe(18)}",
            tenant.profile,
        )
        for tenant in (ALLOWED, OTHER)
    ]


def _ms(day: datetime.date) -> int:
    """Returns UTC midnight of a date in epoch milliseconds.

    Args:
        day: Calendar date.

    Returns:
        Epoch milliseconds.
    """
    moment = datetime.datetime(day.year, day.month, day.day, tzinfo=_UTC)
    return int(moment.timestamp() * 1000)


def _day(ts_ms: int, offset_h: int) -> str:
    """Returns the local calendar date of a timestamp.

    Args:
        ts_ms: UTC epoch milliseconds.
        offset_h: Hours east of UTC (standard time is enough for both
            exchanges' trading hours).

    Returns:
        ISO date.
    """
    moment = datetime.datetime.fromtimestamp(ts_ms / 1000, _UTC)
    return (moment + datetime.timedelta(hours=offset_h)).date().isoformat()


def plan(end: datetime.date) -> list[dict[str, Any]]:
    """Lists the closed windows read through both services.

    Args:
        end: Exclusive last UTC date of the windows.

    Returns:
        Windows: instrument, timeframe, ``from_ms`` and ``to_ms``.
    """
    windows = []
    for instrument in (*US, *TW):
        for timeframe, days in LOOKBACK_DAYS.items():
            windows.append(
                {
                    "instrument_id": instrument,
                    "tf": timeframe,
                    "from_ms": _ms(end - datetime.timedelta(days=days)),
                    "to_ms": _ms(end),
                }
            )
    return windows


def latest_plan(end: datetime.date) -> list[dict[str, Any]]:
    """Lists reads that reach the current time (the latest session).

    Args:
        end: Exclusive last UTC date of the closed windows.

    Returns:
        One one-minute window per series from two days before ``end``
        without an end, so the services ask the venue for today.
    """
    since = _ms(end - datetime.timedelta(days=2))
    return [
        {"instrument_id": instrument, "tf": "1m", "from_ms": since}
        for instrument in (US[0], US[1], *TW)
    ]


def read_windows(
    base_url: str,
    token: str,
    windows: Sequence[Mapping[str, Any]],
    pace_s: float,
) -> list[dict[str, Any]]:
    """Reads candle windows one at a time.

    Args:
        base_url: Market origin.
        token: Bearer token.
        windows: Windows from ``plan`` or ``latest_plan``.
        pace_s: Pause after each request.

    Returns:
        Per window: the query, HTTP status, seconds and the body.
    """
    results = []
    with httpx.Client(
        base_url=base_url,
        timeout=300.0,
        headers={"Authorization": f"Bearer {token}"},
    ) as client:
        for window in windows:
            params = {**window, "limit": 5_000}
            began = time.monotonic()
            response = client.get("/v1/candles", params=params)
            elapsed = time.monotonic() - began
            results.append(
                {
                    "query": dict(window),
                    "status": response.status_code,
                    "seconds": round(elapsed, 3),
                    "body": response.json(),
                }
            )
            _LOG.info(
                "%s %s %s: %d in %.2fs",
                base_url,
                window["instrument_id"],
                window["tf"],
                response.status_code,
                elapsed,
            )
            time.sleep(pace_s)
    return results


def _key(result: Mapping[str, Any]) -> str:
    """Names a read by its instrument, timeframe and start.

    Args:
        result: One entry of ``read_windows``.

    Returns:
        Stable key.
    """
    query = result["query"]
    return f"{query['instrument_id']} {query['tf']} {query['from_ms']}"


def _bar_view(candle: Mapping[str, Any]) -> dict[str, Any]:
    """Drops the receipt time of a candle.

    Args:
        candle: Contract candle.

    Returns:
        The candle without ``received_at_ms``.
    """
    return {k: v for k, v in candle.items() if k != "received_at_ms"}


def compare(
    left: Sequence[Mapping[str, Any]], right: Sequence[Mapping[str, Any]]
) -> dict[str, Any]:
    """Compares two readbacks of the same plan bar by bar.

    Args:
        left: Readback of one service.
        right: Readback of the other service.

    Returns:
        Counts of equal and different bars and batch fields, and up to 20
        examples of each kind of difference (keys and field names only).
    """
    right_by = {_key(result): result for result in right}
    summary: dict[str, Any] = collections.defaultdict(int)
    differences: dict[str, list[str]] = collections.defaultdict(list)
    for result in left:
        key = _key(result)
        other = right_by.get(key)
        if other is None or result["status"] != other["status"]:
            summary["windows_status_differ"] += 1
            differences["status"].append(
                f"{key}: {result['status']} vs "
                f"{None if other is None else other['status']}"
            )
            continue
        if result["status"] != 200:
            summary["windows_both_refused"] += 1
            if result["body"].get("code") != other["body"].get("code"):
                differences["error_code"].append(key)
            continue
        summary["windows"] += 1
        mine, theirs = result["body"], other["body"]
        for field in ("complete", "gaps", "price_adjustment", "feed_state"):
            if mine.get(field) != theirs.get(field):
                summary[f"batch_{field}_differ"] += 1
                differences[f"batch_{field}"].append(key)
        if mine.get("source") != theirs.get("source"):
            summary["batch_source_differ"] += 1
            pair = f"{mine.get('source')} vs {theirs.get('source')}"
            if pair not in differences["batch_source"]:
                differences["batch_source"].append(pair)
        bars = {c["start_ms"]: _bar_view(c) for c in mine["candles"]}
        other_bars = {c["start_ms"]: _bar_view(c) for c in theirs["candles"]}
        summary["bars_left"] += len(bars)
        summary["bars_right"] += len(other_bars)
        for start in sorted(bars.keys() | other_bars.keys()):
            a, b = bars.get(start), other_bars.get(start)
            if a is None or b is None:
                summary["bars_missing_one_side"] += 1
                differences["missing"].append(f"{key} @{start}")
            elif a == b:
                summary["bars_equal"] += 1
            else:
                summary["bars_different"] += 1
                fields = sorted(f for f in a if a.get(f) != b.get(f))
                differences["fields"].append(f"{key} @{start}: {fields}")
    return {
        "counts": dict(summary),
        "examples": {k: v[:20] for k, v in differences.items()},
    }


def _by_key(results: Sequence[Mapping[str, Any]]) -> dict[str, Any]:
    """Indexes successful reads by instrument and timeframe.

    Args:
        results: Readback.

    Returns:
        ``{"instrument tf": body}`` of the 200 responses.
    """
    return {
        f"{r['query']['instrument_id']} {r['query']['tf']}": r["body"]
        for r in results
        if r["status"] == 200
    }


def session_checks(results: Sequence[Mapping[str, Any]]) -> dict[str, Any]:
    """Checks the exchange session rules on one service's readback.

    Args:
        results: Readback of ``plan``.

    Returns:
        Per series: bar counts, weekdays without bars, the largest daily
        close change, whether each 1d close equals the session's last
        one-minute close, and the early-close and holiday checks.
    """
    bodies = _by_key(results)
    checks: dict[str, Any] = {}
    for instrument in (*US, *TW):
        offset = -5 if instrument in US else 8
        minute = bodies.get(f"{instrument} 1m")
        daily = bodies.get(f"{instrument} 1d")
        if minute is None or daily is None:
            checks[instrument] = {"error": "1m or 1d window refused"}
            continue
        sessions: dict[str, list[dict[str, Any]]] = collections.defaultdict(
            list
        )
        for candle in minute["candles"]:
            sessions[_day(candle["start_ms"], offset)].append(candle)
        closes = {
            _day(c["start_ms"], offset): c["close"] for c in daily["candles"]
        }
        mismatched = sorted(
            day
            for day, bars in sessions.items()
            if day in closes and bars[-1]["close"] != closes[day]
        )
        ratios = [
            abs(float(b["close"]) / float(a["close"]) - 1)
            for a, b in zip(
                daily["candles"], daily["candles"][1:], strict=False
            )
        ]
        first = datetime.date.fromisoformat(
            _day(daily["candles"][-1]["start_ms"], offset)
        )
        recent = {
            (first - datetime.timedelta(days=n)).isoformat()
            for n in range(100)
            if (first - datetime.timedelta(days=n)).weekday() < 5
        }
        traded = {_day(c["start_ms"], offset) for c in daily["candles"]}
        entry: dict[str, Any] = {
            "minute_bars": len(minute["candles"]),
            "minute_sessions": len(sessions),
            "minute_gaps": len(minute["gaps"]),
            "daily_bars": len(daily["candles"]),
            "weekdays_without_bars_last_100_days": sorted(recent - traded),
            "max_daily_close_change": round(max(ratios, default=0.0), 4),
            "daily_close_equals_last_minute": len(sessions) - len(mismatched),
            "daily_close_differs_from_last_minute": mismatched,
            "nonfinal_bars": sum(not c["is_final"] for c in minute["candles"]),
        }
        if instrument in US:
            early = sessions.get("2026-11-27", [])
            entry["early_close_2026_11_27_last_bar_utc"] = (
                datetime.datetime.fromtimestamp(
                    early[-1]["start_ms"] / 1000, _UTC
                ).strftime("%H:%M")
                if early
                else None
            )
            entry["thanksgiving_2026_11_26_bars"] = len(
                sessions.get("2026-11-26", [])
            )
        checks[instrument] = entry
    return checks


def _snapshot(base_url: str, token: str, instrument: str) -> dict[str, Any]:
    """Reads a market snapshot and keeps its shape, not its values.

    Args:
        base_url: Market origin.
        token: Bearer token.
        instrument: Instrument id.

    Returns:
        Status, source, feed state and the names of the non-null fields.
    """
    response = httpx.get(
        f"{base_url}/v1/market/snapshot",
        params={"instrument_id": instrument},
        headers={"Authorization": f"Bearer {token}"},
        timeout=120.0,
    )
    body = response.json()
    if response.status_code != 200:
        return {"status": response.status_code, "code": body.get("code")}
    return {
        "status": 200,
        "feed_state": body.get("feed_state"),
        "source": body.get("source"),
        "fields": sorted(k for k, v in body.items() if v is not None),
        "last_price": body.get("last_price"),
    }


def heatmap_checks(
    base_url: str, tenants: Sequence[rh_common.Tenant]
) -> dict[str, Any]:
    """Reads the S&P 500 board as the entitled and the other tenant.

    Args:
        base_url: Python Market origin.
        tenants: The entitled tenant, then the other one.

    Returns:
        Per tenant: catalog availability and reason, and the snapshot's
        status, provenance names, tile and priced counts.
    """
    result: dict[str, Any] = {}
    for tenant in tenants:
        headers = {"Authorization": f"Bearer {tenant.token}"}
        catalog = httpx.get(
            f"{base_url}/v1/heatmap/catalog", headers=headers, timeout=120.0
        ).json()
        row: dict[str, Any] = next(
            (d for d in catalog["datasets"] if d["id"] == "us_sp500"), {}
        )
        body: dict[str, Any] = {}
        status = 0
        for _ in range(12):
            response = httpx.get(
                f"{base_url}/v1/heatmap",
                params={"type": "stocks", "dataset": "us_sp500"},
                headers=headers,
                timeout=120.0,
            )
            status, body = response.status_code, response.json()
            if status != 200 or not body.get("pending"):
                break
            time.sleep(10)
        entry: dict[str, Any] = {
            "catalog_available": row.get("available"),
            "catalog_reason": row.get("reason"),
            "status": status,
        }
        if status == 200:
            entry |= {
                "tiles": len(body["tiles"]),
                "priced": body["priced_count"],
                "pending": body.get("pending"),
                "provenance": sorted(
                    {
                        p.get("name") or p.get("source")
                        for p in body["provenance"]
                    }
                    - {None}
                ),
                "tile_errors": sorted(
                    {t["error"] for t in body["tiles"] if t.get("error")}
                ),
            }
        else:
            entry["code"] = body.get("code")
            entry["message"] = body.get("message")
        result[tenant.tenant_id] = entry
    return result


def _requests_by_route(base_url: str) -> dict[str, int]:
    """Reads the Rust service's request counters.

    Args:
        base_url: Rust Market origin.

    Returns:
        Requests per route template.
    """
    text = httpx.get(f"{base_url}/metrics", timeout=30.0).text
    counts: dict[str, int] = collections.defaultdict(int)
    for line in text.splitlines():
        if line.startswith("joseph_http_requests_total{"):
            labels, _, value = line.rpartition(" ")
            route = labels.split('path="', 1)[-1].split('"', 1)[0]
            counts[route] += int(float(value))
    return dict(counts)


def _members_file(directory: pathlib.Path) -> pathlib.Path:
    """Writes the board's membership file.

    Args:
        directory: Run directory.

    Returns:
        The CSV path.
    """
    path = directory / "sp500-members.csv"
    lines = ["Symbol,Name,Exchange,Sector"]
    lines += [",".join(row) for row in SP500_MEMBERS]
    path.write_text("\n".join(lines) + "\n")
    return path


def scan_logs(directory: pathlib.Path) -> dict[str, Any]:
    """Looks for credential values in every file of a run directory.

    Args:
        directory: Run directory.

    Returns:
        Files scanned and the names of the variables found (never values).
    """
    values = {
        name: os.environ[name]
        for name in CREDENTIAL_NAMES
        if len(os.environ.get(name, "")) >= 8
    }
    found = set()
    scanned = 0
    for path in directory.rglob("*"):
        if not path.is_file():
            continue
        scanned += 1
        data = path.read_bytes()
        for name, value in values.items():
            if value.encode() in data:
                found.add(f"{name} in {path.name}")
    return {"files": scanned, "found": sorted(found)}


def _db_counts(db: rh_common.Database, names: Sequence[str]) -> dict[str, int]:
    """Counts the rows of the named tables that exist.

    Args:
        db: Database.
        names: Table names.

    Returns:
        ``{table: rows}``.
    """
    counts = rh_common.row_counts(db)
    return {name: counts[name] for name in names if name in counts}


def run_market(args: argparse.Namespace) -> dict[str, Any]:  # noqa: PLR0915 - one scripted scenario, read top to bottom.
    """Runs the Market smoke.

    Args:
        args: Command line.

    Returns:
        The report.
    """
    run = rh_common.DATA_ROOT / "smoke" / f"{_stamp()}-market"
    run.mkdir(parents=True)
    rh_common.setup_logging(run / "smoke.log")
    end = datetime.date.fromisoformat(args.end)
    tenants = _tenants()
    windows = plan(end)
    latest = latest_plan(end)
    py_db, rust_db = (
        rh_common.pg_db("rh_smoke_py"),
        rh_common.pg_db("rh_smoke_rust"),
    )
    for db in (py_db, rust_db):
        rh_common.create_empty(db)
    rust_url = f"http://127.0.0.1:{args.port + 1}"
    py_url = f"http://127.0.0.1:{args.port}"
    shared = {
        "JOSEPH_TW_DATA_SOURCE": "fugle",
        "JOSEPH_ALPACA_FEED": "iex",
        "JOSEPH_YAHOO_ENABLED": "true",
    }
    rust = rh_common.rust_market(
        args.port + 1,
        rust_db,
        tenants,
        run / "rust-market.log",
        None,
        {**shared, "JOSEPH_RUST_VENUES": "nasdaq,nyse,cboe,twse,tpex"},
    )
    rust.argv = [str(args.rust_bin_dir / "joseph-market-engine")]
    python = rh_common.python_market(
        args.port,
        py_db,
        tenants,
        run / "python-market.log",
        {
            **shared,
            "JOSEPH_ENABLED_VENUES": "nasdaq,nyse,cboe,twse,tpex",
            "JOSEPH_RUST_MARKET_URL": rust_url,
            "JOSEPH_SP500_MEMBERS_FILE": str(_members_file(run)),
            "JOSEPH_SP500_OVERVIEW_TENANTS": ALLOWED.tenant_id,
            "JOSEPH_STRATEGY_ACTIVATIONS_ENABLED": "false",
            "JOSEPH_LOG_LEVEL": "INFO",
        },
    )
    token = tenants[0].token
    report: dict[str, Any] = {"end": args.end, "windows": len(windows)}
    reads: dict[str, list[dict[str, Any]]] = {}

    def phase(
        name: str, url: str, chosen: list[dict[str, Any]], pace: float
    ) -> None:
        """Reads windows through one service and saves the readback at once.

        Args:
            name: Readback name.
            url: Market origin.
            chosen: Windows.
            pace: Pause after each request.
        """
        began = time.monotonic()
        reads[name] = read_windows(url, token, chosen, pace)
        report[f"{name}_s"] = round(time.monotonic() - began, 1)
        rh_common.write_json(run / "readback" / f"{name}.json", reads[name])

    try:
        rust.start()
        phase("rust-cold", rust_url, windows, args.pace)
        phase("rust-warm", rust_url, windows, 0.0)
        phase("rust-latest", rust_url, latest, args.pace)
        python.start()
        phase("python", py_url, windows, args.pace)
        phase("python-latest", py_url, latest, args.pace)
        report["snapshots"] = {
            instrument: {
                "python": _snapshot(py_url, token, instrument),
                "rust": _snapshot(rust_url, token, instrument),
            }
            for instrument in (US[0], US[1], TW[0], TW[2])
        }
        report["sp500_board"] = heatmap_checks(py_url, tenants)
        report["rust_requests_by_route"] = _requests_by_route(rust_url)
    finally:
        rh_common.stop_all()
        rh_common.write_json(run / "report.json", report)
    python_reads, rust_cold = reads["python"], reads["rust-cold"]
    rust_warm = reads["rust-warm"]
    python_latest, rust_latest = reads["python-latest"], reads["rust-latest"]
    report["python_vs_rust"] = compare(python_reads, rust_cold)
    report["rust_cold_vs_warm"] = compare(rust_cold, rust_warm)
    report["latest_python_vs_rust"] = compare(python_latest, rust_latest)
    report["sessions"] = {
        "python": session_checks(python_reads),
        "rust": session_checks(rust_cold),
    }
    report["tables"] = {
        "python": _db_counts(
            py_db, ("sparse_bars", "sparse_bar_coverage", "candles")
        ),
        "rust": _db_counts(
            rust_db, ("candle_cache", "candle_cache_coverage", "sparse_bars")
        ),
    }
    if not args.keep:
        for db in (py_db, rust_db):
            rh_common.drop(db)
    report["log_scan"] = scan_logs(run)
    rh_common.write_json(run / "report.json", report)
    return report


# --- Vault -------------------------------------------------------------------


class _MockBinance(http.server.BaseHTTPRequestHandler):
    """Answers the Binance futures testnet reads of account verification.

    Attributes:
        secrets_by_key: FAKE API key -> secret of the accounts under test.
        seen: Requests: path, the API key and whether the signature held.
    """

    secrets_by_key: dict[str, str] = {}  # noqa: RUF012 - shared by the mock's handler instances.
    seen: list[dict[str, Any]] = []  # noqa: RUF012 - shared by the mock's handler instances.

    def do_GET(self) -> None:
        """Answers a GET request."""
        self._answer()

    def do_POST(self) -> None:
        """Answers a POST request."""
        self._answer()

    def _answer(self) -> None:
        """Records the request, checks its signature and answers."""
        url = urllib.parse.urlsplit(self.path)
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length).decode() if length else ""
        payload = "&".join(p for p in (url.query, body) if p)
        unsigned, _, signature = payload.rpartition("&signature=")
        key = self.headers.get("X-MBX-APIKEY")
        secret = self.secrets_by_key.get(key or "")
        valid = secret is not None and hmac.compare_digest(
            hmac.new(secret.encode(), unsigned.encode(), "sha256").hexdigest(),
            signature,
        )
        self.seen.append(
            {"path": url.path, "key": key, "signature_valid": valid}
        )
        if url.path == "/fapi/v1/time":
            answer: dict[str, Any] = {"serverTime": rh_common.now_ms()}
        elif url.path == "/fapi/v1/accountConfig" and valid:
            answer = {
                "feeTier": 0,
                "canTrade": True,
                "canDeposit": True,
                "canWithdraw": False,
                "dualSidePosition": False,
                "updateTime": 0,
                "multiAssetsMargin": False,
                "tradeGroupId": -1,
            }
        elif valid:
            answer = {}
        else:
            self._send(401, {"code": -2015, "msg": "Invalid API-key."})
            return
        self._send(200, answer)

    def _send(self, status: int, answer: object) -> None:
        """Writes a JSON response.

        Args:
            status: HTTP status.
            answer: JSON body.
        """
        data = json.dumps(answer).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, format: str, *args: Any) -> None:  # noqa: A002 - http.server signature.
        """Silences the default request log.

        Args:
            format: Pattern.
            *args: Values.
        """
        del format, args  # Unused.


def _connect(
    base_url: str, tenant: rh_common.Tenant, fields: Mapping[str, str]
) -> dict[str, Any]:
    """Connects a FAKE Binance key for a tenant.

    Args:
        base_url: Execution origin.
        tenant: Tenant.
        fields: Credential fields.

    Returns:
        Status and account id.
    """
    response = httpx.post(
        f"{base_url}/v1/accounts/connect/start",
        json={
            "venue": "binance",
            "label": "smoke",
            "credentials": dict(fields),
            "withdrawal_permission_disabled": True,
        },
        headers={"Authorization": f"Bearer {tenant.token}"},
        timeout=60.0,
    )
    body = response.json()
    return {
        "status": response.status_code,
        "account_id": body.get("account_id"),
    }


def _verify(
    base_url: str, tenant: rh_common.Tenant, account_id: str
) -> dict[str, Any]:
    """Verifies a connected account (the service opens its envelope).

    Args:
        base_url: Execution origin.
        tenant: Owner.
        account_id: Account.

    Returns:
        Status, account status and error code.
    """
    response = httpx.post(
        f"{base_url}/v1/accounts/{account_id}/verify",
        headers={"Authorization": f"Bearer {tenant.token}"},
        timeout=60.0,
    )
    body = response.json()
    return {
        "status": response.status_code,
        "account_status": body.get("status"),
        "notes": body.get("capabilities", {}).get("notes", []),
        "code": body.get("code"),
    }


def _mock_requests(key: str) -> dict[str, Any]:
    """Summarizes the mock's signed requests made with one key.

    Args:
        key: FAKE API key.

    Returns:
        Paths and whether every signature held.
    """
    rows = [r for r in _MockBinance.seen if r["key"] == key]
    return {
        "paths": sorted({r["path"] for r in rows}),
        "requests": len(rows),
        "signatures_valid": bool(rows)
        and all(r["signature_valid"] for r in rows),
    }


def run_vault(args: argparse.Namespace) -> dict[str, Any]:
    """Runs the vault cross-check.

    Args:
        args: Command line.

    Returns:
        The report.

    Raises:
        SystemExit: Without ``JOSEPH_VAULT_MASTER_KEY``.
    """
    if not os.environ.get("JOSEPH_VAULT_MASTER_KEY"):
        raise SystemExit("JOSEPH_VAULT_MASTER_KEY is not set")
    run = rh_common.DATA_ROOT / "smoke" / f"{_stamp()}-vault"
    run.mkdir(parents=True)
    rh_common.setup_logging(run / "smoke.log")
    tenants = _tenants()
    keys = {
        tenant.tenant_id: (
            f"FAKE{secrets.token_hex(16)}",
            f"FAKE{secrets.token_hex(32)}",
        )
        for tenant in tenants
    }
    _MockBinance.secrets_by_key = dict(keys.values())
    mock = http.server.ThreadingHTTPServer(
        ("127.0.0.1", args.port + 2), _MockBinance
    )
    threading.Thread(target=mock.serve_forever, daemon=True).start()
    origin = f"http://127.0.0.1:{args.port + 2}"
    db = rh_common.pg_db("rh_smoke_vault")
    rh_common.create_empty(db)
    env = rh_common.execution_env(
        db,
        tenants,
        {
            # The services read the real key from the inherited environment.
            "vault_master_key": os.environ["JOSEPH_VAULT_MASTER_KEY"],
            "preview_secret": secrets.token_urlsafe(32),
        },
        None,
    )
    env |= {
        "JOSEPH_VENUE_SANDBOX": "binance",
        "JOSEPH_VENUE_URLS": ",".join(
            f"binance.{name}={origin}"
            for name in ("rest_url", "testnet_rest_url", "sapi_url")
        ),
        "JOSEPH_BACKGROUND_TASKS": "false",
        # Negotiation probes the venue only with the gate on; every Binance
        # URL points at the local mock and no order is placed.
        "JOSEPH_LIVE_TRADING_ENABLED": "true",
    }
    url = f"http://127.0.0.1:{args.port}"
    python = rh_common.python_execution(
        args.port, env, run / "python-execution.log", "postgres"
    )
    rust = rh_common.rust_execution(args.port, env, run / "rust-execution.log")
    rust.argv = [str(args.rust_bin_dir / "joseph-execution-engine"), "serve"]
    allowed, other = tenants
    report: dict[str, Any] = {}
    try:
        python.start()
        report["python_connect"] = _connect(
            url,
            allowed,
            dict(
                zip(
                    ("api_key", "api_secret"),
                    keys[allowed.tenant_id],
                    strict=True,
                )
            ),
        )
        python.stop()
        rust.start()
        report["rust_connect"] = _connect(
            url,
            other,
            dict(
                zip(
                    ("api_key", "api_secret"),
                    keys[other.tenant_id],
                    strict=True,
                )
            ),
        )
        report["rust_verifies_python_envelope"] = _verify(
            url, allowed, report["python_connect"]["account_id"]
        )
        rust.stop()
        python.start()
        report["python_verifies_rust_envelope"] = _verify(
            url, other, report["rust_connect"]["account_id"]
        )
        python.stop()
        report["envelopes"] = rh_common.query(
            db, "SELECT COUNT(*) FROM credentials"
        )[0][0]
    finally:
        rh_common.stop_all()
        mock.shutdown()
        rh_common.drop(db)
    report["mock_requests"] = {
        "python_sealed_key": _mock_requests(keys[allowed.tenant_id][0]),
        "rust_sealed_key": _mock_requests(keys[other.tenant_id][0]),
        "unknown_keys": sum(
            r["key"] not in _MockBinance.secrets_by_key
            for r in _MockBinance.seen
            if r["key"] is not None
        ),
    }
    admin = rh_common.Database("postgres", rh_common.PG_URL.rsplit("/", 1)[1])
    report["database_dropped"] = db.name not in {
        row[0]
        for row in rh_common.query(admin, "SELECT datname FROM pg_database")
    }
    report["log_scan"] = scan_logs(run)
    rh_common.write_json(run / "report.json", report)
    return report


def _stamp() -> str:
    """Returns the UTC time as a run directory prefix."""
    return datetime.datetime.now(_UTC).strftime("%Y%m%dT%H%M%SZ")


def _arguments(argv: Sequence[str]) -> argparse.Namespace:
    """Parses the command line.

    Args:
        argv: Arguments without the program name.

    Returns:
        Parsed arguments.
    """
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("command", choices=("market", "vault"))
    parser.add_argument("--port", type=int, default=18600)
    parser.add_argument(
        "--end",
        default="2026-12-05",
        help="exclusive last UTC date of the closed windows",
    )
    parser.add_argument(
        "--pace", type=float, default=1.0, help="seconds between requests"
    )
    parser.add_argument(
        "--rust-bin-dir",
        type=pathlib.Path,
        default=rh_common.REPO / "target" / "release",
    )
    parser.add_argument(
        "--keep", action="store_true", help="keep the Market databases"
    )
    return parser.parse_args(argv)


def main() -> int:
    """Runs the selected smoke and prints its report.

    Returns:
        Process exit code.
    """
    args = _arguments(sys.argv[1:])
    rh_common.exit_on_sigterm()
    report = run_market(args) if args.command == "market" else run_vault(args)
    sys.stdout.write(json.dumps(report, indent=1, sort_keys=True) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
