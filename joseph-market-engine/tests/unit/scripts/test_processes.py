# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Checks parallel catalog evaluation in spawned worker processes."""

from __future__ import annotations

import copy
from typing import Any
from typing import cast

import pytest

from joseph.scripts import catalog
from joseph.scripts import processes
from joseph.scripts import service
from joseph.scripts import worker
from joseph.scripts.builtin.indicators import ema


def _bundle() -> dict[str, Any]:
    """Build a small indicator bundle of rising hourly closes.

    Returns:
        Catalog input with a provisional last bar.
    """
    return {
        "kind": "indicator",
        "inputs": service.ScriptService(
            cast("Any", None), cast("Any", None), cast("Any", None)
        )
        .resolve("tenant", "builtin:ema")
        .defaults,
        "bars": [
            {
                "time_ms": index * 3_600_000,
                "end_ms": (index + 1) * 3_600_000,
                "is_final": index < 59,
                "open": 100 + index,
                "high": 101 + index,
                "low": 99 + index,
                "close": 100.5 + index,
                "volume": 10,
            }
            for index in range(60)
        ],
    }


def test_pool_bounds_and_class_eligibility() -> None:
    """Disabled pools, main-module and local classes stay in process."""
    local = type(
        "Local",
        (ema.ExponentialMovingAverage,),
        {"__qualname__": "build.<locals>.Local"},
    )
    with pytest.raises(ValueError, match="between 0 and 32"):
        processes.CatalogProcesses(33)
    assert not processes.CatalogProcesses(0).accepts(
        ema.ExponentialMovingAverage
    )
    pool = processes.CatalogProcesses(1)
    assert pool.accepts(ema.ExponentialMovingAverage)
    assert not pool.accepts(local)
    pool.close()
    assert not pool.accepts(ema.ExponentialMovingAverage)


def test_unimportable_classes_report_unavailable() -> None:
    """A process that cannot import the class asks for an in-process run."""
    assert processes.evaluate("joseph_missing_module", "X", {}) == {
        processes.UNAVAILABLE: True
    }
    assert processes.evaluate(
        "joseph.scripts.builtin.indicators.ema", "Missing", {}
    ) == {processes.UNAVAILABLE: True}


@pytest.mark.asyncio
async def test_processes_match_threads_and_fall_back() -> None:
    """Process results equal thread results; unimportable classes fall back."""
    pool = processes.CatalogProcesses(1)
    try:
        expected = worker.run_class(ema.ExponentialMovingAverage, _bundle())
        result = await pool.run(ema.ExponentialMovingAverage, _bundle())
        assert result == expected
        moved = type(
            "Moved",
            (ema.ExponentialMovingAverage,),
            {"__module__": "joseph_missing_module"},
        )
        assert pool.accepts(moved)
        assert await pool.run(moved, _bundle()) is None
        assert not pool.accepts(moved)
    finally:
        pool.close()


@pytest.mark.asyncio
async def test_service_runs_complete_catalog_runs_in_processes() -> None:
    """Complete runs use processes and resumed runs give identical output."""
    python_builtins = catalog.build(
        catalog.CatalogConfig(packages="none", rust_builtins=False)
    )
    scripts = service.ScriptService(
        cast("Any", None),
        cast("Any", None),
        cast("Any", None),
        catalog=python_builtins,
        processes=2,
    )
    try:
        script = scripts.resolve("tenant", "builtin:ema")
        body = _bundle()
        first = await scripts.execute("tenant", script, body)
        assert scripts.processes._pool is not None
        changed = copy.deepcopy(body)
        changed["bars"][-1]["close"] = 200
        resumed = await scripts.execute("tenant", script, changed)
        assert scripts.catalog_cache.stats["evaluated_bars"] == 61
        assert resumed == worker.run_class(
            ema.ExponentialMovingAverage, copy.deepcopy(changed)
        )
        assert resumed != first
    finally:
        await scripts.close()
    assert scripts.processes._pool is None


@pytest.mark.asyncio
async def test_started_workers_preload_catalog_modules() -> None:
    """Starting spawns the workers, which import the catalog modules."""
    assert processes.warm(("json", "joseph_missing_module")) == 1
    pool = processes.CatalogProcesses(1)
    try:
        pool.start((ema.ExponentialMovingAverage,))
        assert pool._pool is not None
        result = await pool.run(ema.ExponentialMovingAverage, _bundle())
        assert result == worker.run_class(
            ema.ExponentialMovingAverage, _bundle()
        )
    finally:
        pool.close()
    pool.start((ema.ExponentialMovingAverage,))
    assert pool._pool is None
    processes.CatalogProcesses(0).start((ema.ExponentialMovingAverage,))
