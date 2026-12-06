# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

r"""Measures the Python and Rust services on the same data and hardware.

``market``: candle API latency for typical (500-bar) and large (5,000-bar)
closed windows served from each service's cache, the first (cold) read of
each window, recent windows that end now, then stream fan-out: many
WebSocket clients on the same candle channels, measuring delivery latency,
spread across clients, loss and throughput, while sampling memory and CPU.

``execution``: PAPER intent-to-ack latency (``POST /v1/orders/intents``
until the response, and until the order event on the user stream),
concurrent order throughput, and memory and CPU at an idle and a loaded
steady state.

Each service runs ``--runs`` times, from a fresh process (and, for
Execution, a fresh copy of the seed database), alternating Python and Rust.
The market database is the seed plus a Rust candle cache, prepared once::

    uv run --project joseph-market-engine --with 'psycopg[binary]>=3.2,<4' \
        python tools/rehearsal/perf.py market --backend sqlite --runs 5

Results go to ``$JOSEPH_REHEARSAL_DATA/perf/<stamp>-<target>-<backend>``;
``check_tolerances.py`` compares them with the proposed tolerances.
"""

from __future__ import annotations

import argparse
import asyncio
import concurrent.futures
import datetime
import json
import logging
import os
import pathlib
import platform
import random
import statistics
import sys
import threading
import time
import uuid
from collections.abc import Callable
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any

import httpx
import rh_common
import rh_market
import websockets

_LOG = logging.getLogger("rehearsal.perf")
PERF_TENANT = rh_common.Tenant(
    tenant_id="tn-perfbench0",
    user_id="usr-perfbench0",
    token="rh_perf_token_0000000000000000",  # noqa: S106 - local token.
    profile="active",
)
"""Tenant whose fresh paper account the Execution benchmark trades."""
STREAM_SERIES = (
    ("binance:perp:BTCUSDT", "1m"),
    ("binance:perp:ETHUSDT", "1m"),
    ("bybit:perp:BTCUSDT", "1m"),
    ("bybit:perp:ETHUSDT", "1m"),
    ("bybit:perp:SOLUSDT", "1m"),
    ("okx:spot:BTC-USDT", "1m"),
    ("hyperliquid:perp:BTC", "1m"),
    ("hyperliquid:perp:ETH", "1m"),
)
"""Candle channels of the fan-out test (pushing venues only)."""


def environment() -> dict[str, Any]:
    """Describes the machine and software.

    Returns:
        CPU, memory, kernel, Python and the binaries' build time.
    """
    cpu = "unknown"
    for line in open("/proc/cpuinfo").read().splitlines():  # noqa: SIM115 - small proc file.
        if line.startswith("model name"):
            cpu = line.split(":", 1)[1].strip()
            break
    mem_kb = int(open("/proc/meminfo").read().split()[1])  # noqa: SIM115 - small proc file.
    return {
        "cpu": cpu,
        "cpus": os.cpu_count(),
        "memory_gib": round(mem_kb / 2**20, 1),
        "kernel": platform.release(),
        "python": platform.python_version(),
        "load_avg_at_start": os.getloadavg(),
        "rust_binaries_mtime": {
            b.name: datetime.datetime.fromtimestamp(
                b.stat().st_mtime, datetime.UTC
            ).isoformat()
            for b in (rh_common.RUST_MARKET_BIN, rh_common.RUST_EXECUTION_BIN)
            if b.exists()
        },
    }


class Sampler:
    """Samples a process tree's memory and CPU in the background.

    Attributes:
        pid: Root process.
        rows: ``(t, rss_bytes, cpu_s)`` samples.
    """

    def __init__(self, pid: int) -> None:
        """Initializes the sampler.

        Args:
            pid: Root process.
        """
        self.pid = pid
        self.rows: list[tuple[float, int, float]] = []
        self._stop = threading.Event()
        self._thread = threading.Thread(target=self._run, daemon=True)

    def _run(self) -> None:
        """Samples every half second until stopped."""
        while not self._stop.is_set():
            rss, cpu = rh_common.process_stats(self.pid)
            self.rows.append((time.monotonic(), rss, cpu))
            self._stop.wait(0.5)

    def __enter__(self) -> Sampler:
        """Starts sampling.

        Returns:
            The sampler.
        """
        self._thread.start()
        return self

    def __exit__(self, *exc: object) -> None:
        """Stops sampling.

        Args:
            *exc: Exception information (unused).
        """
        del exc  # Unused.
        self._stop.set()
        self._thread.join()

    def summary(self) -> dict[str, float]:
        """Summarizes the samples.

        Returns:
            Mean and max RSS in MiB, mean CPU percent of one core.
        """
        if len(self.rows) < 2:
            return {"rss_mean_mib": 0.0, "rss_max_mib": 0.0, "cpu_pct": 0.0}
        rss = [r[1] / 2**20 for r in self.rows]
        span = self.rows[-1][0] - self.rows[0][0]
        cpu = (self.rows[-1][2] - self.rows[0][2]) / span * 100
        return {
            "rss_mean_mib": round(statistics.fmean(rss), 1),
            "rss_max_mib": round(max(rss), 1),
            "cpu_pct": round(cpu, 2),
        }


def _latencies(
    client: httpx.Client,
    requests: Sequence[Mapping[str, str]],
    errors: dict[str, int],
) -> list[float]:
    """Sends candle requests one after another.

    Args:
        client: HTTP client.
        requests: Query parameters.
        errors: Receives failed requests by ``<series>:<code>``.

    Returns:
        Latencies in milliseconds of 200 responses.
    """
    out = []
    for params in requests:
        begin = time.perf_counter()
        response = client.get("/v1/candles", params=params)
        elapsed = (time.perf_counter() - begin) * 1000
        if response.status_code == 200:
            out.append(elapsed)
            continue
        try:
            code = str(response.json().get("code"))
        except ValueError:
            code = str(response.status_code)
        key = f"{params['instrument_id']}@{params['tf']}:{code}"
        errors[key] = errors.get(key, 0) + 1
    return out


def _window_params(
    picks: Sequence[tuple[rh_market.Series, int, int]], limit: int
) -> list[dict[str, str]]:
    """Formats windows as candle queries.

    Args:
        picks: ``(series, from_ms, to_ms)`` triples.
        limit: Bar limit.

    Returns:
        Query parameters.
    """
    return [
        {
            "instrument_id": s.instrument_id,
            "tf": s.tf,
            "from_ms": str(a),
            "to_ms": str(b),
            "limit": str(limit),
        }
        for s, a, b in picks
    ]


async def _fan_out(
    ws_url: str,
    clients: int,
    seconds: float,
    series: Sequence[tuple[str, str]],
) -> list[list[tuple[int, int, int]]]:
    """Connects many clients to the same channels and records deliveries.

    Args:
        ws_url: Stream URL with token.
        clients: Number of sockets.
        seconds: Recording time after every socket subscribed.
        series: ``(instrument_id, timeframe)`` channels.

    Returns:
        Per client, ``(sequence, recv_ms, event_ts_ms)`` of candle updates.
    """
    channels = [
        {"channel": "candles", "instrument_id": i, "timeframe": tf}
        for i, tf in series
    ]
    ready = asyncio.Event()
    deliveries: list[list[tuple[int, int, int]]] = [[] for _ in range(clients)]
    subscribed = [0]

    async def one(index: int) -> None:
        """Runs one client."""
        async with websockets.connect(ws_url, max_size=2**24) as socket:
            await socket.send(
                json.dumps({"action": "subscribe", "channels": channels})
            )
            subscribed[0] += 1
            if subscribed[0] == clients:
                ready.set()
            await ready.wait()
            deadline = time.monotonic() + seconds
            while (left := deadline - time.monotonic()) > 0:
                try:
                    raw = await asyncio.wait_for(socket.recv(), timeout=left)
                except TimeoutError:
                    break
                envelope = json.loads(raw)
                if envelope.get("type") == "candle.updated":
                    deliveries[index].append(
                        (
                            int(envelope["sequence"]),
                            rh_common.now_ms(),
                            int(envelope.get("event_ts_ms") or 0),
                        )
                    )

    await asyncio.gather(*(one(i) for i in range(clients)))
    return deliveries


def fan_out(
    base_url: str,
    token: str,
    clients: int,
    seconds: float,
    series: Sequence[tuple[str, str]] = STREAM_SERIES,
) -> dict[str, Any]:
    """Measures stream fan-out.

    Args:
        base_url: Market origin.
        token: Bearer token.
        clients: Sockets.
        seconds: Recording time.
        series: ``(instrument_id, timeframe)`` channels.

    Returns:
        Updates, deliveries per second, loss, delivery latency against the
        envelope's ``event_ts_ms`` and spread of one update across clients.
    """
    ws_url = (
        f"{base_url.replace('http', 'ws', 1)}/v1/stream/market?token={token}"
    )
    deliveries = asyncio.run(_fan_out(ws_url, clients, seconds, series))
    by_seq: dict[int, list[int]] = {}
    latency = []
    for client in deliveries:
        for sequence, recv_ms, event_ms in client:
            by_seq.setdefault(sequence, []).append(recv_ms)
            if event_ms:
                latency.append(float(recv_ms - event_ms))
    total = sum(len(c) for c in deliveries)
    spread = [float(max(v) - min(v)) for v in by_seq.values()]
    expected = len(by_seq) * clients
    return {
        "clients": clients,
        "channels": len(series),
        "updates": len(by_seq),
        "deliveries": total,
        "deliveries_per_s": round(total / seconds, 1),
        "loss_ratio": round(1 - total / expected, 5) if expected else 0.0,
        "latency_ms": rh_common.percentiles(latency),
        "spread_ms": rh_common.percentiles(spread),
    }


def _prepare_market_db(
    args: argparse.Namespace, tenants: Sequence[rh_common.Tenant]
) -> rh_common.Database:
    """Returns the market benchmark database, building it once.

    The seed database plus the Rust candle cache of the plan at
    ``--scale``, backfilled by the Rust service.

    Args:
        args: Command line.
        tenants: Tenants.

    Returns:
        The database.
    """
    seed_out = rh_common.DATA_ROOT / "seed" / args.backend
    perf_dir = rh_common.DATA_ROOT / "perf"
    if args.backend == "sqlite":
        db = rh_common.sqlite_db(perf_dir, f"market-{args.scale}")
        seed = rh_common.sqlite_db(seed_out, "market")
        exists = db.path is not None and db.path.exists()
    else:
        db = rh_common.pg_db(f"rh_perf_market_{args.scale}")
        seed = rh_common.pg_db("rh_seed_market")
        exists = db.name in [
            r[0]
            for r in rh_common.query(seed, "SELECT datname FROM pg_database")
        ]
    if exists:
        return db
    rh_common.clone(seed, db)
    catalog = rh_common.read_json(seed_out / "catalog.json")
    manifest = rh_common.read_json(seed_out / "manifest.json")
    plan = rh_market.candle_plan(catalog, args.scale)
    service = rh_common.rust_market(
        args.port,
        db,
        tenants,
        perf_dir / "logs" / "prepare-rust.log",
        seed_out / "instruments.json",
    )
    service.start()
    outcome = rh_market.backfill(
        f"http://127.0.0.1:{args.port}",
        tenants[0].token,
        plan,
        manifest["history_end_ms"],
    )
    service.stop()
    rh_common.write_json(
        perf_dir / f"prepare-{args.backend}-{args.scale}.json", outcome.__dict__
    )
    return db


def bench_market(args: argparse.Namespace, out_dir: Any) -> dict[str, Any]:  # noqa: PLR0915 - one benchmark scenario, read top to bottom.
    """Benchmarks both Market services.

    Args:
        args: Command line.
        out_dir: Result directory.

    Returns:
        Runs by service.
    """
    seed_out = rh_common.DATA_ROOT / "seed" / args.backend
    tenants = rh_common.load_tenants(
        rh_common.DATA_ROOT / "seed" / "tenants.json"
    )
    token = tenants[0].token
    db = _prepare_market_db(args, tenants)
    if db.backend == "sqlite":
        # Benchmark a copy on the work directory (tmpfs by default), so
        # the disk's fsync stalls do not dominate the services' latency.
        work = rh_common.sqlite_db(args.work_dir, "market")
        rh_common.clone(db, work)
        db = work
    manifest = rh_common.read_json(seed_out / "manifest.json")
    catalog = rh_common.read_json(seed_out / "catalog.json")
    excluded = tuple(args.exclude_venue)
    plan = [
        s
        for s in rh_market.candle_plan(catalog, args.scale)
        if s.venue not in excluded
    ]
    venues = ",".join(v for v in rh_common.VENUES if v not in excluded)
    channels = [
        (instrument, tf)
        for instrument, tf in STREAM_SERIES
        if instrument.split(":", 1)[0] not in excluded
    ]
    end_ms = manifest["history_end_ms"]
    typical = rh_market.sample_windows(
        [s for s in plan if s.venue != "kraken"], end_ms, 1, seed=11
    )[:60]
    deep = [s for s in plan if s.tf == "1m"]
    large = []
    for series in deep:
        to_ms = end_ms - end_ms % 60_000 - 86_400_000
        large.append((series, to_ms - 5000 * 60_000, to_ms))
    recent = [
        {"instrument_id": s.instrument_id, "tf": "1m", "limit": "500"}
        for s in deep
        if s.venue in ("bybit", "coinbase")
    ]
    url = f"http://127.0.0.1:{args.port}"
    results: dict[str, list[Any]] = {"python": [], "rust": []}
    rng = random.Random(3)  # noqa: S311 - reproducible generated data, not security.
    for run in range(args.runs):
        for name in ("python", "rust"):
            if name == "python":
                service = rh_common.python_market(
                    args.port,
                    db,
                    tenants,
                    out_dir / "logs" / "python-market.log",
                    {
                        "JOSEPH_STRATEGY_ACTIVATIONS_ENABLED": "false",
                        # The recorder backfills every read instrument's
                        # trades (Binance aggTrades cost weight 20), which
                        # drew an IP ban; the Rust service records none.
                        "JOSEPH_TRADE_RECORDING": "false",
                        "JOSEPH_ENABLED_VENUES": venues,
                    },
                )
            else:
                service = rh_common.rust_market(
                    args.port,
                    db,
                    tenants,
                    out_dir / "logs" / "rust-market.log",
                    seed_out / "instruments.json",
                    {"JOSEPH_RUST_VENUES": venues},
                )
            startup = service.start()
            metrics: dict[str, Any] = {
                "run": run,
                "startup_s": round(startup, 2),
            }
            with httpx.Client(
                base_url=url, timeout=300.0, headers=rh_market.headers(token)
            ) as client:
                with Sampler(service.pid) as idle:
                    time.sleep(10)
                metrics["idle"] = idle.summary()
                typical_q = _window_params(typical, 500)
                large_q = _window_params(large, 5000)
                errors: dict[str, int] = {}
                cold = _latencies(client, typical_q + large_q, errors)
                metrics["cold_ms"] = rh_common.percentiles(cold)
                warm_typical = [
                    rng.choice(typical_q) for _ in range(args.requests)
                ]
                lat = _latencies(client, warm_typical, errors)
                metrics["typical_ms"] = rh_common.percentiles(lat)
                lat_large = _latencies(
                    client,
                    [rng.choice(large_q) for _ in range(args.requests // 5)],
                    errors,
                )
                metrics["large_ms"] = rh_common.percentiles(lat_large)
                lat_recent = _latencies(client, recent * 5, errors)
                metrics["recent_ms"] = rh_common.percentiles(lat_recent)
                metrics["errors"] = errors
            with Sampler(service.pid) as loaded:
                metrics["fan_out"] = fan_out(
                    url, token, args.clients, args.stream_seconds, channels
                )
            metrics["streaming"] = loaded.summary()
            service.stop()
            results[name].append(metrics)
            _LOG.info("%s run %d: %s", name, run, json.dumps(metrics)[:400])
            rh_common.write_json(out_dir / "results-partial.json", results)
    return results


def _order_body(account_id: str, index: int) -> dict[str, Any]:
    """Builds a small PAPER market order on the DEMO BTC perpetual.

    Args:
        account_id: Paper account.
        index: Order number (alternates sides).

    Returns:
        Intent body.
    """
    return {
        "account_id": account_id,
        "instrument_id": "mock:perp:BTCUSD",
        "side": "buy" if index % 2 == 0 else "sell",
        "position_effect": "open",
        "order_type": "market",
        "quantity_base": "0.001",
        "time_in_force": "IOC",
        "reduce_only": False,
        "leverage": "2",
        "mode": "PAPER",
        "source": "QUICK_TRADE",
    }


async def _stream_acks(
    ws_url: str,
    done: asyncio.Event,
    sink: dict[str, int],
    ready: threading.Event,
) -> None:
    """Records when each order first reaches ACKNOWLEDGED or FILLED.

    Args:
        ws_url: User stream URL with token.
        done: Set when the benchmark ends.
        sink: Receives ``client_order_id -> recv_ms``.
        ready: Set once the subscription is confirmed.
    """
    async with websockets.connect(ws_url, max_size=2**24) as socket:
        await socket.send(
            json.dumps(
                {"action": "subscribe", "channels": [{"channel": "orders"}]}
            )
        )
        while not done.is_set():
            try:
                raw = await asyncio.wait_for(socket.recv(), timeout=0.5)
            except TimeoutError:
                continue
            envelope = json.loads(raw)
            if envelope.get("type") == "subscribed":
                ready.set()
            payload = envelope.get("payload") or {}
            if payload.get("state") in (
                "ACKNOWLEDGED",
                "FILLED",
                "PARTIALLY_FILLED",
            ):
                sink.setdefault(
                    str(payload.get("intent_id")), rh_common.now_ms()
                )


def _intent_latency(url: str, orders: int) -> dict[str, Any]:
    """Measures sequential intent-to-ack latency.

    Args:
        url: Execution origin.
        orders: Orders to send.

    Returns:
        HTTP latency (request until the response, which carries the ack
        with inline dispatch) and stream latency (request until the order
        event), in milliseconds.
    """
    account = f"acct-paper-{PERF_TENANT.tenant_id}"
    acks: dict[str, int] = {}
    loop = asyncio.new_event_loop()
    done = asyncio.Event()
    ready = threading.Event()
    ws_base = url.replace("http", "ws", 1)
    ws_url = f"{ws_base}/v1/stream/user?token={PERF_TENANT.token}"
    thread = threading.Thread(
        target=loop.run_until_complete,
        args=(_stream_acks(ws_url, done, acks, ready),),
        daemon=True,
    )
    thread.start()
    # Orders sent before the subscription is confirmed would never be seen
    # on the stream (a loaded host can take over a second to connect).
    ready.wait(30.0)
    http = []
    sent: dict[str, int] = {}
    with httpx.Client(
        base_url=url, timeout=60.0, headers=rh_market.headers(PERF_TENANT.token)
    ) as client:
        for index in range(orders):
            begin_ms = rh_common.now_ms()
            begin = time.perf_counter()
            response = client.post(
                "/v1/orders/intents",
                json=_order_body(account, index),
                headers={"Idempotency-Key": f"perf-{uuid.uuid4().hex}"},
            )
            http.append((time.perf_counter() - begin) * 1000)
            if response.status_code == 201:
                sent[response.json()["intent"]["intent_id"]] = begin_ms
    time.sleep(1.0)
    loop.call_soon_threadsafe(done.set)
    thread.join(5)
    stream = [float(acks[k] - v) for k, v in sent.items() if k in acks]
    return {
        "http_ms": rh_common.percentiles(http),
        "stream_ack_ms": rh_common.percentiles(stream),
        "accepted": len(sent),
        "acked_on_stream": len(stream),
    }


def _cancel_latency(url: str, orders: int) -> dict[str, Any]:
    """Measures resting-order cancel latency.

    Places resting PAPER limit buys 2 % below the DEMO mark (inside the
    price band), then cancels each one.

    Args:
        url: Execution origin.
        orders: Orders to place and cancel.

    Returns:
        Place and cancel latency in milliseconds.
    """
    account = f"acct-paper-{PERF_TENANT.tenant_id}"
    placed: list[str] = []
    place_ms = []
    cancel_ms = []
    with httpx.Client(
        base_url=url, timeout=60.0, headers=rh_market.headers(PERF_TENANT.token)
    ) as client:
        preview = client.post(
            "/v1/orders/preview", json=_order_body(account, 0)
        ).json()
        price = int(float(preview.get("mark_price") or 95000) * 0.98)
        for index in range(orders):
            body = {
                **_order_body(account, 0),
                "order_type": "limit",
                "limit_price": str(price),
                "time_in_force": "GTC",
                "source": "CHART",
            }
            begin = time.perf_counter()
            response = client.post(
                "/v1/orders/intents",
                json=body,
                headers={
                    "Idempotency-Key": f"perf-limit-{index}-{uuid.uuid4().hex}"
                },
            )
            place_ms.append((time.perf_counter() - begin) * 1000)
            if response.status_code == 201 and response.json()["orders"]:
                placed.append(response.json()["orders"][0]["order_id"])
        for order_id in placed:
            begin = time.perf_counter()
            client.post(f"/v1/orders/{order_id}/cancel")
            cancel_ms.append((time.perf_counter() - begin) * 1000)
    return {
        "place_ms": rh_common.percentiles(place_ms),
        "cancel_ms": rh_common.percentiles(cancel_ms),
        "placed": len(placed),
    }


def _throughput(url: str, workers: int, per_worker: int) -> dict[str, Any]:
    """Measures concurrent order throughput.

    Args:
        url: Execution origin.
        workers: Concurrent clients.
        per_worker: Orders per client.

    Returns:
        Orders per second and latency under load.
    """
    account = f"acct-paper-{PERF_TENANT.tenant_id}"
    latencies: list[float] = []
    lock = threading.Lock()

    def worker(index: int) -> None:
        """Sends one client's orders."""
        with httpx.Client(
            base_url=url,
            timeout=60.0,
            headers=rh_market.headers(PERF_TENANT.token),
        ) as client:
            for n in range(per_worker):
                begin = time.perf_counter()
                client.post(
                    "/v1/orders/intents",
                    json=_order_body(account, index * per_worker + n),
                    headers={"Idempotency-Key": f"perf-{uuid.uuid4().hex}"},
                )
                with lock:
                    latencies.append((time.perf_counter() - begin) * 1000)

    begin = time.monotonic()
    with concurrent.futures.ThreadPoolExecutor(workers) as pool:
        list(pool.map(worker, range(workers)))
    elapsed = time.monotonic() - begin
    return {
        "workers": workers,
        "orders": len(latencies),
        "orders_per_s": round(len(latencies) / elapsed, 1),
        "latency_ms": rh_common.percentiles(latencies),
    }


def _steady(url: str, pid: int, seconds: float, rate: float) -> dict[str, Any]:
    """Samples memory and CPU while sending orders at a fixed rate.

    Args:
        url: Execution origin.
        pid: Service process.
        seconds: Duration.
        rate: Orders per second.

    Returns:
        Sampler summary.
    """
    account = f"acct-paper-{PERF_TENANT.tenant_id}"
    with (
        Sampler(pid) as sampler,
        httpx.Client(
            base_url=url,
            timeout=60.0,
            headers=rh_market.headers(PERF_TENANT.token),
        ) as client,
    ):
        deadline = time.monotonic() + seconds
        index = 0
        while time.monotonic() < deadline:
            if rate:
                client.post(
                    "/v1/orders/intents",
                    json=_order_body(account, index),
                    headers={"Idempotency-Key": f"perf-{uuid.uuid4().hex}"},
                )
                index += 1
                time.sleep(1 / rate)
            else:
                time.sleep(0.5)
    return sampler.summary()


def bench_execution(args: argparse.Namespace, out_dir: Any) -> dict[str, Any]:
    """Benchmarks both Execution services on fresh seed copies.

    Args:
        args: Command line.
        out_dir: Result directory.

    Returns:
        Runs by service.
    """
    seed_dir = rh_common.DATA_ROOT / "seed"
    tenants = [*rh_common.load_tenants(seed_dir / "tenants.json"), PERF_TENANT]
    keys = rh_common.read_json(seed_dir / "secrets.json")
    if args.backend == "sqlite":
        seed = rh_common.sqlite_db(seed_dir / "sqlite", "execution")
        db = rh_common.sqlite_db(args.work_dir, "execution")
    else:
        seed = rh_common.pg_db("rh_seed_execution")
        db = rh_common.pg_db("rh_perf_execution")
    env = rh_common.execution_env(db, tenants, keys, None)
    port = args.port + 100
    url = f"http://127.0.0.1:{port}"
    factories: dict[str, Callable[[], rh_common.Service]] = {
        "python": lambda: rh_common.python_execution(
            port, env, out_dir / "logs" / "python-execution.log", args.backend
        ),
        "rust": lambda: rh_common.rust_execution(
            port, env, out_dir / "logs" / "rust-execution.log"
        ),
    }
    results: dict[str, list[Any]] = {"python": [], "rust": []}
    for run in range(args.runs):
        for name, factory in factories.items():
            rh_common.clone(seed, db)
            service = factory()
            metrics: dict[str, Any] = {
                "run": run,
                "startup_s": round(service.start(), 2),
            }
            httpx.get(
                f"{url}/v1/accounts",
                headers=rh_market.headers(PERF_TENANT.token),
                timeout=60.0,
            )
            metrics["idle"] = _steady(url, service.pid, 15, 0)
            _intent_latency(url, 20)
            metrics["intent"] = _intent_latency(url, args.orders)
            metrics["throughput"] = _throughput(url, 8, args.orders // 8)
            metrics["resting"] = _cancel_latency(url, args.orders // 4)
            metrics["loaded"] = _steady(url, service.pid, 30, 5)
            service.stop()
            results[name].append(metrics)
            _LOG.info("%s run %d: %s", name, run, json.dumps(metrics)[:400])
            rh_common.write_json(out_dir / "results-partial.json", results)
    rh_common.drop(db)
    return results


def main() -> int:
    """Parses arguments and runs the benchmarks.

    Returns:
        Process exit code.
    """
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("target", choices=("market", "execution"))
    parser.add_argument(
        "--backend", choices=("sqlite", "postgres"), required=True
    )
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument(
        "--scale", choices=("full", "medium", "small"), default="full"
    )
    parser.add_argument("--requests", type=int, default=300)
    parser.add_argument("--clients", type=int, default=100)
    parser.add_argument("--stream-seconds", type=float, default=60.0)
    parser.add_argument("--orders", type=int, default=400)
    parser.add_argument("--port", type=int, default=19500)
    parser.add_argument(
        "--exclude-venue",
        action="append",
        default=[],
        choices=rh_common.VENUES,
        help="leave a venue out of the Market benchmark (repeatable), "
        "e.g. one that has banned the host",
    )
    parser.add_argument(
        "--work-dir",
        type=pathlib.Path,
        default=pathlib.Path("/dev/shm/joseph-rehearsal-perf"),  # noqa: S108 - a fixed tmpfs work directory.
        help="where SQLite working copies live (tmpfs by default)",
    )
    args = parser.parse_args()
    rh_common.exit_on_sigterm()
    stamp = datetime.datetime.now(datetime.UTC).strftime("%Y%m%dT%H%M%SZ")
    out_dir = (
        rh_common.DATA_ROOT / "perf" / f"{stamp}-{args.target}-{args.backend}"
    )
    out_dir.mkdir(parents=True)
    rh_common.setup_logging(out_dir / "perf.log")
    results: dict[str, Any] = {
        "target": args.target,
        "backend": args.backend,
        "args": {k: str(v) for k, v in vars(args).items()},
        "environment": environment(),
    }
    try:
        args.work_dir.mkdir(parents=True, exist_ok=True)
        if args.target == "market":
            results["runs"] = bench_market(args, out_dir)
        else:
            results["runs"] = bench_execution(args, out_dir)
    finally:
        rh_common.stop_all()
        for name in ("market", "execution"):
            rh_common.drop(rh_common.sqlite_db(args.work_dir, name))
    rh_common.write_json(out_dir / "results.json", results)
    sys.stdout.write(f"{out_dir / 'results.json'}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
