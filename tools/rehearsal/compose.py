# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

r"""Rehearses the Compose path of ``deploy/`` on the SQLite seed.

1. Builds the Python Market and Execution images from this checkout and
   loads the seed databases into fresh named volumes.
2. Starts the base stack (``market`` and ``execution``; the Terminal is not
   needed) with LIVE trading off and reads it back.
3. Adds the Rust helper with ``docker-compose.rust-market.yml``: Market
   relays BTCUSDT perpetual candles through it. Reads back again.
4. Takes the documented exit path: stops the helper and recreates Market
   from the base file alone. Reads back again and compares the databases.
5. Tears the project down with its volumes and local images.

Run from the repository root after the seed::

    uv run --project joseph-market-engine python tools/rehearsal/compose.py

The project is ``rh-compose``; results go to
``$JOSEPH_REHEARSAL_DATA/runs/<stamp>-compose-sqlite``.
"""

from __future__ import annotations

import argparse
import datetime
import json
import os
import pathlib
import subprocess
import sys
import time
from collections.abc import Sequence
from typing import Any

import httpx
import rh_common
import rh_execution
import rh_market

PROJECT = "rh-compose"
BASE = rh_common.REPO / "deploy" / "docker-compose.yml"
OVERLAY = rh_common.REPO / "deploy" / "docker-compose.rust-market.yml"
IMAGE_TAG = "rehearsal"
MARKET_PORT = 18800
EXECUTION_PORT = 18900


def _env_file(
    run_dir: pathlib.Path, tenants: Sequence[rh_common.Tenant]
) -> pathlib.Path:
    """Writes the Compose environment file of the rehearsal.

    Args:
        run_dir: Run directory.
        tenants: Seed tenants.

    Returns:
        The file.
    """
    secrets = rh_common.read_json(rh_common.DATA_ROOT / "seed" / "secrets.json")
    for name in ("secrets", "overview-data", "sp500-data"):
        (run_dir / name).mkdir(exist_ok=True)
    (run_dir / "secrets" / "ibkr_password").write_text("")
    values = {
        "JOSEPH_ENV": "production",
        "JOSEPH_DEV_TOKENS": rh_common.dev_tokens(tenants),
        "JOSEPH_SERVICE_TOKEN": rh_common.SERVICE_TOKEN,
        "JOSEPH_VAULT_MASTER_KEY": secrets["vault_master_key"],
        "JOSEPH_PREVIEW_SECRET": secrets["preview_secret"],
        "JOSEPH_LIVE_TRADING_ENABLED": "false",
        "JOSEPH_LIVE_STREAMS": "false",
        "JOSEPH_ENABLED_VENUES": ",".join(rh_common.VENUES),
        "JOSEPH_RUST_VENUES": ",".join(rh_common.VENUES),
        "JOSEPH_TW_DATA_SOURCE": "twse",
        "JOSEPH_BINANCE_ARCHIVE": "false",
        "JOSEPH_BITGET_ARCHIVE": "false",
        "JOSEPH_LIGHTER_ARCHIVE": "false",
        "JOSEPH_YAHOO_ENABLED": "false",
        "JOSEPH_MCP_SIGNING_KEY": "rh-mcp-signing-key-not-secret-0001",
        "MARKET_PORT": str(MARKET_PORT),
        "EXECUTION_PORT": str(EXECUTION_PORT),
        "WEB_PORT": "18300",
        "IMAGE_REGISTRY": "rh-local",
        "IMAGE_TAG": IMAGE_TAG,
        "JOSEPH_SECRETS_DIR": str(run_dir / "secrets"),
        "IBKR_PASSWORD_FILE": str(run_dir / "secrets" / "ibkr_password"),
        "JOSEPH_OVERVIEW_DATA_DIR": str(run_dir / "overview-data"),
        "JOSEPH_SP500_DATA_DIR": str(run_dir / "sp500-data"),
        "PLUGIN_GIT_TOKEN": "",
    }
    path = run_dir / "compose.env"
    path.write_text("".join(f"{k}={v}\n" for k, v in values.items()))
    return path


def _compose(
    env_file: pathlib.Path,
    files: Sequence[pathlib.Path],
    args: Sequence[str],
    log: pathlib.Path,
    timeout_s: float = 3600.0,
) -> float:
    """Runs ``docker compose`` and logs its output.

    Args:
        env_file: Environment file.
        files: Compose files.
        args: Subcommand and its arguments.
        log: Log file.
        timeout_s: Time budget.

    Returns:
        Seconds taken.

    Raises:
        RuntimeError: When the command fails.
    """
    argv = ["docker", "compose", "-p", PROJECT, "--env-file", str(env_file)]
    for file in files:
        argv += ["-f", str(file)]
    argv += list(args)
    begin = time.monotonic()
    with log.open("a") as out:
        out.write(f"\n$ {' '.join(argv)}\n")
        out.flush()
        done = subprocess.run(  # noqa: S603 - docker compose with fixed files.
            argv,
            stdout=out,
            stderr=subprocess.STDOUT,
            check=False,
            timeout=timeout_s,
            env={**os.environ, "PLUGIN_GIT_TOKEN": ""},
        )
    if done.returncode != 0:
        raise RuntimeError(f"{' '.join(args)} failed; see {log}")
    return time.monotonic() - begin


def _docker(args: Sequence[str]) -> str:
    """Runs a docker command.

    Args:
        args: Arguments after ``docker``.

    Returns:
        Standard output.
    """
    done = subprocess.run(  # noqa: S603 - docker with fixed arguments.
        ["docker", *args],  # noqa: S607 - docker from PATH.
        check=True,
        capture_output=True,
        text=True,
        timeout=600,
    )
    return done.stdout


def _service_log(
    env_file: pathlib.Path, files: Sequence[pathlib.Path], service: str
) -> str:
    """Returns a Compose service's log.

    Args:
        env_file: Environment file.
        files: Compose files.
        service: Service name.

    Returns:
        The log text.
    """
    argv = ["docker", "compose", "-p", PROJECT, "--env-file", str(env_file)]
    for file in files:
        argv += ["-f", str(file)]
    done = subprocess.run(  # noqa: S603 - docker compose with fixed files.
        [*argv, "logs", "--no-color", service],
        capture_output=True,
        text=True,
        check=False,
        timeout=120,
    )
    return done.stdout


def _wait_healthy(url: str, timeout_s: float = 300.0) -> float:
    """Waits until a health route answers 200.

    Args:
        url: Health URL.
        timeout_s: Budget.

    Returns:
        Seconds waited.

    Raises:
        RuntimeError: When it never answers.
    """
    begin = time.monotonic()
    while time.monotonic() - begin < timeout_s:
        try:
            if httpx.get(url, timeout=3.0).status_code == 200:
                return time.monotonic() - begin
        except httpx.HTTPError:
            pass
        time.sleep(1)
    raise RuntimeError(f"{url} not healthy after {timeout_s}s")


def _load_volume(volume: str, source: pathlib.Path, name: str) -> None:
    """Copies a SQLite database into a named volume owned by the app user.

    Args:
        volume: Docker volume.
        source: Database file.
        name: File name inside the volume.
    """
    _docker(
        [
            "run",
            "--rm",
            "--user",
            "root",
            "--entrypoint",
            "sh",
            "-v",
            f"{volume}:/v",
            "-v",
            f"{source.parent}:/seed:ro",
            f"rh-local/joseph-market-engine:{IMAGE_TAG}",
            "-c",
            f"cp /seed/{source.name} /v/{name} && chown 10001:10001 /v/{name}",
        ]
    )


def _dump_volume(
    volume: str, name: str, target: pathlib.Path
) -> rh_common.Database:
    """Copies a database out of a named volume.

    Args:
        volume: Docker volume.
        name: File name inside the volume.
        target: Directory receiving the copy.

    Returns:
        The copy.
    """
    target.mkdir(parents=True, exist_ok=True)
    _docker(
        [
            "run",
            "--rm",
            "--user",
            "root",
            "--entrypoint",
            "sh",
            "-v",
            f"{volume}:/v",
            "-v",
            f"{target}:/out",
            f"rh-local/joseph-market-engine:{IMAGE_TAG}",
            "-c",
            "python -c \"import sqlite3; s=sqlite3.connect('/v/"
            f"{name}'); d=sqlite3.connect('/out/{name}'); s.backup(d)\" "
            f"&& chmod 666 /out/{name}",
        ]
    )
    return rh_common.Database("sqlite", name, target / name)


def _reads(
    tenants: Sequence[rh_common.Tenant], picks: Sequence[Any]
) -> dict[str, Any]:
    """Reads the stack back through both public APIs.

    Args:
        tenants: Tenants.
        picks: Candle windows.

    Returns:
        Execution summary and snapshot, market catalog sizes and windows.
    """
    market = f"http://127.0.0.1:{MARKET_PORT}"
    execution = f"http://127.0.0.1:{EXECUTION_PORT}"
    token = tenants[0].token
    snap = rh_execution.snapshot(execution, tenants)
    catalog = rh_market.fetch_catalog(market, token)
    btc = httpx.get(
        f"{market}/v1/candles",
        params={
            "instrument_id": "binance:perp:BTCUSDT",
            "tf": "1m",
            "limit": "5",
        },
        headers=rh_market.headers(token),
        timeout=60.0,
    ).json()
    return {
        "execution": snap,
        "execution_summary": rh_execution.summarize(snap),
        "catalog_sizes": {v: len(i) for v, i in catalog.items()},
        "windows": rh_market.read_windows(market, token, picks),
        "btcusdt_1m_source": btc.get("source"),
        "btcusdt_1m_feed_state": btc.get("feed_state"),
    }


def run(args: argparse.Namespace) -> dict[str, Any]:  # noqa: PLR0915 - one scripted scenario.
    """Runs the Compose rehearsal.

    Args:
        args: Command line.

    Returns:
        Report.
    """
    stamp = datetime.datetime.now(datetime.UTC).strftime("%Y%m%dT%H%M%SZ")
    run_dir = rh_common.DATA_ROOT / "runs" / f"{stamp}-compose-sqlite"
    run_dir.mkdir(parents=True)
    rh_common.setup_logging(run_dir / "rehearsal.log")
    seed_dir = rh_common.DATA_ROOT / "seed"
    tenants = rh_common.load_tenants(seed_dir / "tenants.json")
    manifest = rh_common.read_json(seed_dir / "sqlite" / "manifest.json")
    plan = [
        rh_market.Series(**row)
        for row in rh_common.read_json(seed_dir / "sqlite" / "plan.json")
    ]
    picks = rh_market.sample_windows(
        [s for s in plan if s.venue in ("binance", "bybit")],
        manifest["history_end_ms"],
        1,
        seed=5,
    )[:12]
    env_file = _env_file(run_dir, tenants)
    log = run_dir / "compose.log"
    base = [BASE]
    both = [BASE, OVERLAY]
    report: dict[str, Any] = {"steps": [], "checks": {}}

    def step(name: str, seconds: float, **extra: object) -> None:
        """Records a step."""
        report["steps"].append(
            {"step": name, "seconds": round(seconds, 1), **extra}
        )
        rh_common.write_json(run_dir / "report.json", report)

    def check(name: str, passed: bool, detail: object = None) -> None:
        """Records a check."""
        report["checks"][name] = {"passed": bool(passed), "detail": detail}
        rh_common.write_json(run_dir / "report.json", report)

    try:
        step(
            "build python images",
            _compose(env_file, base, ["build", "market", "execution"], log),
        )
        step(
            "create containers and volumes",
            _compose(env_file, base, ["create", "market", "execution"], log),
        )
        _load_volume(
            f"{PROJECT}_market-data",
            seed_dir / "sqlite" / "market.db",
            "market.db",
        )
        _load_volume(
            f"{PROJECT}_execution-data",
            seed_dir / "sqlite" / "execution.db",
            "execution.db",
        )
        seconds = _compose(
            env_file, base, ["up", "-d", "market", "execution"], log
        )
        seconds += _wait_healthy(f"http://127.0.0.1:{EXECUTION_PORT}/health")
        step("base stack up on the seed", seconds)
        r1 = _reads(tenants, picks)
        rh_common.write_json(run_dir / "readback" / "r1-base.json", r1)
        check(
            "base stack serves the seed",
            r1["execution_summary"]["chains_valid"],
            r1["execution_summary"],
        )
        before = _dump_volume(
            f"{PROJECT}_execution-data", "execution.db", run_dir / "db-before"
        )

        seconds = _compose(env_file, both, ["build", "binance-rust-feed"], log)
        step("build rust helper image", seconds)
        seconds = _compose(
            env_file, both, ["up", "-d", "market", "binance-rust-feed"], log
        )
        seconds += _wait_healthy(f"http://127.0.0.1:{MARKET_PORT}/health")
        time.sleep(10)
        step("overlay up: market relays through the rust helper", seconds)
        r2 = _reads(tenants, picks)
        rh_common.write_json(run_dir / "readback" / "r2-overlay.json", r2)
        check(
            "overlay: execution readback unchanged",
            rh_execution.compare(
                r1["execution"], r2["execution"], appended_audit=True
            )["equal"],
            rh_execution.compare(
                r1["execution"], r2["execution"], appended_audit=True
            ),
        )
        cmp12 = rh_market.compare_windows(r1["windows"], r2["windows"])
        check(
            "overlay: candles identical",
            cmp12["bars_different"] == 0 and not cmp12["errors"],
            cmp12,
        )
        # Both feeds label Binance REST history ``binance.rest``, so the
        # relay shows in Market's request log instead.
        market_log = _service_log(env_file, both, "market")
        relayed = market_log.count("127.0.0.1:8040/v1/candles")
        (run_dir / "market-overlay.log").write_text(market_log)
        check(
            "overlay: market reads BTCUSDT perpetual candles from the helper",
            relayed > 0,
            {"relayed_candle_requests": relayed},
        )

        seconds = _compose(env_file, both, ["stop", "binance-rust-feed"], log)
        seconds += _compose(
            env_file, both, ["rm", "-f", "binance-rust-feed"], log
        )
        seconds += _compose(env_file, base, ["up", "-d", "market"], log)
        seconds += _wait_healthy(f"http://127.0.0.1:{MARKET_PORT}/health")
        step(
            "exit path: helper stopped, market recreated from the base file",
            seconds,
        )
        r3 = _reads(tenants, picks)
        rh_common.write_json(run_dir / "readback" / "r3-exit.json", r3)
        check(
            "exit path: native python feed again",
            r3["btcusdt_1m_source"] == r1["btcusdt_1m_source"],
            {"base": r1["btcusdt_1m_source"], "after": r3["btcusdt_1m_source"]},
        )
        check(
            "exit path: execution readback unchanged",
            rh_execution.compare(
                r1["execution"], r3["execution"], appended_audit=True
            )["equal"],
            rh_execution.compare(
                r1["execution"], r3["execution"], appended_audit=True
            ),
        )
        _compose(env_file, base, ["stop", "execution"], log)
        after = _dump_volume(
            f"{PROJECT}_execution-data", "execution.db", run_dir / "db-after"
        )
        same = rh_common.table_digests(before) == rh_common.table_digests(after)
        check("execution volume unchanged across the overlay", same)
        logs = subprocess.run(  # noqa: S603 - docker compose logs.
            ["docker", "compose", "-p", PROJECT, "logs", "--no-color"],  # noqa: S607 - docker from PATH.
            capture_output=True,
            text=True,
            check=False,
        )
        (run_dir / "containers.log").write_text(logs.stdout)
    finally:
        if not args.keep:
            down = ["down", "-v", "--remove-orphans"]
            if not args.keep_images:
                down += ["--rmi", "all"]
            _compose(env_file, both, down, log)
    report["passed"] = all(c["passed"] for c in report["checks"].values())
    rh_common.write_json(run_dir / "report.json", report)
    return report


def main() -> int:
    """Parses arguments and runs the rehearsal.

    Returns:
        Process exit code: 0 when every check passed.
    """
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--keep", action="store_true", help="leave the stack up"
    )
    parser.add_argument(
        "--keep-images", action="store_true", help="keep the built images"
    )
    rh_common.exit_on_sigterm()
    report = run(parser.parse_args())
    sys.stdout.write(
        json.dumps(
            {
                "passed": report["passed"],
                "checks": {k: v["passed"] for k, v in report["checks"].items()},
                "steps": report["steps"],
            },
            indent=1,
        )
        + "\n"
    )
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
