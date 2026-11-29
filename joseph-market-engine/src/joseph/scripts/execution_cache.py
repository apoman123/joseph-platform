# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Tenant-scoped result caching, single-flight runs and opaque checkpoints."""

from __future__ import annotations

import asyncio
import collections
import dataclasses
import hashlib
import json
from collections.abc import Awaitable
from collections.abc import Callable
from collections.abc import Mapping
from typing import Any

from joseph.domain import errors


@dataclasses.dataclass(frozen=True, slots=True)
class _Checkpoint:
    """An opaque sandbox snapshot plus host-verifiable historical identities.

    Attributes:
        token: Base64 compressed pickle; only a sandbox may decode it.
        bars: SHA-256 identities of every evaluated prefix bar, in order.
        end_ms: Exclusive UTC millisecond end of the last prefix bar.
        extra: Identity of auxiliary bars closed by end_ms.
        periods: Identity of calendar bounds over the same prefix.
    """

    token: str
    bars: tuple[str, ...]
    end_ms: int
    extra: str
    periods: str


def _digest(value: object) -> str:
    """Hashes exact JSON inputs without retaining large source/data keys.

    Args:
        value: JSON-compatible settings or data; Decimal-like values stringify.

    Returns:
        SHA-256 hexadecimal digest of canonical finite JSON.

    Raises:
        errors.ValidationFailedError: If data is non-finite or cyclic.
    """
    try:
        encoded = json.dumps(
            value,
            sort_keys=True,
            allow_nan=False,
            default=str,
            separators=(",", ":"),
        ).encode()
    except (ValueError, RecursionError):
        raise errors.ValidationFailedError(
            "script input is not finite JSON"
        ) from None
    return hashlib.sha256(encoded).hexdigest()


def _history_identity(
    bundle: Mapping[str, Any], count: int, end_ms: int
) -> tuple[str, str]:
    """Hashes auxiliary data and calendar bounds visible to a saved prefix.

    Args:
        bundle: Full prepared source and bar input mapping.
        count: Number of main bars evaluated by the snapshot.
        end_ms: Exclusive UTC millisecond end of that historical prefix.

    Returns:
        Auxiliary-series and period-table SHA-256 identities, respectively.
    """
    extra = {
        alias: [bar for bar in bars if bar.get("end_ms", 0) <= end_ms]
        for alias, bars in bundle.get("extra_series", {}).items()
    }
    periods = {
        name: rows[:count] for name, rows in bundle.get("periods", {}).items()
    }
    return _digest(extra), _digest(periods)


def _observe(task: asyncio.Task[dict[str, Any]]) -> None:
    """Retrieves background failures when every waiting HTTP caller cancels.

    Args:
        task: Finished shared computation, possibly cancelled.

    Returns:
        None; exceptions remain available to awaiting callers.
    """
    if not task.cancelled():
        task.exception()


class ExecutionCache:
    """Caches exact tenant runs and verifies optional incremental snapshots.

    Attributes:
        stats: Integer counters for hits, misses, shared requests and bars
            evaluated.
            Intended for local diagnostics; contains no tenant data or source.
    """

    def __init__(
        self, *, max_bytes: int = 64_000_000, checkpoint_bytes: int = 32_000_000
    ) -> None:
        """Allocates bounded process-local LRU stores without external I/O.

        Args:
            max_bytes: Optional positive result-byte budget; default 64 MB.
            checkpoint_bytes: Optional positive snapshot-byte budget;
                default 32 MB.

        Raises:
            ValueError: Unless both byte budgets are positive.
        """
        if max_bytes <= 0 or checkpoint_bytes <= 0:
            raise ValueError("execution cache budgets must be positive")
        self.stats = {"hits": 0, "misses": 0, "shared": 0, "evaluated_bars": 0}
        self._max_bytes = max_bytes
        self._checkpoint_bytes = checkpoint_bytes
        self._results: collections.OrderedDict[
            str, tuple[dict[str, Any], int]
        ] = collections.OrderedDict()
        self._states: collections.OrderedDict[str, _Checkpoint] = (
            collections.OrderedDict()
        )
        self._pending: dict[str, asyncio.Task[dict[str, Any]]] = {}
        self._result_bytes = 0
        self._state_bytes = 0

    async def run(
        self,
        tenant_id: str,
        bundle: Mapping[str, Any],
        execute: Callable[[Mapping[str, Any]], Awaitable[dict[str, Any]]],
    ) -> dict[str, Any]:
        """Returns an exact cached run or shares one shielded sandbox request.

        Args:
            tenant_id: Required owning tenant identifier; part of every key.
            bundle: Full immutable source/dependencies, parameters and bars.
            execute: Async isolated runner accepting one JSON input mapping.

        Returns:
            Script output without private checkpoint or diagnostic fields.

        Raises:
            errors.JosephError: If isolated execution fails; failures are
                not cached.
            asyncio.CancelledError: If this waiter cancels; others continue.
        """
        key = _digest({"tenant": tenant_id, "bundle": bundle})
        cached = self._results.get(key)
        if cached is not None:
            self._results.move_to_end(key)
            self.stats["hits"] += 1
            return cached[0]
        pending = self._pending.get(key)
        if pending is None:
            self.stats["misses"] += 1
            pending = asyncio.create_task(
                self._compute(key, tenant_id, bundle, execute)
            )
            self._pending[key] = pending
            pending.add_done_callback(_observe)
        else:
            self.stats["shared"] += 1
        return await asyncio.shield(pending)

    async def _compute(
        self,
        key: str,
        tenant_id: str,
        bundle: Mapping[str, Any],
        execute: Callable[[Mapping[str, Any]], Awaitable[dict[str, Any]]],
    ) -> dict[str, Any]:
        """Executes, validates a resumable prefix, and updates bounded caches.

        Args:
            key: Exact tenant/input cache digest.
            tenant_id: Required owner used for snapshot isolation.
            bundle: Full prepared script input, never modified here.
            execute: Async isolated worker operation.

        Returns:
            Public worker output with internal fields removed.

        Raises:
            errors.JosephError: If execution or finite input validation fails.
        """
        try:
            base = {
                name: value
                for name, value in bundle.items()
                if name not in {"bars", "extra_series", "periods"}
            }
            state_key = _digest({"tenant": tenant_id, "bundle": base})
            bars = bundle.get("bars", [])
            identities = tuple(_digest(bar) for bar in bars)
            prepared = {**bundle, "_checkpoint_enabled": True}
            state = self._states.get(state_key)
            if (
                state is not None
                and state.bars == identities[: len(state.bars)]
            ):
                extra, periods = _history_identity(
                    bundle, len(state.bars), state.end_ms
                )
                if extra == state.extra and periods == state.periods:
                    prepared["_checkpoint"] = state.token
            raw = dict(await execute(prepared))
            token = raw.pop("_checkpoint", None)
            evaluated = raw.pop("_evaluated_bars", len(bars))
            self.stats["evaluated_bars"] += int(evaluated)
            if (
                isinstance(token, str)
                and len(token) <= 4_000_000
                and len(bars) > 1
            ):
                count = len(bars) - 1
                end_ms = int(
                    bars[count - 1].get("end_ms", bars[count - 1]["time_ms"])
                )
                extra, periods = _history_identity(bundle, count, end_ms)
                checkpoint = _Checkpoint(
                    token, identities[:count], end_ms, extra, periods
                )
                previous = self._states.pop(state_key, None)
                self._state_bytes -= len(previous.token) if previous else 0
                self._states[state_key] = checkpoint
                self._state_bytes += len(token)
                while (
                    self._state_bytes > self._checkpoint_bytes
                    or len(self._states) > 32
                ):
                    _, removed = self._states.popitem(last=False)
                    self._state_bytes -= len(removed.token)
            size = len(json.dumps(raw, allow_nan=False).encode())
            if size <= self._max_bytes:
                self._results[key] = (raw, size)
                self._result_bytes += size
                while (
                    self._result_bytes > self._max_bytes
                    or len(self._results) > 512
                ):
                    _, (_, removed_size) = self._results.popitem(last=False)
                    self._result_bytes -= removed_size
            return raw
        finally:
            self._pending.pop(key, None)
