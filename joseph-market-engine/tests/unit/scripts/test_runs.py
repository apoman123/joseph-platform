# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The persisted backtest run history (``joseph.scripts.runs``)."""

from __future__ import annotations

import re
from collections.abc import Sequence
from typing import Any

import pytest

from joseph.domain import errors
from joseph.domain import identity
from joseph.platform import db
from joseph.scripts import models
from joseph.scripts import runs

TENANT = identity.Principal("tenant-a", "user-a")
OTHER = identity.Principal("tenant-b", "user-b")
"""The callers the tests act as."""

NOW = 1_795_277_530_000
"""The fixed service clock of the tests."""

SUMMARY = {"initial_capital": 10000.0, "final_capital": 10500.0}
"""The summary the tests save."""


def _history(ids: Sequence[str] = ()) -> runs.BacktestRuns:
    """Builds a history over a fresh migrated in-memory database.

    Args:
        ids: Run ids the pinned generator hands out in order; generated
            ids follow once they run out.

    Returns:
        The service.
    """
    queued = list(ids)

    def next_id() -> str:
        """Hands out the next pinned run id, then generated ones.

        Returns:
            The next run id.
        """
        return queued.pop(0) if queued else runs.new_run_id()

    return runs.BacktestRuns(
        db.create_engine("sqlite://"), lambda: NOW, new_id=next_id
    )


def _request(**overrides: Any) -> models.ScriptRun:
    """Builds a strategy run request.

    Args:
        **overrides: ``ScriptRun`` field overrides.

    Returns:
        The request.
    """
    return models.ScriptRun.model_validate(
        {"instrument_id": "mock:perp:BTCUSD", "tf": "5m", **overrides},
        strict=False,
    )


def _save(history: runs.BacktestRuns, **overrides: Any) -> str:
    """Saves one strategy run.

    Args:
        history: History to save into.
        **overrides: ``save`` keyword overrides.

    Returns:
        The new run id.
    """
    fields: dict[str, Any] = {
        "script_id": "cross",
        "version": 2,
        "language": "pine",
        "request": _request(),
        "summary": SUMMARY,
        "report": {"report": {"all": {}}},
    }
    fields.update(overrides)
    return history.save(TENANT, **fields)


def test_save_keeps_the_request_settings_inputs_summary_and_report() -> None:
    """A saved row keeps every field the run asked for."""
    history = _history(["run_a"])
    run_id = _save(
        history,
        request=_request(
            from_ms=1000,
            to_ms=2000,
            inputs={"length": 10},
            strategy_properties={"initial_capital": 2500},
            commission_bps=5.0,
            slippage_bps=2.0,
        ),
    )
    assert run_id == "run_a"
    stored = history.get(TENANT, "run_a")
    assert stored.script_id == "cross"
    assert stored.version == 2
    assert stored.language == "pine"
    assert stored.instrument_id == "mock:perp:BTCUSD"
    assert stored.timeframe == "5m"
    assert (stored.from_ms, stored.to_ms) == (1000, 2000)
    assert stored.created_at_ms == NOW
    assert stored.settings == {
        "limit": 500,
        "initial_equity": 10000.0,
        "commission_bps": 5.0,
        "slippage_bps": 2.0,
        "strategy_properties": {"initial_capital": 2500},
    }
    assert stored.inputs == {"length": 10}
    assert stored.summary == SUMMARY
    assert stored.report == {"report": {"all": {}}}


def test_settings_leave_strategy_properties_out_when_unset() -> None:
    """The stored settings carry properties only when the run has some."""
    history = _history(["run_a"])
    _save(history)
    assert "strategy_properties" not in history.get(TENANT, "run_a").settings


def test_report_defaults_to_an_empty_snapshot() -> None:
    """A run without a report stores ``{}``."""
    history = _history(["run_a"])
    _save(history, report=None)
    assert history.get(TENANT, "run_a").report == {}


def test_list_reads_newest_first_with_ties_by_id() -> None:
    """Equal creation times order by run id, newest id first."""
    history = _history(["run_b", "run_a"])
    _save(history)
    _save(history)
    listed = history.list_runs(TENANT)
    assert [item.run_id for item in listed.runs] == ["run_b", "run_a"]
    assert all(item.summary == SUMMARY for item in listed.runs)


def test_list_is_scoped_to_the_callers_tenant() -> None:
    """One tenant's runs stay out of another's list."""
    history = _history(["run_a"])
    _save(history)
    assert history.list_runs(OTHER).runs == []


def test_get_reports_a_run_the_tenant_does_not_have() -> None:
    """Reading an unknown or foreign run id is a 404."""
    history = _history(["run_a"])
    _save(history)
    with pytest.raises(errors.NotFoundError):
        history.get(TENANT, "run_missing")
    with pytest.raises(errors.NotFoundError):
        history.get(OTHER, "run_a")


def test_delete_removes_the_run_once() -> None:
    """A run can be deleted, and deleting it again is a 404."""
    history = _history(["run_a"])
    _save(history)
    history.delete(TENANT, "run_a")
    assert history.list_runs(TENANT).runs == []
    with pytest.raises(errors.NotFoundError):
        history.delete(TENANT, "run_a")
    with pytest.raises(errors.NotFoundError):
        history.delete(OTHER, "run_a")


def test_new_run_id_draws_the_run_shape() -> None:
    """Generated ids are ``run_`` and sixteen lowercase hex digits."""
    for _ in range(20):
        assert re.fullmatch(r"run_[0-9a-f]{16}", runs.new_run_id())


def test_generated_ids_are_used_when_none_are_pinned() -> None:
    """A history without pinned ids draws its own for every run."""
    history = _history()
    run_id = _save(history, language="python", report=None)
    assert re.fullmatch(r"run_[0-9a-f]{16}", run_id)
    stored = history.get(TENANT, run_id)
    assert stored.language == "python"
    assert stored.report == {}
