# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

r"""Builds a production-like dataset with the Python services.

The Python Market service runs on the keyless crypto venues (Binance,
Bybit, OKX, Coinbase, Kraken and Hyperliquid public market data) and the
Python Execution service prices PAPER and SHADOW orders from it through the
HTTP market gateway, as a deployment would. The script then:

1. saves the venues' instrument catalog;
2. provisions pseudonymous tenants: paper accounts, venue accounts with
   fake, vault-encrypted credentials, risk limits, tenant scripts, alert
   destinations, alert jobs, strategy activations and deployments;
3. in parallel for ``--live-minutes``: backfills the candle plan through
   the Market API (saving the final bars as the reference history), records
   the market stream, trades (market, limit, stop, bracket orders, amends,
   cancels, closes), forwards strategy signals and drills kill switches;
4. leaves a realistic end state (resting orders, open positions, engaged
   switches) and stops both services gracefully;
5. writes Terminal workspace exports and a manifest of volumes.

Run from the repository root, for example::

    uv run --project joseph-market-engine --with 'psycopg[binary]>=3.2,<4' \\
        python tools/rehearsal/seed.py --backend sqlite --scale full

Datasets land in ``$JOSEPH_REHEARSAL_DATA/seed`` (SQLite files) or in the
PostgreSQL databases ``rh_seed_market`` and ``rh_seed_execution``.
"""

from __future__ import annotations

import argparse
import base64
import concurrent.futures
import json
import logging
import pathlib
import random
import secrets
import sys
import time
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any

import httpx
import jsonschema
import referencing
import rh_common
import rh_execution
import rh_market

_LOG = logging.getLogger("rehearsal.seed")
SEED = 20261206
"""Seed of every generator, so a dataset can be rebuilt."""
TRADED = (
    "bybit:perp:BTCUSDT",
    "bybit:perp:ETHUSDT",
    "bybit:perp:SOLUSDT",
    "bybit:perp:XRPUSDT",
    "okx:spot:BTC-USDT",
    "okx:spot:ETH-USDT",
    "coinbase:spot:BTC-USD",
    "coinbase:spot:ETH-USD",
    "bybit:spot:S_BTCUSDT",
    "bybit:spot:S_ETHUSDT",
)
"""Instruments the tenants trade on real prices, also used by strategies and
alerts. The paper simulator reads a venue snapshot over REST for every
instrument with open orders or positions on each one-second tick: on
Binance that is four requests and on Hyperliquid info requests weighing 20
each, which would exhaust those venues' per-IP limits, so only Bybit
(600 requests per 5 s), OKX and Coinbase are traded.
"""
DEMO_VERSION = "rh-demo-trend:v1"
"""Strategy version of the bulk DEMO deployments."""
STREAMED = (
    ("binance:perp:BTCUSDT", "1m"),
    ("binance:perp:ETHUSDT", "1m"),
    ("binance:perp:SOLUSDT", "1m"),
    ("binance:perp:BTCUSDT", "5m"),
    ("bybit:perp:BTCUSDT", "1m"),
    ("bybit:spot:S_ETHUSDT", "1m"),
    ("okx:spot:BTC-USDT", "1m"),
    ("coinbase:spot:BTC-USD", "1m"),
    ("kraken:spot:XBTUSD", "1m"),
    ("hyperliquid:perp:BTC", "1m"),
    ("hyperliquid:perp:ETH", "5m"),
)
"""Series whose stream is recorded."""
_STRATEGIES = (
    "builtin:ema-trend-long",
    "builtin:rsi-reversion-short",
    "builtin:pivot-bounce-long",
)
_ALERTS = (
    ("builtin:volume-spike", {"multiplier": 2.5}),
    ("builtin:percent-change", {"threshold_pct": 0.3, "bars": 3}),
    ("builtin:ma-cross", {"fast_length": 9, "slow_length": 21}),
    ("builtin:rsi-level", {"overbought": 70, "oversold": 30}),
    ("builtin:breakout", {"length": 30}),
)
# A plain indicator saved as a tenant script (platform example, no
# strategy content).
_TENANT_SCRIPT = '''import joseph_script


class Midline(joseph_script.Indicator):
    """Plots the midpoint of each bar."""

    TITLE = "Midline {n}"

    def on_bar(self, bar):
        """Plots (high + low) / 2 of the bar."""
        self.plot("mid", (float(bar["high"]) + float(bar["low"])) / 2)
'''


def _paths(backend: str) -> dict[str, Any]:
    """Returns the dataset locations of a backend.

    Args:
        backend: ``sqlite`` or ``postgres``.

    Returns:
        Directories and databases.
    """
    seed_dir = rh_common.DATA_ROOT / "seed"
    out = seed_dir / backend
    if backend == "sqlite":
        market = rh_common.sqlite_db(out, "market")
        execution = rh_common.sqlite_db(out, "execution")
    else:
        market = rh_common.pg_db("rh_seed_market")
        execution = rh_common.pg_db("rh_seed_execution")
    return {
        "seed": seed_dir,
        "out": out,
        "market": market,
        "execution": execution,
    }


def identities(seed_dir: pathlib.Path, count: int) -> list[rh_common.Tenant]:
    """Returns the dataset's tenants and secrets, creating them once.

    Args:
        seed_dir: Seed directory.
        count: Tenants to create when none exist.

    Returns:
        Tenants.
    """
    path = seed_dir / "tenants.json"
    if not path.exists():
        tenants = rh_common.make_tenants(SEED, count)
        rh_common.write_json(path, [t.__dict__ for t in tenants])
    secret_path = seed_dir / "secrets.json"
    if not secret_path.exists():
        rh_common.write_json(
            secret_path,
            {
                "vault_master_key": base64.b64encode(
                    secrets.token_bytes(32)
                ).decode(),
                "preview_secret": secrets.token_hex(32),
            },
        )
    return rh_common.load_tenants(path)


def setup_market(
    market_url: str,
    tenant: rh_common.Tenant,
    rng: random.Random,
    traded: Sequence[str],
) -> dict[str, Any]:
    """Creates a tenant's scripts, alert destinations, jobs and activations.

    Args:
        market_url: Market origin.
        tenant: Tenant.
        rng: Seeded generator.
        traded: Instruments for jobs and activations.

    Returns:
        Created ids and the activations' strategy versions with modes and
        instruments.
    """
    created: dict[str, Any] = {"activations": [], "jobs": 0, "scripts": 0}
    with httpx.Client(
        base_url=market_url,
        timeout=120.0,
        headers={"Authorization": f"Bearer {tenant.token}"},
    ) as client:
        hooks = []
        for index in range(rng.choice((1, 2))):
            hook = f"hook-{index}"
            response = client.put(
                f"/v1/alerts/subscriptions/{hook}",
                json={
                    "subscription_id": hook,
                    "channel": "WEBHOOK",
                    "target": f"https://hooks.rehearsal.invalid/{tenant.user_id}/{index}",
                    "kinds": [
                        "CUSTOM_ALERT",
                        "ENTRY_CONFIRMED",
                        "POSITION_EXITED",
                    ],
                    "min_severity": "INFO",
                    "strategy_ids": [],
                    "enabled": index == 0,
                    "quiet_hours": None
                    if rng.random() < 0.6
                    else {
                        "start": "23:00",
                        "end": "07:00",
                        "tz": "Asia/Taipei",
                    },
                },
            )
            if response.status_code == 200 and index == 0:
                hooks.append(hook)
        if tenant.profile == "active":
            for index in range(rng.choice((1, 2))):
                slug = f"midline-{index}"
                body = {
                    "script_id": slug,
                    "kind": "indicator",
                    "name": f"Midline {index}",
                    "source": _TENANT_SCRIPT.format(n=index),
                }
                if client.post("/v1/scripts", json=body).status_code == 201:
                    created["scripts"] += 1
                    second = {**body, "expected_version": 1}
                    second["source"] = body["source"].replace("2\n", "2.0\n")
                    client.post(f"/v1/scripts/{slug}/versions", json=second)
        for script_id, inputs in rng.sample(_ALERTS, k=rng.choice((2, 3, 4))):
            response = client.post(
                "/v1/script-alerts",
                json={
                    "script_id": script_id,
                    "version": 0,
                    "instrument_id": rng.choice(traded[:10]),
                    "tf": rng.choice(("1m", "1m", "5m")),
                    "inputs": inputs,
                    "subscription_ids": hooks,
                    "enabled": True,
                    "history_bars": 300,
                },
            )
            created["jobs"] += response.status_code == 201
        for _ in range(1 if tenant.profile == "casual" else rng.choice((2, 3))):
            mode = rng.choice(("PAPER", "PAPER", "SHADOW", "ALERT_ONLY"))
            instruments = rng.sample(traded[:10], k=rng.choice((1, 2, 3)))
            response = client.post(
                "/v1/strategy-activations",
                json={
                    "script_id": rng.choice(_STRATEGIES),
                    "instrument_ids": instruments,
                    "tf": rng.choice(("1m", "5m")),
                    "mode": mode,
                    "history_bars": 300,
                },
            )
            if response.status_code == 201:
                activation = response.json()
                created["activations"].append(
                    {
                        "version": activation["strategy_version_id"],
                        "mode": mode,
                        "instruments": instruments,
                        "activation_id": activation["activation_id"],
                    }
                )
    return created


def write_workspaces(
    out_dir: pathlib.Path,
    tenants: Sequence[rh_common.Tenant],
    rng: random.Random,
    traded: Sequence[str],
) -> int:
    """Writes Terminal workspace exports and validates them.

    The Terminal keeps workspaces in the browser; exports are the only
    server-independent form, so they are the workspace fixtures.

    Args:
        out_dir: Target directory.
        tenants: Tenants.
        rng: Seeded generator.
        traded: Instruments for charts.

    Returns:
        Files written.

    Raises:
        jsonschema.ValidationError: When an export does not conform.
    """
    contracts = rh_common.REPO / "joseph-terminal/packages/contracts/schemas"
    resources = []
    for path in sorted(contracts.glob("*.schema.json")):
        contents = json.loads(path.read_text())
        resources.append(
            (contents["$id"], referencing.Resource.from_contents(contents))
        )
    validator = jsonschema.Draft202012Validator(
        {
            "$ref": "https://schemas.joseph.local/v1/workspace.schema.json"
            "#/$defs/WorkspaceExport"
        },
        registry=referencing.Registry().with_resources(resources),
    )
    now = rh_common.now_ms()
    written = 0
    for tenant in tenants:
        for index in range(rng.choice((1, 2, 3))):
            layout = rng.choice(("1", "2h", "2v", "4", "8"))
            panes = {"1": 1, "2h": 2, "2v": 2, "4": 4, "8": 8}[layout]
            charts = [
                {
                    "chart_id": f"chart-{n + 1}",
                    "instrument_id": rng.choice(traded),
                    "timeframe": rng.choice(
                        ("1m", "5m", "15m", "1h", "4h", "1d")
                    ),
                    "chart_type": rng.choice(
                        ("candles", "candles", "heikin_ashi")
                    ),
                    "price_scale": rng.choice(("linear", "log")),
                    "show_volume": rng.random() < 0.8,
                    "studies": [
                        {
                            "study_id": f"builtin:{s}",
                            "script_id": f"builtin:{s}",
                            "version": 0,
                            "kind": "indicator",
                            "name": s,
                            "visible": True,
                            "inputs": {},
                            "colors": {},
                            "style": {
                                "plots": {},
                                "levels": {},
                                "fills": {},
                                "precision": None,
                                "scale_labels": True,
                                "status_values": True,
                                "status_inputs": True,
                                "intervals": None,
                            },
                        }
                        for s in rng.sample(("ema", "sma", "rsi", "atr"), k=2)
                    ],
                    "link_group": rng.choice((None, "A", "B")),
                    "feed_mode": "AUTO",
                    "visible_range": None,
                }
                for n in range(panes)
            ]
            doc = {
                "format": "joseph.workspace-export",
                "schema_version": 2,
                "exported_at_ms": now,
                "workspace": {
                    "schema_version": 3,
                    "workspace_id": f"ws-{index}",
                    "name": rng.choice(
                        ("Main", "Scalping", "Swing", "Overview")
                    ),
                    "layout": layout,
                    "sync": {
                        "crosshair": True,
                        "instrument": False,
                        "timeframe": rng.random() < 0.3,
                        "viewport": False,
                    },
                    "active_chart_id": "chart-1",
                    "charts": charts,
                    "favorites": {
                        "timeframes": ["5m", "1h"],
                        "instruments": [],
                    },
                    "panels": {},
                    "updated_at_ms": now - rng.randrange(86_400_000),
                },
                "drawings": [],
            }
            validator.validate(doc)
            rh_common.write_json(
                out_dir / f"{tenant.tenant_id}-ws-{index}.json", doc
            )
            written += 1
    return written


def _trade_loop(  # noqa: PLR0917 - rehearsal helper; arguments mirror the API call.
    execution_url: str,
    tenants: Sequence[rh_common.Tenant],
    instruments: Sequence[rh_execution.Instrument],
    actions: int,
    seconds: float,
    results: dict[str, Any],
) -> None:
    """Spreads manual trading over the live period.

    Args:
        execution_url: Execution origin.
        tenants: Tenants.
        instruments: Instruments.
        actions: Total actions.
        seconds: Live period.
        results: Receives the outcome counts under ``trading``.
    """
    humans = sum(t.profile != "bot" for t in tenants) or 1
    results["trading"] = rh_execution.run_activity(
        execution_url,
        tenants,
        instruments,
        actions,
        SEED,
        workers=humans,
        deadline_s=seconds,
        pause_s=seconds * humans / max(1, actions) * 0.8,
    )


def _signal_and_switch_loop(  # noqa: PLR0917 - rehearsal helper; arguments mirror the API call.
    execution_url: str,
    tenants: Sequence[rh_common.Tenant],
    deployments: Sequence[Mapping[str, Any]],
    instruments: Sequence[rh_execution.Instrument],
    seconds: float,
    results: dict[str, Any],
) -> None:
    """Forwards strategy signals and drills kill switches.

    Args:
        execution_url: Execution origin.
        tenants: Tenants.
        deployments: ``{"tenant", "version", "mode", "instruments"}`` rows.
        instruments: Instruments (for marks).
        seconds: Live period.
        results: Receives counts under ``signals``.
    """
    rng = random.Random(SEED + 7)  # noqa: S311 - reproducible generated data, not security.
    counters = rh_execution.Counters()
    by_tenant = {t.tenant_id: t for t in tenants}
    sizing = {i.instrument_id: i for i in instruments}
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline and deployments:
        row = rng.choice(deployments)
        tenant = by_tenant[row["tenant"]]
        instrument_id = rng.choice(row["instruments"])
        trader = rh_execution.Trader(
            execution_url, tenant, rng, [sizing[instrument_id]], counters
        )
        mark = trader.mark(sizing[instrument_id])
        trader.close()
        if mark is not None:
            rh_execution.send_signal(
                execution_url,
                tenant,
                row["version"],
                instrument_id,
                mark,
                row["mode"],
                rng,
                counters,
            )
        if rng.random() < 0.05:
            account = f"acct-paper-{tenant.tenant_id}"
            for engage in (True, False):
                status = rh_execution.kill_switch(
                    execution_url,
                    tenant,
                    "ACCOUNT",
                    account,
                    engage,
                    engage,
                    "drill" if engage else "drill over",
                )
                counters.add("kill_switch", status)
                time.sleep(rng.uniform(1, 5))
        time.sleep(rng.uniform(2, 8))
    results["signals"] = dict(sorted(counters.actions.items()))


def real_fills(
    execution_url: str,
    tenants: Sequence[rh_common.Tenant],
    catalog: Mapping[str, Sequence[Any]],
) -> dict[str, int]:
    """Opens and closes a few small positions on the Binance BTC perpetual.

    Only Binance and Hyperliquid have order books in the Market service,
    and the paper simulator needs one to fill a market order; every order
    of the live phase is on venues without one. The simulator also reads a
    Binance snapshot on each tick while a position is open, so this step
    stays short and flattens what it opened.

    Args:
        execution_url: Execution origin (HTTP gateway).
        tenants: Tenants.
        catalog: Market catalog (for the sizing rules).

    Returns:
        Outcome counts.
    """
    counters = rh_execution.Counters()
    btc = rh_execution.instruments_from_catalog(
        catalog, ["binance:perp:BTCUSDT"]
    )
    for index, tenant in enumerate(
        [t for t in tenants if t.profile == "active"][:3]
    ):
        trader = rh_execution.Trader(
            execution_url,
            tenant,
            random.Random(SEED + 17 + index),  # noqa: S311 - reproducible generated data, not security.
            btc,
            counters,
        )
        mark = trader.mark(btc[0])
        if mark is not None:
            for side in ("buy", "sell", "buy"):
                trader.submit(
                    "real_market",
                    trader.intent(
                        btc[0],
                        side=side,
                        mode="PAPER",
                        quantity_base=trader.qty(btc[0], mark),
                    ),
                )
        time.sleep(5)
        for _ in range(3):
            trader.close_one()
        trader.close()
    time.sleep(5)
    return dict(sorted(counters.actions.items()))


def bulk_demo(
    execution_url: str, tenants: Sequence[rh_common.Tenant], actions: int
) -> dict[str, Any]:
    """Trades the DEMO instruments in volume and forwards DEMO signals.

    Args:
        execution_url: Execution origin (static gateway).
        tenants: Tenants.
        actions: Manual actions across tenants.

    Returns:
        Outcome counts.
    """
    rng = random.Random(SEED + 11)  # noqa: S311 - reproducible generated data, not security.
    counters = rh_execution.Counters()
    ids = [i.instrument_id for i in rh_execution.MOCK_INSTRUMENTS]
    for tenant in tenants:
        rh_execution.deploy(
            execution_url, tenant, DEMO_VERSION, "PAPER", ids, counters
        )
    trading = rh_execution.run_activity(
        execution_url,
        tenants,
        rh_execution.MOCK_INSTRUMENTS,
        actions,
        SEED + 13,
        workers=6,
    )
    for _ in range(actions // 10):
        tenant = rng.choice(tenants)
        instrument = rng.choice(rh_execution.MOCK_INSTRUMENTS)
        trader = rh_execution.Trader(
            execution_url, tenant, rng, [instrument], counters
        )
        mark = trader.mark(instrument)
        trader.close()
        if mark is not None:
            rh_execution.send_signal(
                execution_url,
                tenant,
                DEMO_VERSION,
                instrument.instrument_id,
                mark,
                "PAPER",
                rng,
                counters,
            )
    return {
        "trading": trading,
        "signals": dict(sorted(counters.actions.items())),
    }


def run(args: argparse.Namespace) -> dict[str, Any]:  # noqa: PLR0915 - one scripted scenario, read top to bottom.
    """Builds one backend's dataset.

    Args:
        args: Command line.

    Returns:
        Manifest.
    """
    paths = _paths(args.backend)
    out: pathlib.Path = paths["out"]
    out.mkdir(parents=True, exist_ok=True)
    tenants = identities(paths["seed"], args.tenants)
    keys = rh_common.read_json(paths["seed"] / "secrets.json")
    rng = random.Random(SEED)  # noqa: S311 - reproducible generated data, not security.
    market_db: rh_common.Database = paths["market"]
    execution_db: rh_common.Database = paths["execution"]
    rh_common.create_empty(market_db)
    rh_common.create_empty(execution_db)
    market_url = f"http://127.0.0.1:{args.port}"
    execution_url = f"http://127.0.0.1:{args.port + 100}"
    market = rh_common.python_market(
        args.port,
        market_db,
        tenants,
        out / "logs" / "python-market.log",
        {
            "JOSEPH_FORWARD_SIGNALS": "true",
            "JOSEPH_EXECUTION_URL": execution_url,
            "JOSEPH_WEBHOOK_SECRET": "rh-webhook-secret-not-used-0001",
            "JOSEPH_STRATEGY_INTERVAL_S": "30",
            # Recording backfills each used instrument over REST trade
            # history (Binance aggTrades weigh 20 each), so keep it small.
            "JOSEPH_TRADE_RECORD_MAX_INSTRUMENTS": "2",
            "JOSEPH_TRADE_BACKFILL_MAX_CALLS": "3",
        },
    )
    execution = rh_common.python_execution(
        args.port + 100,
        rh_common.execution_env(execution_db, tenants, keys, market_url),
        out / "logs" / "python-execution.log",
        args.backend,
    )
    manifest: dict[str, Any] = {
        "backend": args.backend,
        "scale": args.scale,
        "started_ms": rh_common.now_ms(),
        "tenants": len(tenants),
    }
    begin = time.monotonic()
    market.start()
    execution.start()
    try:
        token = tenants[0].token
        catalog = rh_market.fetch_catalog(market_url, token)
        rh_common.write_json(out / "catalog.json", catalog)
        manifest["catalog"] = {v: len(i) for v, i in catalog.items()}
        manifest["catalog_total"] = rh_market.save_instrument_file(
            catalog, out / "instruments.json"
        )
        instruments = rh_execution.instruments_from_catalog(catalog, TRADED)
        counters = rh_execution.Counters()
        accounts = {
            t.tenant_id: rh_execution.setup_tenant(
                execution_url, t, rng, counters
            )
            for t in tenants
        }
        market_setup = {
            t.tenant_id: setup_market(market_url, t, rng, TRADED)
            for t in tenants
        }
        deployments = []
        for tenant in tenants:
            for activation in market_setup[tenant.tenant_id]["activations"]:
                if activation["mode"] == "ALERT_ONLY":
                    continue
                deployment = rh_execution.deploy(
                    execution_url,
                    tenant,
                    activation["version"],
                    activation["mode"],
                    activation["instruments"],
                    counters,
                )
                if deployment:
                    deployments.append(
                        {"tenant": tenant.tenant_id, **activation}
                    )
        manifest["setup"] = {
            "counts": dict(sorted(counters.actions.items())),
            "connected_accounts": sum(
                len(a["connected"]) for a in accounts.values()
            ),
            "tenant_scripts": sum(m["scripts"] for m in market_setup.values()),
            "alert_jobs": sum(m["jobs"] for m in market_setup.values()),
            "activations": sum(
                len(m["activations"]) for m in market_setup.values()
            ),
            "deployments": len(deployments),
        }
        rh_common.write_json(out / "deployments.json", deployments)
        end_ms = rh_common.now_ms() // 86_400_000 * 86_400_000
        manifest["history_end_ms"] = end_ms
        plan = rh_market.candle_plan(catalog, args.scale)
        rh_common.write_json(out / "plan.json", [s.__dict__ for s in plan])
        live_s = args.live_minutes * 60
        results: dict[str, Any] = {}

        def backfill() -> None:
            """Backfills the plan through Python and keeps the reference."""
            if args.skip_reference:
                return
            outcome = rh_market.backfill(
                market_url,
                token,
                plan,
                end_ms,
                reference_dir=paths["seed"] / "reference",
            )
            results["backfill"] = outcome.__dict__

        def stream() -> None:
            """Records the market stream for the live period."""
            results["stream"] = rh_market.record_stream(
                market_url,
                token,
                STREAMED,
                live_s,
                out / "stream.jsonl.gz",
            )

        jobs = [
            backfill,
            stream,
            lambda: _trade_loop(
                execution_url,
                tenants,
                instruments,
                args.actions,
                live_s,
                results,
            ),
            lambda: _signal_and_switch_loop(
                execution_url,
                tenants,
                deployments,
                instruments,
                live_s,
                results,
            ),
        ]
        with concurrent.futures.ThreadPoolExecutor(len(jobs)) as pool:
            for future in [pool.submit(job) for job in jobs]:
                future.result()
        manifest.update(results)
        manifest["real_fills"] = real_fills(execution_url, tenants, catalog)
        # Bulk DEMO trading: the same service restarted on the static
        # gateway, so volume costs the venues nothing.
        execution.stop()
        execution = rh_common.python_execution(
            args.port + 100,
            rh_common.execution_env(execution_db, tenants, keys, None),
            out / "logs" / "python-execution.log",
            args.backend,
        )
        execution.start()
        manifest["bulk"] = bulk_demo(execution_url, tenants, args.bulk_actions)
        # Leave production-like loose ends: engaged switches on two tenants
        # and resting orders everywhere else.
        for tenant in tenants[:2]:
            rh_execution.kill_switch(
                execution_url,
                tenant,
                "GLOBAL" if tenant is tenants[0] else "ACCOUNT",
                None
                if tenant is tenants[0]
                else f"acct-paper-{tenant.tenant_id}",
                True,
                False,
                "left engaged by the seed",
            )
        snap = rh_execution.snapshot(execution_url, tenants)
        manifest["execution_api"] = rh_execution.summarize(snap)
    finally:
        rh_common.stop_all()
    manifest["workspaces"] = write_workspaces(
        paths["seed"] / "workspaces",
        tenants,
        random.Random(SEED),  # noqa: S311 - reproducible generated data, not security.
        TRADED,
    )
    manifest["seconds"] = round(time.monotonic() - begin, 1)
    manifest["venue_requests"] = rh_common.venue_requests(
        out / "logs" / "python-market.log"
    )
    manifest["rows"] = {
        "market": rh_common.row_counts(market_db),
        "execution": rh_common.row_counts(execution_db),
    }
    manifest["bytes"] = {
        "market": rh_common.size_bytes(market_db),
        "execution": rh_common.size_bytes(execution_db),
    }
    rh_common.write_json(out / "manifest.json", manifest)
    return manifest


def leave_loose_ends(
    execution_url: str, tenants: Sequence[rh_common.Tenant]
) -> None:
    """Engages a GLOBAL switch on one tenant and an ACCOUNT one on another.

    Args:
        execution_url: Execution origin.
        tenants: Tenants.
    """
    rh_execution.kill_switch(
        execution_url, tenants[0], "GLOBAL", None, True, False, "left engaged"
    )
    rh_execution.kill_switch(
        execution_url,
        tenants[1],
        "ACCOUNT",
        f"acct-paper-{tenants[1].tenant_id}",
        True,
        False,
        "left engaged",
    )


def finish(args: argparse.Namespace) -> dict[str, Any]:
    """Runs the steps after the live period on an existing dataset.

    For a seed whose live period completed but whose script stopped before
    the bulk DEMO phase: the databases keep everything written so far.

    Args:
        args: Command line.

    Returns:
        Manifest.
    """
    paths = _paths(args.backend)
    out: pathlib.Path = paths["out"]
    tenants = rh_common.load_tenants(paths["seed"] / "tenants.json")
    keys = rh_common.read_json(paths["seed"] / "secrets.json")
    execution_db: rh_common.Database = paths["execution"]
    catalog = rh_common.read_json(out / "catalog.json")
    manifest: dict[str, Any] = {
        "backend": args.backend,
        "scale": args.scale,
        "tenants": len(tenants),
        "finished_separately": args.note,
        "catalog": {v: len(i) for v, i in catalog.items()},
        "catalog_total": sum(len(i) for i in catalog.values()),
        "history_end_ms": rh_common.now_ms() // 86_400_000 * 86_400_000,
    }
    if (out / "real_fills.json").exists():
        manifest["real_fills"] = rh_common.read_json(out / "real_fills.json")
    execution_url = f"http://127.0.0.1:{args.port + 100}"
    begin = time.monotonic()
    execution = rh_common.python_execution(
        args.port + 100,
        rh_common.execution_env(execution_db, tenants, keys, None),
        out / "logs" / "python-execution.log",
        args.backend,
    )
    market = rh_common.python_market(
        args.port,
        paths["market"],
        tenants,
        out / "logs" / "python-market.log",
        {"JOSEPH_STRATEGY_INTERVAL_S": "30"},
    )
    market.start()
    execution.start()
    try:
        with concurrent.futures.ThreadPoolExecutor(1) as pool:
            stream = pool.submit(
                rh_market.record_stream,
                f"http://127.0.0.1:{args.port}",
                tenants[0].token,
                STREAMED,
                args.live_minutes * 60,
                out / "stream.jsonl.gz",
            )
            manifest["bulk"] = bulk_demo(
                execution_url, tenants, args.bulk_actions
            )
            manifest["stream"] = stream.result()
        leave_loose_ends(execution_url, tenants)
        snap = rh_execution.snapshot(execution_url, tenants)
        manifest["execution_api"] = rh_execution.summarize(snap)
    finally:
        rh_common.stop_all()
    manifest["workspaces"] = len(list((paths["seed"] / "workspaces").glob("*")))
    manifest["seconds"] = round(time.monotonic() - begin, 1)
    manifest["venue_requests"] = rh_common.venue_requests(
        out / "logs" / "python-market.log"
    )
    manifest["rows"] = {
        "market": rh_common.row_counts(paths["market"]),
        "execution": rh_common.row_counts(execution_db),
    }
    manifest["bytes"] = {
        "market": rh_common.size_bytes(paths["market"]),
        "execution": rh_common.size_bytes(execution_db),
    }
    rh_common.write_json(out / "manifest.json", manifest)
    return manifest


def main() -> int:
    """Parses arguments and builds the dataset.

    Returns:
        Process exit code.
    """
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--backend", choices=("sqlite", "postgres"), required=True
    )
    parser.add_argument(
        "--scale", choices=("full", "medium", "small"), default="full"
    )
    parser.add_argument("--tenants", type=int, default=12)
    parser.add_argument(
        "--actions",
        type=int,
        default=900,
        help="manual actions on real prices over the live period",
    )
    parser.add_argument(
        "--bulk-actions",
        type=int,
        default=6000,
        help="manual actions on the DEMO instruments afterwards",
    )
    parser.add_argument("--live-minutes", type=float, default=60.0)
    parser.add_argument("--port", type=int, default=18000)
    parser.add_argument(
        "--skip-reference",
        action="store_true",
        help="do not backfill the reference history (it is shared)",
    )
    parser.add_argument(
        "--finish-only",
        action="store_true",
        help="run only the steps after the live period on existing data",
    )
    parser.add_argument("--note", default="", help="manifest note")
    args = parser.parse_args()
    rh_common.exit_on_sigterm()
    rh_common.setup_logging(
        rh_common.DATA_ROOT / "seed" / args.backend / "logs" / "seed.log"
    )
    manifest = finish(args) if args.finish_only else run(args)
    sys.stdout.write(json.dumps(manifest, indent=1, sort_keys=True) + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
