# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Checks cached runs, shared work and historical checkpoint invalidation."""

from __future__ import annotations

import asyncio
import copy
from typing import Any

import pytest

from joseph.domain import errors
from joseph.scripts import execution_cache


def _bundle() -> dict[str, Any]:
    """Returns a deterministic two-bar indicator with auxiliary history.

    Returns:
        Mutable JSON test input with immutable source version and parameters.
    """
    return {
        "script_id": "test",
        "source_hash": "hash",
        "version": 1,
        "source": "trusted test fixture",
        "inputs": {"length": 2},
        "kind": "indicator",
        "bars": [
            {"time_ms": 0, "end_ms": 60, "close": 1},
            {"time_ms": 60, "end_ms": 120, "close": 2},
        ],
        "extra_series": {"daily": [{"time_ms": 0, "end_ms": 60, "close": 1}]},
        "periods": {"1d": [[0, 1440], [0, 1440]]},
    }


@pytest.mark.asyncio
async def test_identical_waiters_share_work_despite_cancellation() -> None:
    """Identical requests share one job despite a cancelled waiter."""
    cache = execution_cache.ExecutionCache()
    started = asyncio.Event()
    release = asyncio.Event()
    calls: list[object] = []

    async def execute(bundle: Any) -> dict[str, Any]:
        """Blocks one fake sandbox operation until explicitly released.

        Args:
            bundle: Prepared JSON mapping, recorded for call-count checks.

        Returns:
            A constant result without a resumable checkpoint.
        """
        calls.append(bundle)
        started.set()
        await release.wait()
        return {"plots": []}

    first = asyncio.create_task(cache.run("a", _bundle(), execute))
    await started.wait()
    second = asyncio.create_task(cache.run("a", _bundle(), execute))
    await asyncio.sleep(0)
    first.cancel()
    with pytest.raises(asyncio.CancelledError):
        await first
    release.set()
    assert await second == {"plots": []}
    assert await cache.run("a", _bundle(), execute) == {"plots": []}
    assert len(calls) == 1
    assert cache.stats == {
        "hits": 1,
        "misses": 1,
        "shared": 1,
        "evaluated_bars": 2,
    }


@pytest.mark.asyncio
@pytest.mark.parametrize(
    "changed",
    [
        "tenant",
        "source",
        "source_hash",
        "version",
        "inputs",
        "bars",
        "libraries",
        "commission_bps",
        "instrument",
    ],
)
async def test_exact_keys_isolate_tenants_versions_parameters_and_dependencies(
    changed: str,
) -> None:
    """Changed source, dependencies, identity or data require a new job."""
    cache = execution_cache.ExecutionCache()
    calls: list[object] = []

    async def execute(bundle: Any) -> dict[str, Any]:
        """Records input and returns an independent constant result.

        Args:
            bundle: Prepared worker input.

        Returns:
            Empty plots for a successful fake worker evaluation.
        """
        calls.append(bundle)
        return {"plots": []}

    body = _bundle()
    await cache.run("a", body, execute)
    updated = copy.deepcopy(body)
    if changed == "bars":
        updated["bars"][0]["close"] = 9
    elif changed == "version":
        updated[changed] = 2
    elif changed == "inputs":
        updated[changed] = {"length": 3}
    elif changed == "libraries":
        updated[changed] = {"math": {"version": 2}}
    elif changed == "commission_bps":
        updated[changed] = 5.0
    elif changed == "instrument":
        updated[changed] = {"instrument_id": "mock:perp:ETHUSD"}
    elif changed != "tenant":
        updated[changed] = "different"
    await cache.run("b" if changed == "tenant" else "a", updated, execute)
    assert len(calls) == 2


@pytest.mark.asyncio
@pytest.mark.parametrize(
    "revision",
    ["last", "append", "old", "extra", "later_extra", "period", "window"],
)
async def test_only_unchanged_historical_prefixes_resume(revision: str) -> None:
    """Last-bar changes resume; historical or auxiliary revisions reset.

    An auxiliary bar that ends after the snapshot's prefix is new data the
    prefix never saw, so it resumes.
    """
    cache = execution_cache.ExecutionCache()
    calls: list[dict[str, Any]] = []

    async def execute(bundle: Any) -> dict[str, Any]:
        """Returns opaque bytes which the host must never deserialize.

        Args:
            bundle: Prepared worker input, including an optional old token.

        Returns:
            Constant plots, an opaque token and an evaluated-bar count.
        """
        calls.append(bundle)
        return {
            "plots": [],
            "_checkpoint": "opaque-not-a-valid-pickle",
            "_evaluated_bars": 2,
        }

    body = _bundle()
    assert await cache.run("a", body, execute) == {"plots": []}
    updated = copy.deepcopy(body)
    if revision == "append":
        updated["bars"].append({"time_ms": 120, "end_ms": 180, "close": 3})
        updated["periods"]["1d"].append([0, 1440])
    elif revision == "last":
        updated["bars"][-1]["close"] = 9
    elif revision == "old":
        updated["bars"][0]["close"] = 9
    elif revision == "extra":
        updated["extra_series"]["daily"][0]["close"] = 9
    elif revision == "later_extra":
        updated["extra_series"]["daily"].append(
            {"time_ms": 60, "end_ms": 120, "close": 2}
        )
    elif revision == "period":
        updated["periods"]["1d"][0] = [-1, 1440]
    else:
        updated["bars"] = updated["bars"][1:]
    await cache.run("a", updated, execute)
    assert ("_checkpoint" in calls[1]) is (
        revision in {"last", "append", "later_extra"}
    )


@pytest.mark.asyncio
async def test_failures_are_retryable_and_byte_budgets_evict() -> None:
    """Failures stay retryable and tiny budgets retain no results."""
    cache = execution_cache.ExecutionCache(max_bytes=1, checkpoint_bytes=1)
    attempts: list[int] = []

    async def execute(bundle: Any) -> dict[str, Any]:
        """Fails once and then returns a result larger than either cache budget.

        Args:
            bundle: Prepared worker input, unused by this test operation.

        Returns:
            Empty plots and a token after the first failure.

        Raises:
            errors.ValidationFailedError: On the first invocation.
        """
        del bundle
        attempts.append(1)
        if len(attempts) == 1:
            raise errors.ValidationFailedError("retry me")
        return {"plots": [], "_checkpoint": "opaque"}

    with pytest.raises(errors.ValidationFailedError, match="retry me"):
        await cache.run("a", _bundle(), execute)
    await cache.run("a", _bundle(), execute)
    await cache.run("a", _bundle(), execute)
    assert len(attempts) == 3
    assert cache.stats["hits"] == 0


@pytest.mark.parametrize("budget", [0, -1])
def test_cache_rejects_nonpositive_budgets(budget: int) -> None:
    """Invalid cache budgets fail at construction."""
    with pytest.raises(ValueError, match="positive"):
        execution_cache.ExecutionCache(max_bytes=budget)
    with pytest.raises(ValueError, match="positive"):
        execution_cache.ExecutionCache(checkpoint_bytes=budget)


@pytest.mark.asyncio
async def test_nonfinite_input_is_rejected_before_execution() -> None:
    """Non-finite JSON never reaches the runner or its cache."""
    cache = execution_cache.ExecutionCache()
    seen: list[object] = []

    async def execute(bundle: Any) -> dict[str, Any]:
        """Records accidental execution of invalid input.

        Args:
            bundle: Unused invalid input.

        Returns:
            Empty result; this operation must never be invoked.
        """
        seen.append(bundle)
        return {}

    with pytest.raises(errors.ValidationFailedError, match="finite"):
        await cache.run("a", {"close": float("nan")}, execute)
    assert not seen


@pytest.mark.asyncio
async def test_entry_bounds_evict_old_results_and_snapshots() -> None:
    """Independent small runs cannot exceed LRU entry-count limits."""
    cache = execution_cache.ExecutionCache()
    calls: list[int] = []

    async def execute(bundle: Any) -> dict[str, Any]:
        """Records cache misses and returns a tiny opaque snapshot.

        Args:
            bundle: Unused prepared input mapping.

        Returns:
            Empty plots with an opaque checkpoint.
        """
        del bundle
        calls.append(1)
        return {"plots": [], "_checkpoint": "opaque"}

    for version in range(513):
        await cache.run("a", {**_bundle(), "version": version}, execute)
    assert len(cache._results) == 512
    assert len(cache._states) == 32
    await cache.run("a", {**_bundle(), "version": 0}, execute)
    assert len(calls) == 514


@pytest.mark.asyncio
async def test_raw_snapshots_resume_and_unchanged_tokens_keep_identities() -> (
    None
):
    """Raw in-process bytes resume like sandbox text across bar revisions."""
    cache = execution_cache.ExecutionCache(max_checkpoints=1)
    tokens: list[object] = []

    async def execute(bundle: Any) -> dict[str, Any]:
        """Hands back the restored snapshot, or a new one on a full run.

        Args:
            bundle: Prepared input with an optional restored token.

        Returns:
            Empty plots, the snapshot and the evaluated-bar count.
        """
        tokens.append(bundle.get("_checkpoint"))
        token = bundle.get("_checkpoint") or b"raw-state"
        return {"plots": [], "_checkpoint": token, "_evaluated_bars": 1}

    body = _bundle()
    await cache.run("catalog", body, execute)
    for close in (9, 10):
        updated = copy.deepcopy(body)
        updated["bars"][-1]["close"] = close
        await cache.run("catalog", updated, execute)
    assert tokens == [None, b"raw-state", b"raw-state"]
    other = {**_bundle(), "version": 2}
    await cache.run("catalog", other, execute)
    assert len(cache._states) == 1
    await cache.run("catalog", {**body, "inputs": {"length": 9}}, execute)
    assert tokens[-1] is None


def test_cache_rejects_nonpositive_checkpoint_counts() -> None:
    """A snapshot count below one fails at construction."""
    with pytest.raises(ValueError, match="positive"):
        execution_cache.ExecutionCache(max_checkpoints=0)


@pytest.mark.asyncio
async def test_instrument_read_time_does_not_change_the_key() -> None:
    """A newer instrument read time keeps hits and snapshots valid."""
    cache = execution_cache.ExecutionCache()
    calls: list[dict[str, Any]] = []

    async def execute(bundle: Any) -> dict[str, Any]:
        """Records the input and returns a snapshot.

        Args:
            bundle: Prepared worker input.

        Returns:
            Empty plots and an opaque token.
        """
        calls.append(bundle)
        return {"plots": [], "_checkpoint": "opaque"}

    body = {**_bundle(), "instrument": {"tick_size": "0.1", "as_of_ms": 1}}
    await cache.run("a", body, execute)
    later = {**body, "instrument": {"tick_size": "0.1", "as_of_ms": 2}}
    await cache.run("a", later, execute)
    assert len(calls) == 1
    later["bars"] = [*body["bars"][:-1], {"time_ms": 60, "end_ms": 120}]
    await cache.run("a", later, execute)
    assert calls[-1]["_checkpoint"] == "opaque"
    assert calls[-1]["instrument"]["as_of_ms"] == 2
    changed = {**later, "instrument": {"tick_size": "1", "as_of_ms": 2}}
    await cache.run("a", changed, execute)
    assert "_checkpoint" not in calls[-1]
