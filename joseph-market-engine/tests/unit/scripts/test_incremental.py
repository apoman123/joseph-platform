# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Compares trusted checkpoints with complete indicator recomputation."""

from __future__ import annotations

import base64
import copy
import gzip
import random
import threading
import types
from typing import Any
from typing import Literal
from typing import cast

import pytest

import joseph_script
from joseph.domain import timeframes
from joseph.scripts import catalog
from joseph.scripts import models
from joseph.scripts import service
from joseph.scripts import worker


class RunningTotal(joseph_script.Indicator):
    """A causal fixture indicator with pickle-compatible state.

    Attributes:
        INCREMENTAL: True to opt this deterministic fixture into checkpoints.
        test_state: Optional object used to exercise serialization limits;
            defaults to None and never participates in indicator calculations.
    """

    INCREMENTAL = True
    test_state: object | None = None

    def on_bar(self, ctx: worker.Context) -> None:
        """Adds the current close to a running total and plots it.

        Args:
            ctx: Current bar context with persistent state and output arrays.

        Returns:
            None; updates ctx.state and appends one plot point.
        """
        ctx.state["sum"] = ctx.state.get("sum", 0) + ctx.bar["close"]
        ctx.plot("Total", ctx.state["sum"])


def _bundle(count: int) -> dict[str, Any]:
    """Builds monotonically increasing trusted fixture bars.

    Args:
        count: Positive number of minute bars.

    Returns:
        Indicator bundle requesting internal checkpoint diagnostics.
    """
    return {
        "kind": "indicator",
        "_checkpoint_enabled": True,
        "bars": [
            {
                "time_ms": index * 60000,
                "end_ms": (index + 1) * 60000,
                "open": 1,
                "high": 2,
                "low": 0,
                "close": index + 1,
                "volume": 1,
            }
            for index in range(count)
        ],
    }


@pytest.mark.parametrize(
    "change", ["append", "provisional", "history", "broken"]
)
def test_checkpoint_matches_full_recomputation(change: str) -> None:
    """Full and resumed runs agree, including revised history."""
    first = worker.run_instance(RunningTotal(), _bundle(10))
    body = _bundle(12 if change == "append" else 10)
    if change == "provisional":
        body["bars"][-1]["close"] = 99
    if change == "history":
        body["bars"][0]["close"] = 99
    full = worker.run_instance(RunningTotal(), copy.deepcopy(body))
    body["_checkpoint"] = (
        "not-a-checkpoint" if change == "broken" else first["_checkpoint"]
    )
    resumed = worker.run_instance(RunningTotal(), body)
    assert resumed["plots"] == full["plots"]
    assert resumed["metrics"] == full["metrics"]
    expected = 3 if change == "append" else 1
    if change in {"history", "broken"}:
        expected = len(body["bars"])
    assert resumed["_evaluated_bars"] == expected


def test_incremental_execution_requires_explicit_opt_in(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Ordinary indicators keep complete fresh-run semantics."""
    indicator = RunningTotal()
    monkeypatch.setattr(RunningTotal, "INCREMENTAL", False)
    output = worker.run_instance(indicator, _bundle(10))
    assert output["_checkpoint"] is None
    assert output["_evaluated_bars"] == 10


@pytest.mark.parametrize("unsupported", ["lock", "large"])
def test_unsupported_checkpoint_state_keeps_full_runs_valid(
    unsupported: str,
) -> None:
    """Unsupported state disables checkpoints while full runs remain valid."""
    indicator = RunningTotal()
    if unsupported == "lock":
        indicator.test_state = threading.Lock()
    else:
        indicator.test_state = b"x" * 4000001
    result = worker.run_instance(indicator, _bundle(3))
    assert result["_checkpoint"] is None
    assert result["plots"][0]["points"][-1]["value"] == 6


def _market_bars(count: int) -> list[dict[str, Any]]:
    """Builds a deterministic random walk of hourly bars, the last open.

    Args:
        count: Number of bars, at least two.

    Returns:
        Bar records in the host's bar_record shape.
    """
    generator = random.Random(7)
    bars = []
    price = 100.0
    for index in range(count):
        close = price * (1 + generator.gauss(0, 0.01))
        bars.append(
            {
                "time_ms": 1_700_000_000_000 + index * 3_600_000,
                "end_ms": 1_700_000_000_000 + (index + 1) * 3_600_000,
                "is_final": index < count - 1,
                "open": price,
                "high": max(price, close) * 1.002,
                "low": min(price, close) * 0.998,
                "close": close,
                "volume": generator.uniform(1, 100),
                "quote_turnover": None,
                "trade_count": None,
                "taker_buy_volume": None,
                "taker_buy_method": None,
            }
        )
        price = close
    return bars


def _catalog_data(
    script: service.ResolvedScript, bars: list[dict[str, Any]]
) -> dict[str, Any]:
    """Prepares catalog input as ScriptService.run does.

    Args:
        script: Resolved built-in indicator.
        bars: Chart bars, the last one provisional.

    Returns:
        Execution data with closed auxiliary series and period bounds.
    """
    data: dict[str, Any] = {
        "kind": "indicator",
        "instrument": {"tick_size": 0.01},
        "bars": bars,
        "instrument_id": "mock:perp:BTCUSD",
        "timeframe": "1h",
        "extra_series": {
            alias: [dict(bar) for bar in bars if bar["is_final"]]
            for alias in script.requests
        },
        "inputs": dict(script.defaults),
        "initial_equity": 10000,
        "commission_bps": 0,
        "slippage_bps": 0,
        "overlay": script.overlay,
    }
    if script.periods:
        data["periods"] = service.period_bounds(
            "mock:perp:BTCUSD", bars, script.periods
        )
    return data


# The Python built-ins checkpoint; the Rust wrappers recompute every run.
_PYTHON_CATALOG = catalog.build(
    catalog.CatalogConfig(packages=catalog.NO_PACKAGES, rust_builtins=False)
)
_BUILTIN_INDICATORS = [
    entry.script_id for entry in _PYTHON_CATALOG.entries("indicator")
]


@pytest.mark.asyncio
@pytest.mark.parametrize("script_id", _BUILTIN_INDICATORS)
async def test_builtin_indicators_resume_exactly_in_process(
    script_id: str,
) -> None:
    """Every built-in indicator resumes to the same output as a full run."""
    scripts = service.ScriptService(
        cast("Any", None),
        cast("Any", None),
        cast("Any", None),
        catalog=_PYTHON_CATALOG,
    )
    script = scripts.resolve("tenant", script_id)
    assert script.entry is not None
    assert getattr(script.entry.cls, "INCREMENTAL", False) is True
    bars = _market_bars(400)
    await scripts.execute("tenant", script, _catalog_data(script, bars[:390]))
    ticked = copy.deepcopy(bars[:390])
    ticked[-1]["close"] *= 1.01
    ticked[-1]["high"] = max(ticked[-1]["high"], ticked[-1]["close"])
    for revision in (ticked, bars):
        before = scripts.catalog_cache.stats["evaluated_bars"]
        resumed = await scripts.execute(
            "tenant", script, _catalog_data(script, revision)
        )
        full = worker.run_class(
            script.entry.cls,
            copy.deepcopy(_catalog_data(script, revision)),
        )
        assert resumed == full
        evaluated = scripts.catalog_cache.stats["evaluated_bars"] - before
        assert evaluated == (1 if revision is ticked else 11)


@pytest.mark.parametrize("raw", [True, False])
def test_each_side_decodes_only_its_own_checkpoint_form(raw: bool) -> None:
    """Hosts never unpickle sandbox text; sandboxes never take raw bytes."""
    mode: object = "raw" if raw else True
    first = worker.run_instance(
        RunningTotal(), {**_bundle(10), "_checkpoint_enabled": mode}
    )
    token = first["_checkpoint"]
    assert isinstance(token, bytes if raw else str)
    foreign: str | bytes = (
        base64.b64encode(gzip.compress(token)).decode()
        if isinstance(token, bytes)
        else gzip.decompress(base64.b64decode(token))
    )
    rejected = worker.run_instance(
        RunningTotal(),
        {**_bundle(10), "_checkpoint_enabled": mode, "_checkpoint": foreign},
    )
    assert rejected["_evaluated_bars"] == 10
    accepted = worker.run_instance(
        RunningTotal(),
        {**_bundle(10), "_checkpoint_enabled": mode, "_checkpoint": token},
    )
    assert accepted["_evaluated_bars"] == 1
    # Only the provisional bar changed: the snapshot is handed back as is.
    assert accepted["_checkpoint"] is token
    assert accepted["plots"] == first["plots"]


def test_batched_studies_share_one_bar_conversion() -> None:
    """Studies of one fetched batch reuse its converted bars."""
    scripts = service.ScriptService(
        cast("Any", None), cast("Any", None), cast("Any", None)
    )
    candle = types.SimpleNamespace(
        start_ms=0,
        end_ms=60000,
        is_final=True,
        open=1,
        high=2,
        low=0,
        close=1,
        base_volume=1,
        quote_turnover=None,
        trade_count=None,
        taker_buy_base_volume=None,
        taker_buy_method=None,
    )
    batch = cast("Any", types.SimpleNamespace(candles=[candle]))
    request = models.ScriptRun(
        instrument_id="mock:perp:BTCUSD", tf=timeframes.Timeframe.M1
    )
    first = scripts._source_bars(batch, request)
    assert scripts._source_bars(batch, request) is first
    assert first.bars == service.source_bars(batch, request).bars
    assert first.closes == {"0": 60000}
    other = cast("Any", types.SimpleNamespace(candles=[candle]))
    assert scripts._source_bars(other, request) is not first


class _SandboxRunner:
    """A fake isolated runtime handing back opaque snapshot tokens.

    Attributes:
        enabled: The runtime counts as enabled.
        bundles: Every bundle the host prepared, in order.
    """

    enabled = True

    def __init__(self) -> None:
        """Starts with no recorded bundles."""
        self.bundles: list[dict[str, Any]] = []

    async def run(self, bundle: dict[str, Any]) -> dict[str, Any]:
        """Records the bundle and replies like an INCREMENTAL sandbox.

        Args:
            bundle: The host-prepared run bundle.

        Returns:
            Empty plots, one opaque token and the evaluated-bar count.
        """
        self.bundles.append(bundle)
        return {
            "plots": [],
            "_checkpoint": "opaque-sandbox-token",
            "_evaluated_bars": len(bundle["bars"]),
        }


def _tenant_script(
    periods: list[Literal["1d", "1w", "1M"]],
) -> service.ResolvedScript:
    """Builds a resolved tenant indicator version with the given periods.

    Args:
        periods: Declared calendar period names, as the class declares.

    Returns:
        A tenant-resolved indicator script (no catalog entry).
    """
    version = models.ScriptVersion(
        script_id="suite-indicator",
        kind="indicator",
        name="Suite Indicator",
        source="class SuiteIndicator: ...",
        periods=periods,
        version=1,
        source_hash="suite-hash",
        created_at_ms=0,
    )
    return service.ResolvedScript(
        script_id="suite-indicator",
        version=1,
        kind="indicator",
        name="Suite Indicator",
        overlay=True,
        defaults={},
        requests={},
        source_hash="suite-hash",
        entry=None,
        tenant=version,
        periods=tuple(periods),
    )


@pytest.mark.asyncio
@pytest.mark.parametrize("declared", [[], ["1d"]])
async def test_tenant_incremental_run_keeps_the_period_bounds_table(
    declared: list[Literal["1d", "1w", "1M"]],
) -> None:
    """Tenant INCREMENTAL runs cache whatever periods the script declares.

    The script dump carries the declared period *names* under
    ``"periods"``; the run bundle's are the computed per-bar *bounds*
    the worker and the execution cache read. An undeclared script must
    not leave the names list as the bounds table, or the cache's
    history identity reads it as period tables and fails the run.
    """
    sandbox = _SandboxRunner()
    scripts = service.ScriptService(
        cast("Any", None),
        cast("Any", sandbox),
        cast("Any", None),
        catalog=_PYTHON_CATALOG,
    )
    script = _tenant_script(declared)
    bars = _market_bars(4)
    data: dict[str, Any] = {
        "kind": "indicator",
        "instrument": {"tick_size": 0.01},
        "bars": bars,
        "instrument_id": "mock:perp:BTCUSD",
        "timeframe": "1h",
        "extra_series": {},
        "inputs": {},
        "initial_equity": 10000,
        "commission_bps": 0,
        "slippage_bps": 0,
        "overlay": True,
    }
    if declared:
        data["periods"] = service.period_bounds(
            "mock:perp:BTCUSD", bars, tuple(declared)
        )
    result = await scripts.execute("tenant", script, data)
    # The cache keeps the private checkpoint fields out of the result.
    assert result == {"plots": []}
    prepared = sandbox.bundles[0]
    if declared:
        assert prepared["periods"] == data["periods"]
    else:
        assert prepared["periods"] == {}
    # A later run with one more bar resumes from the kept snapshot.
    grown = copy.deepcopy(data)
    grown["bars"] = [
        *bars,
        {
            **bars[-1],
            "time_ms": bars[-1]["time_ms"] + 3_600_000,
            "end_ms": bars[-1]["end_ms"] + 3_600_000,
        },
    ]
    if declared:
        grown["periods"] = service.period_bounds(
            "mock:perp:BTCUSD", grown["bars"], tuple(declared)
        )
    await scripts.execute("tenant", script, grown)
    assert sandbox.bundles[1]["_checkpoint"] == "opaque-sandbox-token"
