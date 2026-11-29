# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Compares trusted checkpoints with complete indicator recomputation."""

from __future__ import annotations

import copy
import threading
from typing import Any

import pytest

import joseph_script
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
