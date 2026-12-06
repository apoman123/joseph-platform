# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

r"""Rehearses the Python -> Rust cutover and the rollback on a seed dataset.

``market``: the Python Market service reads the seed database; it stops and
the Rust Market service starts on the same database, serves the catalog and
the candle history, backfills its candle cache and streams live data; it
restarts once (its cache must survive); then the Python service starts
again on the database Rust wrote. Each step reads the public API back and
hashes every table.

``execution``: the Python Execution service reads the seed database;
exposure is paused (a GLOBAL kill switch per tenant), resting PAPER and
SHADOW orders are canceled and the outbox drains until the Rust
``handover-report`` says ``ready_to_hand_over``; Python stops and Rust
starts as the writer, the reports and the API readback must match; Rust
releases the switches and trades; the same handover runs back to Python.
Two crash drills follow: a burst of orders, then SIGKILL of the writer,
and the other service must finish the pending submissions without a
duplicate order.

Both services run on the static DEMO market gateway here, because the Rust
service has no HTTP market gateway yet; the seed's real-price orders read
back unchanged.

Run from the repository root after ``cargo build --release`` and the seed::

    uv run --project joseph-market-engine --with 'psycopg[binary]>=3.2,<4' \\
        python tools/rehearsal/rehearse.py market --backend sqlite

Results go to ``$JOSEPH_REHEARSAL_DATA/runs/<stamp>-<service>-<backend>``.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import contextlib
import datetime
import gzip
import json
import logging
import os
import pathlib
import random
import subprocess
import sys
import time
from collections.abc import Callable
from collections.abc import Iterator
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any

import httpx
import rh_common
import rh_execution
import rh_market

_LOG = logging.getLogger("rehearsal.run")
RUST_TABLES = ("candle_cache", "candle_cache_coverage", "instrument_catalog")
"""Market tables only the Rust service writes."""
PYTHON_LIVE_TABLES = (
    "alert_outbox",
    "python_script_jobs",
    "signals",
    "trade_seconds",
    "trade_minutes",
    "trade_coverage",
    "strategy_activations",
    "outbox",
    "inbox",
    "mcp_resource_keys",
)
"""Market tables the Python service writes by itself while it runs (alert
jobs keep evaluating; activations, trade recording and the alert outbox are
paused in the rehearsal)."""
_JOB_PROGRESS = {
    "last_checked_ms",
    "last_processed_ms",
    "emitted",
    "last_error",
}
DRILL_TENANT = rh_common.Tenant(
    tenant_id="tn-crashdrill0",
    user_id="usr-crashdrill0",
    token="rh_crash_drill_token_000000000000",  # noqa: S106 - local token.
    profile="active",
)
"""Tenant whose paper account the crash drills' bursts trade (its order
counts are checked for duplicates)."""
SEARCHES = ("BTC", "ETH", "SOL", "PEPE", "XBT", "DOGE", "USDC")
"""Instrument searches compared across services."""


class Recorder:
    """Collects timed steps and checks into a report.

    Attributes:
        run_dir: Run directory.
        report: Report under construction.
    """

    def __init__(self, run_dir: pathlib.Path, meta: Mapping[str, Any]) -> None:
        """Initializes the recorder.

        Args:
            run_dir: Run directory.
            meta: Report header.
        """
        self.run_dir = run_dir
        self.report: dict[str, Any] = {**meta, "steps": [], "checks": {}}

    @contextlib.contextmanager
    def step(self, name: str) -> Iterator[dict[str, Any]]:
        """Times a step; the body may add details to the yielded dict.

        Args:
            name: Step name.

        Yields:
            Details of the step.
        """
        details: dict[str, Any] = {}
        _LOG.info("step %s", name)
        begin = time.monotonic()
        try:
            yield details
        finally:
            entry = {
                "step": name,
                "seconds": round(time.monotonic() - begin, 2),
            }
            self.report["steps"].append({**entry, **details})
            self.save()

    def check(self, name: str, passed: bool, detail: object = None) -> None:
        """Records a pass/fail check.

        Args:
            name: Check name.
            passed: Outcome.
            detail: Supporting data.
        """
        _LOG.info("check %s: %s", name, "PASS" if passed else "FAIL")
        self.report["checks"][name] = {"passed": bool(passed), "detail": detail}
        self.save()

    def dump(self, name: str, value: object) -> None:
        """Saves a readback next to the report.

        Args:
            name: File stem.
            value: JSON value.
        """
        rh_common.write_json(self.run_dir / "readback" / f"{name}.json", value)

    def save(self) -> None:
        """Writes the report."""
        self.report["passed"] = all(
            c["passed"] for c in self.report["checks"].values()
        )
        rh_common.write_json(self.run_dir / "report.json", self.report)


def _run_dir(service: str, backend: str) -> pathlib.Path:
    """Creates a run directory.

    Args:
        service: ``market`` or ``execution``.
        backend: ``sqlite`` or ``postgres``.

    Returns:
        New directory.
    """
    stamp = datetime.datetime.now(datetime.UTC).strftime("%Y%m%dT%H%M%SZ")
    path = rh_common.DATA_ROOT / "runs" / f"{stamp}-{service}-{backend}"
    path.mkdir(parents=True)
    return path


def _seed_db(service: str, backend: str) -> rh_common.Database:
    """Returns the seed database of a service.

    Args:
        service: ``market`` or ``execution``.
        backend: ``sqlite`` or ``postgres``.

    Returns:
        The seed database.
    """
    if backend == "sqlite":
        return rh_common.sqlite_db(
            rh_common.DATA_ROOT / "seed" / "sqlite", service
        )
    return rh_common.pg_db(f"rh_seed_{service}")


def _work_db(
    service: str, backend: str, run_dir: pathlib.Path
) -> rh_common.Database:
    """Returns the scratch database of a run.

    Args:
        service: ``market`` or ``execution``.
        backend: ``sqlite`` or ``postgres``.
        run_dir: Run directory.

    Returns:
        The scratch database.
    """
    if backend == "sqlite":
        return rh_common.sqlite_db(run_dir, service)
    return rh_common.pg_db(f"rh_run_{service}")


def _digest_diff(
    before: Mapping[str, Mapping[str, object]],
    after: Mapping[str, Mapping[str, object]],
    skip: Sequence[str] = (),
) -> dict[str, Any]:
    """Compares two sets of table digests.

    Args:
        before: Earlier digests.
        after: Later digests.
        skip: Tables left out.

    Returns:
        Changed, added and removed tables.
    """
    names = (set(before) | set(after)) - set(skip)
    changed = sorted(
        n for n in names if n in before and n in after and before[n] != after[n]
    )
    return {
        "changed": {n: [before[n], after[n]] for n in changed},
        "added": sorted(n for n in names if n not in before),
        "removed": sorted(n for n in names if n not in after),
    }


# --- Market ------------------------------------------------------------------

_MARKET_VOLATILE = {"as_of_ms", "trace_id"}


def _market_state(base_url: str, tenants: Sequence[rh_common.Tenant]) -> Any:
    """Reads every tenant's Python-only Market state.

    Args:
        base_url: Python Market origin.
        tenants: Tenants.

    Returns:
        Alert destinations, alert jobs, activations, signals and scripts by
        tenant.
    """
    paths = {
        "subscriptions": ("/v1/alerts/subscriptions", {}),
        "alert_jobs": ("/v1/script-alerts", {}),
        "activations": ("/v1/strategy-activations", {}),
        "signals": ("/v1/signals", {"limit": "500"}),
        "scripts": ("/v1/scripts", {}),
    }
    state = {}
    for tenant in tenants:
        with httpx.Client(
            base_url=base_url,
            timeout=120.0,
            headers=rh_market.headers(tenant.token),
        ) as client:
            state[tenant.tenant_id] = {
                name: _clean(client.get(path, params=params))
                for name, (path, params) in paths.items()
            }
    return state


def _clean(response: httpx.Response) -> Any:
    """Drops read-time fields from a response.

    Args:
        response: HTTP response.

    Returns:
        Status and body without ``as_of_ms`` and ``trace_id``.
    """
    try:
        body: Any = response.json()
    except ValueError:
        body = response.text
    if isinstance(body, dict):
        body = {k: v for k, v in body.items() if k not in _MARKET_VOLATILE}
    return {"status": response.status_code, "body": body}


def _market_reads(
    rec: Recorder,
    name: str,
    base_url: str,
    token: str,
    picks: Sequence[tuple[rh_market.Series, int, int]],
) -> dict[str, Any]:
    """Reads the catalog, searches and candle windows of a Market service.

    Args:
        rec: Recorder (saves the readback).
        name: Readback name.
        base_url: Market origin.
        token: Bearer token.
        picks: Candle windows.

    Returns:
        ``catalog``, ``search`` and ``windows``.
    """
    reads = {
        "catalog": rh_market.fetch_catalog(base_url, token),
        "search": rh_market.search(base_url, token, SEARCHES),
        "windows": rh_market.read_windows(base_url, token, picks),
    }
    rec.dump(name, reads)
    return reads


def rehearse_market(args: argparse.Namespace) -> dict[str, Any]:  # noqa: PLR0915 - one scripted scenario, read top to bottom.
    """Runs the Market cutover and rollback.

    Args:
        args: Command line.

    Returns:
        Report.
    """
    run_dir = _run_dir("market", args.backend)
    rh_common.setup_logging(run_dir / "rehearsal.log")
    seed_dir = rh_common.DATA_ROOT / "seed"
    tenants = rh_common.load_tenants(seed_dir / "tenants.json")
    token = tenants[0].token
    seed_out = seed_dir / args.backend
    manifest = rh_common.read_json(seed_out / "manifest.json")
    plan = [
        rh_market.Series(**row)
        for row in rh_common.read_json(seed_out / "plan.json")
    ]
    full_plan = rh_market.candle_plan(
        rh_common.read_json(seed_out / "catalog.json"), args.scale
    )
    end_ms = manifest["history_end_ms"]
    picks = rh_market.sample_windows(plan, end_ms, args.windows, seed=7)
    # Every deep (1m) series, then a reproducible sample of the rest.
    deep = [p for p in picks if p[0].tf == "1m"]
    rest = [p for p in picks if p[0].tf != "1m"]
    random.Random(7).shuffle(rest)  # noqa: S311 - reproducible generated data, not security.
    picks = deep + rest[: max(0, args.max_windows - len(deep))]
    rec = Recorder(
        run_dir,
        {
            "service": "market",
            "backend": args.backend,
            "started_utc": datetime.datetime.now(datetime.UTC).isoformat(),
            "seed_manifest": str(seed_out / "manifest.json"),
            "windows": len(picks),
            "backfill_scale": args.scale,
            "rust_scripts": args.rust_scripts,
        },
    )
    seed_db = _seed_db("market", args.backend)
    db = _work_db("market", args.backend, run_dir)
    port = args.port
    url = f"http://127.0.0.1:{port}"
    quiet = {
        # Keep Python's own loops from changing the readback between steps.
        "JOSEPH_STRATEGY_ACTIVATIONS_ENABLED": "false",
        "JOSEPH_ALERT_INTERVAL_S": "86400",
        "JOSEPH_TRADE_RECORDING": "false",
    }
    instruments_file = run_dir / "instruments.json"

    def python() -> rh_common.Service:
        """Returns the Python Market service on the run database."""
        return rh_common.python_market(
            port, db, tenants, run_dir / "logs" / "python-market.log", quiet
        )

    def rust() -> rh_common.Service:
        """Returns the Rust Market service on the run database."""
        extra = {}
        if args.rust_scripts:
            # The ported scripts API and its activation loop, with the same
            # pauses as the Python reads (forwarding off).
            extra = {
                "JOSEPH_RUST_PYTHON_WORKER": json.dumps(
                    [str(rh_common.MARKET_DIR / ".venv" / "bin" / "python")]
                ),
                "JOSEPH_FORWARD_SIGNALS": "false",
                "JOSEPH_STRATEGY_INTERVAL_S": "30",
            }
        return rh_common.rust_market(
            port,
            db,
            tenants,
            run_dir / "logs" / "rust-market.log",
            instruments_file,
            extra,
        )

    try:
        with rec.step("copy seed database") as d:
            rh_common.clone(seed_db, db)
            d["bytes"] = rh_common.size_bytes(db)
            d["rows"] = rh_common.row_counts(db)
        digests: dict[str, Any] = {"seed": rh_common.table_digests(db)}

        with rec.step("python reads the seed") as d:
            service = python()
            d["startup_s"] = service.start()
            p1 = _market_reads(rec, "p1-python", url, token, picks)
            p1_state = _market_state(url, tenants)
            rec.dump("p1-python-state", p1_state)
            rh_market.save_instrument_file(p1["catalog"], instruments_file)
            d["stop_s"] = service.stop()
        digests["after_python"] = rh_common.table_digests(db)
        diff = _digest_diff(digests["seed"], digests["after_python"])
        rec.check(
            "python run changes only the tables it writes while running",
            set(diff["changed"]) <= set(PYTHON_LIVE_TABLES),
            diff,
        )

        with rec.step("rust reads the python database") as d:
            service = rust()
            d["startup_s"] = service.start()
            r1 = _market_reads(rec, "r1-rust", url, token, picks)
        rec.check(
            "catalog identical (python -> rust)",
            _catalog_equal(p1["catalog"], r1["catalog"]),
            rh_market.compare_catalogs(p1["catalog"], r1["catalog"]),
        )
        rec.check(
            "search ranking identical (python -> rust)",
            p1["search"] == r1["search"],
            {"python": p1["search"], "rust": r1["search"]},
        )
        windows = rh_market.compare_windows(p1["windows"], r1["windows"])
        rec.check(
            "candles and gaps identical (python -> rust)",
            _windows_equal(windows),
            windows,
        )
        reference = rh_market.compare_reference(
            seed_dir / "reference", r1["windows"], plan
        )
        rec.check(
            "rust candles equal the seed reference",
            reference["different"] == 0,
            reference,
        )

        with rec.step("rust backfills its cache and streams live") as d:
            outcome = rh_market.backfill(url, token, full_plan, end_ms)
            d["backfill"] = outcome.__dict__
            live_start_ms = rh_common.now_ms()
            d["stream"] = rh_market.record_stream(
                url,
                token,
                _streamed(plan),
                args.live_minutes * 60,
                run_dir / "rust-stream.jsonl.gz",
            )
            d["cache_rows"] = _rows(db, RUST_TABLES)
            r_live = _market_reads(
                rec, "r2-rust-after-backfill", url, token, picks
            )
            d["stop_s"] = service.stop()
        rec.check(
            "rust stream delivered final bars",
            sum(d["stream"]["final_bars"].values()) > 0
            and d["stream"]["sequence_increasing"],
            d["stream"],
        )
        saved = _streamed_finals_saved(
            db, run_dir / "rust-stream.jsonl.gz", live_start_ms
        )
        rec.check(
            "rust saved the streamed final bars",
            saved["finals"] > 0
            and not saved["missing"]
            and not saved["different"],
            saved,
        )
        digests["after_rust"] = rh_common.table_digests(db)
        diff = _digest_diff(
            digests["after_python"], digests["after_rust"], RUST_TABLES
        )
        rec.check(
            "rust leaves the python tables unchanged"
            if not args.rust_scripts
            else "rust changes only the tables its script loops write",
            not set(diff["changed"])
            - set(() if not args.rust_scripts else PYTHON_LIVE_TABLES)
            and not diff["removed"],
            diff,
        )

        with rec.step("rust restarts on its own cache") as d:
            service = rust()
            d["startup_s"] = service.start()
            r3 = _market_reads(rec, "r3-rust-restart", url, token, picks)
            d["stop_s"] = service.stop()
        rec.check(
            "rust cache survives a restart",
            _windows_equal(
                rh_market.compare_windows(r_live["windows"], r3["windows"])
            ),
            rh_market.compare_windows(r_live["windows"], r3["windows"]),
        )
        digests["after_rust_restart"] = rh_common.table_digests(db)

        with rec.step("rollback: python reads the rust database") as d:
            service = python()
            d["startup_s"] = service.start()
            p2 = _market_reads(rec, "p2-python-rollback", url, token, picks)
            p2_state = _market_state(url, tenants)
            rec.dump("p2-python-state", p2_state)
            d["stop_s"] = service.stop()
        rec.check(
            "python state identical after rollback",
            not _state_diff(p1_state, p2_state),
            _state_diff(p1_state, p2_state),
        )
        rec.check(
            "catalog identical (rust -> python)",
            _catalog_equal(r3["catalog"], p2["catalog"]),
            rh_market.compare_catalogs(r3["catalog"], p2["catalog"]),
        )
        back = rh_market.compare_windows(r3["windows"], p2["windows"])
        rec.check(
            "candles and gaps identical (rust -> python)",
            _windows_equal(back),
            back,
        )
        digests["after_rollback"] = rh_common.table_digests(db)
        diff = _digest_diff(
            digests["after_rust_restart"], digests["after_rollback"]
        )
        rec.check(
            "python rollback leaves the rust tables unchanged",
            not set(diff["changed"]) - set(PYTHON_LIVE_TABLES)
            and not diff["removed"],
            diff,
        )

        with rec.step("python resumes its alert outbox and loops") as d:
            before = _outbox_state(db)
            service = rh_common.python_market(
                port, db, tenants, run_dir / "logs" / "python-market.log"
            )
            d["startup_s"] = service.start()
            time.sleep(args.resume_seconds)
            d["stop_s"] = service.stop()
            after = _outbox_state(db)
            d["alert_outbox"] = {"before": before, "after": after}
        rec.check(
            "python resumes the alert outbox rust left untouched",
            before["due"] == 0 or after["attempts"] > before["attempts"],
            d["alert_outbox"],
        )
        rec.report["final_rows"] = rh_common.row_counts(db)
        rec.report["final_bytes"] = rh_common.size_bytes(db)
        rec.dump("digests", digests)
        rec.save()
        if args.save_perf_db:
            # The benchmark reads this database: the seed plus the Rust
            # candle cache of the plan.
            perf = (
                rh_common.sqlite_db(
                    rh_common.DATA_ROOT / "perf", f"market-{args.scale}"
                )
                if args.backend == "sqlite"
                else rh_common.pg_db(f"rh_perf_market_{args.scale}")
            )
            rh_common.clone(db, perf)
            rec.report["perf_db"] = perf.url
            rec.save()
    finally:
        rh_common.stop_all()
        if not args.keep:
            rh_common.drop(db)
    return rec.report


def _streamed_finals_saved(
    db: rh_common.Database, stream_path: pathlib.Path, since_ms: int
) -> dict[str, Any]:
    """Looks up every final bar the stream delivered in the candle cache.

    Only bars starting after the subscription count (a subscription first
    repairs earlier bars), and a bar revised on the stream counts with its
    last revision.

    Args:
        db: Market database.
        stream_path: Recorded stream (gzip JSON lines).
        since_ms: When the subscription started.

    Returns:
        Final bars streamed, and those missing from or different in the
        cache, with a few examples.
    """
    last: dict[tuple[str, str, int], dict[str, Any]] = {}
    with gzip.open(stream_path, "rt") as source:
        for line in source:
            envelope = json.loads(line).get("envelope") or {}
            bar = envelope.get("payload") or {}
            if envelope.get("type") != "candle.updated" or not bar.get(
                "is_final"
            ):
                continue
            if bar["start_ms"] >= since_ms:
                key = (bar["instrument_id"], bar["timeframe"], bar["start_ms"])
                last[key] = bar
    missing = []
    different = []
    revised = sum(1 for bar in last.values() if bar.get("revision"))
    for (instrument, tf, start), bar in sorted(last.items()):
        rows = rh_common.query(
            db,
            "SELECT close, base_volume FROM candle_cache WHERE "  # noqa: S608 - checked values.
            f"instrument_id = '{instrument}' AND timeframe = '{tf}' "
            f"AND start_ms = {int(start)}",
        )
        if not rows:
            missing.append([instrument, tf, start])
        elif (bar["close"], bar["base_volume"]) not in rows:
            different.append([instrument, tf, start, bar["close"], rows])
    return {
        "finals": len(last),
        "revised_on_stream": revised,
        "missing": missing[:10],
        "different": different[:10],
    }


def _outbox_state(db: rh_common.Database) -> dict[str, Any]:
    """Summarizes the alert outbox.

    Args:
        db: Market database.

    Returns:
        Deliveries by status, pending deliveries and total attempts.
    """
    rows = rh_common.query(
        db,
        "SELECT status, COUNT(*), COALESCE(SUM(attempts), 0) "
        "FROM alert_outbox GROUP BY status",
    )
    by_status = {str(status): int(count) for status, count, _ in rows}
    due = rh_common.query(
        db,
        "SELECT COUNT(*) FROM alert_outbox WHERE status = 'PENDING' "  # noqa: S608 - an integer bound.
        f"AND next_attempt_ms <= {rh_common.now_ms()}",
    )
    return {
        "by_status": by_status,
        "pending": by_status.get("PENDING", 0),
        "due": int(due[0][0]),
        "attempts": sum(int(attempts) for _, _, attempts in rows),
    }


def _rows(db: rh_common.Database, names: Sequence[str]) -> dict[str, int]:
    """Counts the rows of some tables.

    Args:
        db: Database.
        names: Tables.

    Returns:
        Rows by table that exists.
    """
    counts = rh_common.row_counts(db)
    return {n: counts[n] for n in names if n in counts}


def _streamed(plan: Sequence[rh_market.Series]) -> list[tuple[str, str]]:
    """Picks the live series of a plan: every 1m series and two 5m ones.

    Args:
        plan: Series.

    Returns:
        ``(instrument_id, tf)`` pairs.
    """
    picked = [(s.instrument_id, s.tf) for s in plan if s.tf == "1m"]
    picked += [(s.instrument_id, s.tf) for s in plan if s.tf == "5m"][:2]
    return picked[:16]


def _catalog_equal(left: Mapping[str, Any], right: Mapping[str, Any]) -> bool:
    """Tells whether two catalogs hold the same instruments in order.

    Args:
        left: Instruments by venue.
        right: Instruments by venue.

    Returns:
        True when equal.
    """
    report = rh_market.compare_catalogs(left, right)
    return all(
        not v["only_left"]
        and not v["only_right"]
        and not v["different"]
        and v["same_order"]
        for v in report.values()
    )


def _windows_equal(report: Mapping[str, Any]) -> bool:
    """Tells whether a window comparison found no difference.

    Args:
        report: Output of ``compare_windows``.

    Returns:
        True when every bar and gap list matched and nothing failed.
    """
    return (
        report["bars_compared"] > 0
        and report["bars_different"] == 0
        and report["bars_only_left"] == 0
        and report["bars_only_right"] == 0
        and report["gap_mismatch_windows"] == 0
        and not report["errors"]
    )


def _stable(section: str, value: Any) -> Any:
    """Drops what the Python service changes by itself while it runs.

    Alert jobs and activations keep evaluating (their check times,
    processed bars and counters move) and may add signals; everything else
    must stay as it was.

    Args:
        section: State section name.
        value: ``{"status", "body"}`` readback.

    Returns:
        The comparable part.
    """
    body = value.get("body")
    if section == "signals" and isinstance(body, dict):
        return value["status"]
    if section == "activations" and isinstance(body, dict):
        # The activation loop of either service advances these.
        return [
            {
                **{k: v for k, v in a.items() if k not in _JOB_PROGRESS},
                "instruments": sorted(a.get("instruments", {})),
            }
            for a in sorted(
                body.get("activations", []), key=lambda a: a["activation_id"]
            )
        ]
    if section == "alert_jobs" and isinstance(body, list):
        return [
            {k: v for k, v in job.items() if k not in _JOB_PROGRESS}
            for job in sorted(body, key=lambda j: j.get("job_id", ""))
        ]
    return value


def _state_diff(left: Any, right: Any) -> list[str]:
    """Names the tenant sections that differ, beyond Python's own progress.

    Signals may only be added: every earlier signal must still be listed.

    Args:
        left: Earlier state.
        right: Later state.

    Returns:
        ``tenant/section`` names.
    """
    different = []
    for tenant in sorted(left):
        for section in sorted(left[tenant]):
            lhs = left[tenant][section]
            rhs = right.get(tenant, {}).get(section, {})
            if _stable(section, lhs) != _stable(section, rhs):
                different.append(f"{tenant}/{section}")
            elif section == "signals" and isinstance(lhs.get("body"), dict):
                kept = {s["signal_id"] for s in rhs["body"].get("signals", [])}
                if any(
                    s["signal_id"] not in kept for s in lhs["body"]["signals"]
                ):
                    different.append(f"{tenant}/{section} (lost signals)")
    return different


# --- Execution ---------------------------------------------------------------


def _vault(
    db: rh_common.Database, secrets: Mapping[str, str]
) -> dict[str, Any]:
    """Opens every envelope with the Python vault.

    Args:
        db: Execution database.
        secrets: Seed secrets.

    Returns:
        Output of ``vault_check.py``.
    """
    if db.backend == "postgres":
        rh_common.ensure_psycopg(rh_common.EXECUTION_DIR)
    out = subprocess.run(  # noqa: S603 - fixed interpreter and script.
        [
            str(rh_common.EXECUTION_DIR / ".venv" / "bin" / "python"),
            str(pathlib.Path(__file__).with_name("vault_check.py")),
            db.url,
        ],
        env={
            **os.environ,
            "JOSEPH_VAULT_MASTER_KEY": secrets["vault_master_key"],
        },
        check=False,
        capture_output=True,
        timeout=600,
    )
    return dict(json.loads(out.stdout))


def _comparable(report: Mapping[str, Any]) -> dict[str, Any]:
    """Drops the parts of a handover report that may differ by time.

    Args:
        report: ``handover-report`` output.

    Returns:
        The report without generation times.
    """
    return {k: v for k, v in report.items() if not k.endswith("_ms")}


def _pause_and_drain(
    url: str,
    tenants: Sequence[rh_common.Tenant],
    env: Mapping[str, str],
    timeout_s: float = 120.0,
) -> dict[str, Any]:
    """Pauses new exposure, cancels resting orders and drains the outbox.

    Args:
        url: Execution origin of the current writer.
        tenants: Tenants.
        env: Execution environment (for ``handover-report``).
        timeout_s: Drain budget.

    Returns:
        Counts and the final handover report.
    """
    canceled = 0
    for tenant in tenants:
        rh_execution.kill_switch(
            url, tenant, "GLOBAL", None, True, False, "handover: pause exposure"
        )
        trader = rh_execution.Trader(
            url,
            tenant,
            random.Random(0),  # noqa: S311 - reproducible generated data, not security.
            [],
            rh_execution.Counters(),
        )
        for account in trader.client.get("/v1/accounts").json()["accounts"]:
            trader.account_id = account["account_id"]
            for order in trader.resting():
                response = trader.client.post(
                    f"/v1/orders/{order['order_id']}/cancel"
                )
                canceled += response.status_code == 200
        trader.close()
    deadline = time.monotonic() + timeout_s
    report = rh_common.handover_report(env)
    while not report.get("ready_to_hand_over") and time.monotonic() < deadline:
        time.sleep(2)
        report = rh_common.handover_report(env)
    return {"canceled": canceled, "report": report}


def _release(url: str, tenants: Sequence[rh_common.Tenant]) -> int:
    """Releases every tenant's GLOBAL kill switch.

    Args:
        url: Execution origin.
        tenants: Tenants.

    Returns:
        Switches released.
    """
    return sum(
        rh_execution.kill_switch(
            url, t, "GLOBAL", None, False, False, "handover: resume"
        )
        == 200
        for t in tenants
    )


def _wait_outbox(db: rh_common.Database, timeout_s: float = 120.0) -> int:
    """Waits until no SUBMIT is pending.

    Args:
        db: Execution database.
        timeout_s: Budget.

    Returns:
        SUBMIT items still pending.
    """
    deadline = time.monotonic() + timeout_s
    pending = 1
    while time.monotonic() < deadline:
        pending = len(
            rh_common.query(
                db,
                "SELECT outbox_id FROM outbox WHERE kind = 'SUBMIT' "
                "AND status = 'PENDING'",
            )
        )
        if not pending:
            break
        time.sleep(1)
    return pending


def _flagged(db: rh_common.Database) -> int:
    """Counts the positions reconciliation flagged in a database.

    Args:
        db: Execution database.

    Returns:
        ``position.mismatch`` and ``position.unexpected`` audit events.
    """
    rows = rh_common.query(
        db,
        "SELECT COUNT(*) FROM audit_events WHERE action IN "
        "('position.mismatch', 'position.unexpected')",
    )
    return int(rows[0][0])


def _since(now: dict[str, int], before: dict[str, int]) -> dict[str, int]:
    """Returns the counts that grew since ``before``.

    Args:
        now: Counts now.
        before: Counts at the start of the run.

    Returns:
        Increases by key, largest first.
    """
    grown = {k: v - before.get(k, 0) for k, v in now.items()}
    return {
        k: v for k, v in sorted(grown.items(), key=lambda kv: -kv[1]) if v > 0
    }


def _blocked_by_check(db: rh_common.Database) -> dict[str, int]:
    """Counts the risk blocks of a database by failing check.

    Args:
        db: Execution database.

    Returns:
        Blocks by check name.
    """
    counts: dict[str, int] = {}
    rows = rh_common.query(
        db, "SELECT payload FROM audit_events WHERE action = 'risk.blocked'"
    )
    for (payload,) in rows:
        checks = json.loads(payload).get("decision", {}).get("checks", [])
        for check in checks:
            if check.get("outcome") == "FAIL":
                counts[check["check"]] = counts.get(check["check"], 0) + 1
    return dict(sorted(counts.items(), key=lambda kv: -kv[1]))


def _wait_state(db: rh_common.Database, state: str, timeout_s: float) -> int:
    """Waits until no order is in a state.

    Args:
        db: Execution database.
        state: Order state, such as ``UNKNOWN_RECONCILING``.
        timeout_s: Budget.

    Returns:
        Orders still in the state.
    """
    deadline = time.monotonic() + timeout_s
    while True:
        left = len(
            rh_common.query(
                db,
                f"SELECT order_id FROM orders WHERE state = '{state}'",  # noqa: S608 - fixed states.
            )
        )
        if not left or time.monotonic() > deadline:
            return left
        time.sleep(2)


def _crash_drill(  # noqa: PLR0917 - rehearsal helper; arguments mirror the API call.
    rec: Recorder,
    name: str,
    db: rh_common.Database,
    tenants: Sequence[rh_common.Tenant],
    url: str,
    victim: Callable[[], rh_common.Service],
    successor: Callable[[], rh_common.Service],
    burst: int,
) -> rh_common.Service:
    """Sends a burst, kills the writer and lets the other service resume.

    Retries the burst until a submission is left pending (at most five
    times).

    Args:
        rec: Recorder.
        name: Drill name.
        db: Execution database.
        tenants: Tenants.
        url: Execution origin.
        victim: Factory of the writer that crashes.
        successor: Factory of the writer that resumes.
        burst: Orders per burst.

    Returns:
        The running successor.
    """
    btc = rh_execution.MOCK_INSTRUMENTS[0]
    attempts = []
    keys: list[str] = []
    for _ in range(5):
        service = victim()
        service.start()
        _release(url, tenants)
        keys = []
        sender = concurrent.futures.ThreadPoolExecutor(1)
        future = sender.submit(
            rh_execution.burst, url, [DRILL_TENANT], btc, burst, 32
        )
        time.sleep(1.5)
        service.kill()
        keys = future.result()
        sender.shutdown()
        outcome = rh_execution.burst_outcome(db, keys)
        attempts.append(outcome)
        if outcome["pending_submits"] or outcome["orders_by_state"].get(
            "RESERVED"
        ):
            break
    with rec.step(f"{name}: successor resumes") as d:
        d["attempts"] = attempts
        service = successor()
        d["startup_s"] = service.start()
        d["pending_after_s"] = _wait_outbox(db)
        d["unknown_after_wait"] = _wait_state(db, "UNKNOWN_RECONCILING", 90.0)
        d["outcome"] = rh_execution.burst_outcome(db, keys)
        d["duplicates"] = rh_execution.duplicate_check(db)
    rec.check(
        f"{name}: crash left pending submissions",
        bool(
            attempts[-1]["pending_submits"]
            or attempts[-1]["orders_by_state"].get("RESERVED")
        ),
        attempts[-1],
    )
    rec.check(
        f"{name}: resumed without duplicates",
        d["outcome"]["max_primaries_per_intent"] <= 1
        and d["outcome"]["pending_submits"] == 0
        and not d["duplicates"]["intents_with_several_primaries"]
        and not d["duplicates"]["duplicate_client_order_ids"]
        and not d["duplicates"]["overfilled_orders"],
        {"outcome": d["outcome"], "duplicates": d["duplicates"]},
    )
    return service


def rehearse_execution(args: argparse.Namespace) -> dict[str, Any]:  # noqa: PLR0915 - one scripted scenario, read top to bottom.
    """Runs the Execution cutover, rollback and crash drills.

    Args:
        args: Command line.

    Returns:
        Report.
    """
    run_dir = _run_dir("execution", args.backend)
    rh_common.setup_logging(run_dir / "rehearsal.log")
    seed_dir = rh_common.DATA_ROOT / "seed"
    tenants = rh_common.load_tenants(seed_dir / "tenants.json")
    secrets = rh_common.read_json(seed_dir / "secrets.json")
    seed_db = _seed_db("execution", args.backend)
    db = _work_db("execution", args.backend, run_dir)
    port = args.port + 100
    url = f"http://127.0.0.1:{port}"
    market_url = None
    instruments = list(rh_execution.MOCK_INSTRUMENTS)
    if args.gateway == "http":
        # Both services price from a Python Market on the keyless venues;
        # only the Binance BTC perpetual has an order book there, and every
        # order costs venue requests, so the activity stays small.
        market_url = f"http://127.0.0.1:{args.port + 300}"
        market = rh_common.python_market(
            args.port + 300,
            rh_common.sqlite_db(run_dir, "gateway-market"),
            tenants,
            run_dir / "logs" / "gateway-market.log",
            {"JOSEPH_STRATEGY_ACTIVATIONS_ENABLED": "false"},
        )
        market.start()
        instruments = rh_execution.instruments_from_catalog(
            rh_common.read_json(seed_dir / args.backend / "catalog.json"),
            ["binance:perp:BTCUSDT"],
        )
    # Every restart below restores the PAPER and SHADOW simulators from the
    # database, so the seed tenants keep trading on their positions; the
    # report counts the positions reconciliation flags and the orders risk
    # refuses during the run (both must stay 0 for account state).
    env = rh_common.execution_env(
        db, [*tenants, DRILL_TENANT], secrets, market_url
    )
    rec = Recorder(
        run_dir,
        {
            "service": "execution",
            "backend": args.backend,
            "started_utc": datetime.datetime.now(datetime.UTC).isoformat(),
            "gateway": (
                "static (DEMO) on both services"
                if market_url is None
                else f"http ({market_url}, Python Market) on both services"
            ),
        },
    )

    def python() -> rh_common.Service:
        """Returns the Python Execution service on the run database."""
        return rh_common.python_execution(
            port, env, run_dir / "logs" / "python-execution.log", args.backend
        )

    def rust() -> rh_common.Service:
        """Returns the Rust Execution service on the run database."""
        return rh_common.rust_execution(
            port, env, run_dir / "logs" / "rust-execution.log"
        )

    try:
        with rec.step("copy seed database") as d:
            rh_common.clone(seed_db, db)
            d["bytes"] = rh_common.size_bytes(db)
            d["rows"] = rh_common.row_counts(db)
        flagged_before = _flagged(db)
        blocked_before = _blocked_by_check(db)
        vault_seed = _vault(db, secrets)
        rec.check(
            "python vault opens every seed envelope",
            not vault_seed["refused"] and vault_seed["opened"] > 0,
            {"opened": vault_seed["opened"], "refused": vault_seed["refused"]},
        )

        with rec.step("forward: python pauses and drains") as d:
            service = python()
            d["startup_s"] = service.start()
            s0 = rh_execution.snapshot(url, tenants)
            d["readback"] = rh_execution.summarize(s0)
            drained = _pause_and_drain(url, tenants, env)
            d["canceled"] = drained["canceled"]
            s1 = rh_execution.snapshot(url, tenants)
            rec.dump("s1-python-before-handover", s1)
            d["stop_s"] = service.stop()
            h1 = rh_common.handover_report(env)
            rec.dump("h1-python", h1)
        rec.check("forward: python drained", bool(h1["ready_to_hand_over"]), h1)
        rec.check(
            "forward: audit chains valid (python)",
            rh_execution.summarize(s1)["chains_valid"],
        )
        digests = {"handover_forward": rh_common.table_digests(db)}

        with rec.step("forward: rust takes over") as d:
            service = rust()
            d["startup_s"] = service.start()
            h2 = rh_common.handover_report(env)
            rec.dump("h2-rust", h2)
            s2 = rh_execution.snapshot(url, tenants)
            rec.dump("s2-rust-after-handover", s2)
        rec.check(
            "forward: handover reports equal",
            _comparable(h1) == _comparable(h2),
            {"python": h1, "rust": h2},
        )
        rec.check(
            "forward: API readback identical",
            rh_execution.compare(s1, s2)["equal"],
            rh_execution.compare(s1, s2),
        )
        rec.check(
            "forward: audit chains valid (rust)",
            rh_execution.summarize(s2)["chains_valid"],
        )

        with rec.step("rust is the writer") as d:
            d["released"] = _release(url, tenants)
            counters = rh_execution.Counters()
            for tenant in tenants[:3]:
                d.setdefault("connected", []).append(
                    rh_execution.setup_tenant(
                        url,
                        tenant,
                        random.Random(5),  # noqa: S311 - reproducible generated data, not security.
                        counters,
                    )
                )
            d["trading"] = rh_execution.run_activity(
                url,
                tenants,
                instruments,
                args.actions,
                99,
                workers=6,
                deadline_s=args.live_minutes * 60,
                # Spread the actions over the period (active tenants act
                # four times as often as casual ones).
                pause_s=args.live_minutes * 60 / max(1, args.actions) * 2,
            )
            d["setup"] = dict(counters.actions)

        with rec.step("rollback: rust pauses and drains") as d:
            drained = _pause_and_drain(url, tenants, env)
            d["canceled"] = drained["canceled"]
            s3 = rh_execution.snapshot(url, tenants)
            rec.dump("s3-rust-before-rollback", s3)
            d["stop_s"] = service.stop()
            h3 = rh_common.handover_report(env)
            rec.dump("h3-rust", h3)
        rec.check("rollback: rust drained", bool(h3["ready_to_hand_over"]), h3)

        with rec.step("rollback: python takes over") as d:
            service = python()
            d["startup_s"] = service.start()
            h4 = rh_common.handover_report(env)
            s4 = rh_execution.snapshot(url, tenants)
            rec.dump("s4-python-after-rollback", s4)
            d["released"] = _release(url, tenants)
            d["trading"] = rh_execution.run_activity(
                url, tenants, instruments, args.actions // 10, 98, workers=4
            )
            d["stop_s"] = service.stop()
        rec.check(
            "rollback: handover reports equal",
            _comparable(h3) == _comparable(h4),
            {"rust": h3, "python": h4},
        )
        rec.check(
            "rollback: API readback identical",
            rh_execution.compare(s3, s4)["equal"],
            rh_execution.compare(s3, s4),
        )
        rec.check(
            "rollback: audit chains valid (python)",
            rh_execution.summarize(s4)["chains_valid"],
        )
        vault_after = _vault(db, secrets)
        unchanged = all(
            vault_after["digests"].get(k) == v
            for k, v in vault_seed["digests"].items()
        )
        rec.check(
            "python vault opens every envelope after rust "
            "(seed and rust-sealed)",
            not vault_after["refused"]
            and unchanged
            and vault_after["opened"] > vault_seed["opened"],
            {
                "seed": vault_seed["opened"],
                "after": vault_after["opened"],
                "refused": vault_after["refused"],
                "seed_envelopes_unchanged": unchanged,
            },
        )

        if args.gateway == "http":
            # The drills send hundreds of orders: DEMO instruments only.
            return rec.report
        service = _crash_drill(
            rec,
            "crash python -> rust",
            db,
            tenants,
            url,
            python,
            rust,
            args.burst,
        )
        service.stop()
        service = _crash_drill(
            rec,
            "crash rust -> python",
            db,
            tenants,
            url,
            rust,
            python,
            args.burst,
        )
        final = rh_execution.snapshot(url, tenants)
        service.stop()
        rec.check(
            "audit chains valid after the drills",
            rh_execution.summarize(final)["chains_valid"],
            rh_execution.summarize(final),
        )
        rec.report["final_rows"] = rh_common.row_counts(db)
        rec.report["final_bytes"] = rh_common.size_bytes(db)
        rec.report["final_handover"] = rh_common.handover_report(env)
        blocked = _since(_blocked_by_check(db), blocked_before)
        flagged = _flagged(db) - flagged_before
        rec.report["risk_blocked_by_check"] = blocked
        rec.report["positions_flagged"] = flagged
        rec.check(
            "no position flagged by reconciliation after the restarts",
            flagged == 0,
            {"position.mismatch and position.unexpected": flagged},
        )
        rec.check(
            "no order refused for unknown account state",
            blocked.get("account.state_known", 0) == 0,
            blocked,
        )
        rec.report["final_order_states"] = dict(
            rh_common.query(
                db, "SELECT state, COUNT(*) FROM orders GROUP BY state"
            )
        )
        digests["final"] = rh_common.table_digests(db)
        rec.dump("digests", digests)
        rec.save()
    finally:
        rh_common.stop_all()
        if not args.keep:
            rh_common.drop(db)
    return rec.report


def main() -> int:
    """Parses arguments and runs a rehearsal.

    Returns:
        Process exit code: 0 when every check passed.
    """
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("service", choices=("market", "execution"))
    parser.add_argument(
        "--backend", choices=("sqlite", "postgres"), required=True
    )
    parser.add_argument(
        "--scale",
        choices=("full", "medium", "small"),
        default="small",
        help="candle plan the Rust Market service backfills",
    )
    parser.add_argument("--windows", type=int, default=1, help="per series")
    parser.add_argument(
        "--max-windows", type=int, default=200, help="windows read per pass"
    )
    parser.add_argument("--live-minutes", type=float, default=10.0)
    parser.add_argument(
        "--resume-seconds",
        type=float,
        default=45.0,
        help="python runs its loops after the rollback",
    )
    parser.add_argument("--actions", type=int, default=1500)
    parser.add_argument("--burst", type=int, default=400)
    parser.add_argument(
        "--gateway",
        choices=("static", "http"),
        default="static",
        help="execution market gateway on both services",
    )
    parser.add_argument("--port", type=int, default=19000)
    parser.add_argument(
        "--keep", action="store_true", help="keep the scratch database"
    )
    parser.add_argument(
        "--rust-scripts",
        action="store_true",
        help="run the Rust Market with its scripts API and activation loop",
    )
    parser.add_argument(
        "--save-perf-db",
        action="store_true",
        help="keep a copy of the market database for perf.py",
    )
    args = parser.parse_args()
    rh_common.exit_on_sigterm()
    if args.service == "market":
        report = rehearse_market(args)
    else:
        report = rehearse_execution(args)
    summary = {
        "passed": report["passed"],
        "checks": {k: v["passed"] for k, v in report["checks"].items()},
        "steps": [(s["step"], s["seconds"]) for s in report["steps"]],
    }
    sys.stdout.write(json.dumps(summary, indent=1) + "\n")
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
