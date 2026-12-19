# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The multi-run store and job launcher (``joseph.scripts.multi_runs``)."""

from __future__ import annotations

import asyncio
import logging
from collections.abc import Callable
from collections.abc import Sequence
from typing import Any
from typing import cast

import pytest
import sqlalchemy as sa

from joseph.domain import errors
from joseph.domain import identity
from joseph.domain import timeframes
from joseph.platform import db
from joseph.scripts import models
from joseph.scripts import multi_backtest
from joseph.scripts import multi_models
from joseph.scripts import multi_runs
from joseph.scripts import resolution
from joseph.scripts import runs

TENANT = identity.Principal("tenant-a", "user-a")
OTHER = identity.Principal("tenant-b", "user-b")
"""The callers the tests act as."""

NOW = 1_795_277_530_000
"""The fixed service clock of the tests."""

BTC = "mock:perp:BTCUSD"
ETH = "mock:perp:ETHUSD"
"""The instruments the tests select."""

SCRIPT = "builtin:ema-trend-long"
"""The catalog strategy the tests pin."""

ABANDONED = "server restarted before this multi-run completed; submit a new run"
"""The error a restart stamps onto in-flight runs."""


def _engine() -> sa.Engine:
    """Builds a fresh migrated in-memory database.

    Returns:
        The engine.
    """
    return db.create_engine("sqlite://")


def _store(
    engine: sa.Engine, ids: Sequence[str] = ()
) -> multi_runs.MultiRunStore:
    """Builds a multi-run store over the engine.

    Args:
        engine: Database to build over.
        ids: Multi-run ids the pinned generator hands out in order;
            generated ids follow once they run out.

    Returns:
        The store.
    """
    queued = list(ids)

    def next_id() -> str:
        """Hands out the next pinned id, then generated ones.

        Returns:
            The next multi-run id.
        """
        return queued.pop(0) if queued else multi_runs.new_multi_run_id()

    return multi_runs.MultiRunStore(engine, lambda: NOW, new_id=next_id)


def _request(**overrides: Any) -> multi_models.MultiRunRequest:
    """Builds a multi-run request.

    Args:
        **overrides: ``MultiRunRequest`` field overrides.

    Returns:
        The request.
    """
    body: dict[str, Any] = {
        "script_id": SCRIPT,
        "tf": "5m",
        "instrument_ids": [BTC],
    }
    body.update(overrides)
    return multi_models.MultiRunRequest.model_validate(body)


def _create(store: multi_runs.MultiRunStore, **overrides: Any) -> str:
    """Keeps one pending multi-run.

    Args:
        store: Store to create into.
        **overrides: ``create`` keyword overrides.

    Returns:
        The new multi-run id.
    """
    fields: dict[str, Any] = {
        "script_id": SCRIPT,
        "version": 0,
        "language": "python",
        "request": _request(),
    }
    fields.update(overrides)
    return store.create(TENANT, **fields)


def _result(instrument_id: str) -> models.ScriptResult:
    """Builds one completed strategy run.

    Args:
        instrument_id: The instrument the run targeted.

    Returns:
        The finished result.
    """
    return models.ScriptResult(
        script_id=SCRIPT,
        version=0,
        kind="strategy",
        source_hash="test",
        instrument_id=instrument_id,
        tf=timeframes.Timeframe.M5,
        bars_count=2,
        feed_state="DEMO",
        data_source="mock",
        complete=True,
        overlay=False,
        plots=[],
        fills=[],
        equity_curve=[
            models.PlotPoint(time_ms=NOW, value=10000.0),
            models.PlotPoint(time_ms=NOW + 300_000, value=10500.0),
        ],
        metrics={"initial_equity": 10000.0, "final_equity": 10500.0},
    )


def _resolution(selected: Sequence[str]) -> multi_models.MultiResolution:
    """Builds the resolution record of an explicit selection.

    Args:
        selected: The final instrument list.

    Returns:
        The resolution with no group or watchlist expansion.
    """
    return multi_models.MultiResolution(
        instrument_ids=list(selected),
        groups=[],
        watchlists=[],
        selected=list(selected),
    )


def _run_result(
    outcomes: Sequence[multi_models.MultiInstrumentOutcome],
) -> multi_models.MultiRunResult:
    """Builds a multi-run result around its outcomes.

    Args:
        outcomes: One entry per selected instrument.

    Returns:
        The result the fake runner answers with.
    """
    return multi_models.MultiRunResult(
        script_id=SCRIPT,
        tf="5m",
        account_currency="USD",
        resolution=_resolution([outcome.instrument_id for outcome in outcomes]),
        outcomes=list(outcomes),
    )


def _resolve(
    tenant_id: str, script_id: str, version: int | None = None
) -> resolution.ResolvedScript:
    """Answers a resolved catalog strategy for every lookup.

    Args:
        tenant_id: Ignored caller tenant.
        script_id: The catalog id to echo.
        version: Ignored; catalog scripts pin 0.

    Returns:
        The catalog strategy resolution.
    """
    del tenant_id, version
    return resolution.ResolvedScript(
        script_id=script_id,
        version=0,
        kind="strategy",
        name="EMA trend long",
        overlay=False,
        defaults={},
        requests={},
        source_hash="test",
        entry=None,
        tenant=None,
    )


def _indicator_resolve(
    tenant_id: str, script_id: str, version: int | None = None
) -> resolution.ResolvedScript:
    """Answers a resolved catalog indicator for every lookup.

    Args:
        tenant_id: Ignored caller tenant.
        script_id: The catalog id to echo.
        version: Ignored; catalog scripts pin 0.

    Returns:
        The catalog indicator resolution.
    """
    del tenant_id, version
    return resolution.ResolvedScript(
        script_id=script_id,
        version=0,
        kind="indicator",
        name="EMA",
        overlay=True,
        defaults={},
        requests={},
        source_hash="test",
        entry=None,
        tenant=None,
    )


class _FakeRunner:
    """Multi-run orchestration stub answering a canned outcome."""

    def __init__(
        self,
        result: multi_models.MultiRunResult | None = None,
        failure: Exception | None = None,
    ) -> None:
        """Binds the canned outcome.

        Args:
            result: The result every ``run`` answers with.
            failure: The exception every ``run`` raises instead.
        """
        self._result = result
        self._failure = failure

    async def run(
        self,
        principal: identity.Principal,
        request: multi_models.MultiRunRequest,
    ) -> multi_models.MultiRunResult:
        """Answers the canned result or raises the canned failure.

        Args:
            principal: The owner the batch would run for.
            request: The multi-run request.

        Returns:
            The canned result.

        Raises:
            Exception: The canned failure, when one is bound.
        """
        del principal, request
        if self._failure is not None:
            raise self._failure
        assert self._result is not None
        return self._result


def _jobs(
    engine: sa.Engine,
    runner: _FakeRunner,
    ids: Sequence[str] = (),
    max_running: int = 2,
    resolve: Callable[
        [str, str, int | None], resolution.ResolvedScript
    ] = _resolve,
) -> multi_runs.MultiRunJobs:
    """Builds the launcher over fresh stores on one engine.

    Args:
        engine: Database both stores build over.
        runner: The orchestration stub every batch runs through.
        ids: Multi-run ids the pinned generator hands out in order.
        max_running: Concurrent batch cap of the launcher.
        resolve: Script resolution callable.

    Returns:
        The launcher.
    """
    return multi_runs.MultiRunJobs(
        multi=runner,
        store=_store(engine, ids),
        history=runs.BacktestRuns(engine, lambda: NOW),
        resolve=resolve,
        now_ms=lambda: NOW,
        max_running=max_running,
    )


def test_create_keeps_the_pending_row() -> None:
    """A created run keeps its pin, settings, inputs and selection."""
    store = _store(_engine(), ["mrun_a"])
    run_id = _create(
        store, request=_request(group_ids=["crypto-top-n"], group_top_n=10)
    )
    assert run_id == "mrun_a"
    stored = store.get(TENANT, "mrun_a")
    assert stored.status == "pending"
    assert stored.script_id == SCRIPT
    assert stored.version == 0
    assert stored.language == "python"
    assert stored.timeframe == "5m"
    assert stored.created_at_ms == NOW
    assert stored.updated_at_ms == NOW
    assert stored.settings == {
        "limit": 500,
        "initial_equity": 10000.0,
        "commission_bps": 0.0,
        "slippage_bps": 0.0,
        "account_currency": "USD",
        "rf": 0.0,
    }
    assert stored.inputs == {}
    assert stored.selection.group_ids == ["crypto-top-n"]
    assert stored.selection.group_top_n == 10
    assert stored.outcomes == []
    assert stored.aggregate is None
    assert stored.resolution is None


def test_create_keeps_the_strategy_properties() -> None:
    """A request's strategy properties ride in the stored settings."""
    store = _store(_engine(), ["mrun_a"])
    _create(
        store,
        request=_request(
            strategy_properties={"pyramiding": 2, "currency": "USD"}
        ),
    )
    stored = store.get(TENANT, "mrun_a")
    assert stored.settings["strategy_properties"] == {
        "pyramiding": 2,
        "currency": "USD",
    }


def test_runs_belong_to_their_tenant() -> None:
    """Another tenant sees no run, reads no run and deletes no run."""
    store = _store(_engine(), ["mrun_a"])
    _create(store)
    assert store.list_runs(OTHER).runs == []
    with pytest.raises(errors.NotFoundError):
        store.get(OTHER, "mrun_a")
    with pytest.raises(errors.NotFoundError):
        store.delete(TENANT, "mrun_missing")
    assert [item.run_id for item in store.list_runs(TENANT).runs] == ["mrun_a"]


def test_lifecycle_moves_the_status_through_its_states() -> None:
    """Lifecycle writes move the row through its states in order."""
    store = _store(_engine(), ["mrun_a"])
    _create(store)
    store.start(TENANT, "mrun_a")
    assert store.get(TENANT, "mrun_a").status == "running"
    outcome = multi_runs.MultiRunOutcomeItem(
        instrument_id=BTC, result=_result(BTC)
    )
    store.complete(
        TENANT,
        "mrun_a",
        resolution=_resolution([BTC]),
        outcomes=[outcome],
        aggregate=None,
        periods_per_year=None,
        warnings=["pooled in USD"],
    )
    stored = store.get(TENANT, "mrun_a")
    assert stored.status == "complete"
    assert stored.outcomes[0].instrument_id == BTC
    assert stored.outcomes[0].result is not None
    assert stored.resolution is not None
    assert stored.resolution.selected == [BTC]
    assert stored.warnings == ["pooled in USD"]
    store.fail(TENANT, "mrun_a", "too late")
    assert store.get(TENANT, "mrun_a").status == "complete"


def test_fail_keeps_the_error_of_a_running_batch() -> None:
    """A failing batch keeps its bounded error, not a result."""
    store = _store(_engine(), ["mrun_a"])
    _create(store)
    store.start(TENANT, "mrun_a")
    store.fail(TENANT, "mrun_a", "no runtime data")
    stored = store.get(TENANT, "mrun_a")
    assert stored.status == "failed"
    assert stored.error == "no runtime data"


def test_store_cancel_moves_only_a_live_run() -> None:
    """The guarded store cancel leaves terminal runs untouched."""
    store = _store(_engine(), ["mrun_a", "mrun_b"])
    _create(store)
    _create(store)
    store.start(TENANT, "mrun_a")
    store.cancel(TENANT, "mrun_a")
    assert store.get(TENANT, "mrun_a").status == "cancelled"
    store.complete(
        TENANT,
        "mrun_b",
        resolution=_resolution([]),
        outcomes=[],
        aggregate=None,
        periods_per_year=None,
        warnings=[],
    )
    store.cancel(TENANT, "mrun_b")
    assert store.get(TENANT, "mrun_b").status == "complete"


def test_writes_after_delete_change_nothing() -> None:
    """A run deleted mid-flight absorbs the job's later writes."""
    store = _store(_engine(), ["mrun_a"])
    _create(store)
    store.delete(TENANT, "mrun_a")
    store.start(TENANT, "mrun_a")
    store.complete(
        TENANT,
        "mrun_a",
        resolution=_resolution([BTC]),
        outcomes=[],
        aggregate=None,
        periods_per_year=None,
        warnings=[],
    )
    with pytest.raises(errors.NotFoundError):
        store.get(TENANT, "mrun_a")


def test_a_restart_marks_in_flight_runs_failed() -> None:
    """Reopening the store fails every pending or running row."""
    engine = _engine()
    store = _store(engine, ["mrun_a"])
    _create(store)
    store.start(TENANT, "mrun_a")
    reopened = _store(engine)
    stored = reopened.get(TENANT, "mrun_a")
    assert stored.status == "failed"
    assert stored.error == ABANDONED


def test_a_restart_leaves_a_cancelled_run_alone() -> None:
    """Cancelled is terminal: reopening the store keeps it cancelled."""
    engine = _engine()
    store = _store(engine, ["mrun_a"])
    _create(store)
    store.cancel(TENANT, "mrun_a")
    reopened = _store(engine)
    stored = reopened.get(TENANT, "mrun_a")
    assert stored.status == "cancelled"
    assert stored.error is None


async def test_submit_runs_the_batch_and_keeps_every_completed_run() -> None:
    """The launcher persists the batch and each instrument's run id."""
    engine = _engine()
    runner = _FakeRunner(
        result=_run_result(
            [
                multi_models.MultiInstrumentOutcome(
                    instrument_id=BTC, result=_result(BTC)
                ),
                multi_models.MultiInstrumentOutcome(
                    instrument_id=ETH, error="no bars"
                ),
            ]
        )
    )
    jobs = _jobs(engine, runner, ["mrun_a"])
    launch = jobs.submit(TENANT, _request(instrument_ids=[BTC, ETH]))
    assert launch.run_id == "mrun_a"
    assert launch.status == "pending"
    assert launch.script_id == SCRIPT
    await asyncio.gather(*list(jobs._tasks.values()))
    stored = jobs.get(TENANT, "mrun_a")
    assert stored.status == "complete"
    assert [item.instrument_id for item in stored.outcomes] == [BTC, ETH]
    kept_id = stored.outcomes[0].run_id
    assert kept_id is not None and kept_id.startswith("run_")
    assert stored.outcomes[1].error == "no bars"
    assert stored.outcomes[1].run_id is None
    single = runs.BacktestRuns(engine, lambda: NOW).get(TENANT, kept_id)
    assert single.instrument_id == BTC
    assert single.script_id == SCRIPT
    assert single.timeframe == "5m"
    assert single.settings["limit"] == 500


async def test_the_kept_single_runs_record_the_strategy_properties() -> None:
    """The history's single runs carry the request's property overrides."""
    engine = _engine()
    runner = _FakeRunner(
        result=_run_result(
            [
                multi_models.MultiInstrumentOutcome(
                    instrument_id=BTC, result=_result(BTC)
                )
            ]
        )
    )
    jobs = _jobs(engine, runner, ["mrun_a"])
    jobs.submit(TENANT, _request(strategy_properties={"pyramiding": 2}))
    await asyncio.gather(*list(jobs._tasks.values()))
    stored = jobs.get(TENANT, "mrun_a")
    kept_id = stored.outcomes[0].run_id
    assert kept_id is not None
    single = runs.BacktestRuns(engine, lambda: NOW).get(TENANT, kept_id)
    assert single.settings["strategy_properties"] == {"pyramiding": 2}


async def test_a_failing_batch_is_kept_failed_not_raised() -> None:
    """A batch failure becomes the run's error entry, never a crash."""
    engine = _engine()
    runner = _FakeRunner(failure=errors.MissingDataError("no runtime data"))
    jobs = _jobs(engine, runner, ["mrun_a"])
    jobs.submit(TENANT, _request())
    await asyncio.gather(*list(jobs._tasks.values()))
    stored = jobs.get(TENANT, "mrun_a")
    assert stored.status == "failed"
    assert stored.error == "no runtime data"


async def test_the_running_cap_refuses_another_batch() -> None:
    """In-flight batches at the cap refuse a new launch."""
    engine = _engine()
    runner = _FakeRunner(result=_run_result([]))
    jobs = _jobs(engine, runner, ["mrun_a"], max_running=1)
    jobs.submit(TENANT, _request())
    with pytest.raises(errors.ConflictError):
        jobs.submit(TENANT, _request())
    tasks = list(jobs._tasks.values())
    for task in tasks:
        task.cancel()
    await asyncio.gather(*tasks, return_exceptions=True)


async def test_a_non_strategy_script_is_refused_at_launch() -> None:
    """An indicator selection fails the launch, not every instrument."""
    engine = _engine()
    runner = _FakeRunner(result=_run_result([]))
    jobs = _jobs(engine, runner, resolve=_indicator_resolve)
    with pytest.raises(errors.ValidationFailedError):
        jobs.submit(TENANT, _request())
    assert jobs.list_runs(TENANT).runs == []


class _HangingRunner(_FakeRunner):
    """Multi-run stub blocking inside ``run`` until released.

    Attributes:
        entered: Set once the batch task is in flight.
        release: Set by the test to let the batch finish.
    """

    def __init__(self) -> None:
        """Starts with both control gates unset."""
        super().__init__()
        self.entered = asyncio.Event()
        self.release = asyncio.Event()

    async def run(
        self,
        principal: identity.Principal,
        request: multi_models.MultiRunRequest,
    ) -> multi_models.MultiRunResult:
        """Signals entry, then waits for the release gate.

        Args:
            principal: The owner the batch would run for (unused).
            request: The multi-run request (unused).

        Returns:
            An empty batch result once the gate opens.
        """
        self.entered.set()
        await self.release.wait()
        return _run_result([])


async def test_cancelling_an_in_flight_batch_leaves_it_unfailed() -> None:
    """Cancellation unwinds the task without marking the run failed."""
    engine = _engine()
    runner = _HangingRunner()
    jobs = _jobs(engine, runner, ["mrun_a"])
    jobs.submit(TENANT, _request())
    await runner.entered.wait()
    task = jobs._tasks["mrun_a"]
    task.cancel()

    with pytest.raises(asyncio.CancelledError):
        await task

    stored = jobs.get(TENANT, "mrun_a")
    assert stored.status == "running"
    assert stored.error is None


async def test_cancel_marks_an_in_flight_run_cancelled() -> None:
    """Cancelling stops the batch task and marks the run cancelled."""
    engine = _engine()
    runner = _HangingRunner()
    jobs = _jobs(engine, runner, ["mrun_a"])
    jobs.submit(TENANT, _request())
    await runner.entered.wait()
    task = jobs._tasks["mrun_a"]
    cancelled = jobs.cancel(TENANT, "mrun_a")
    assert cancelled.status == "cancelled"
    assert cancelled.error is None
    with pytest.raises(asyncio.CancelledError):
        await task
    stored = jobs.get(TENANT, "mrun_a")
    assert stored.status == "cancelled"
    assert stored.error is None
    # The cancelled run left the task registry: its cap slot is free.
    assert jobs._tasks == {}


async def test_cancel_of_a_finished_run_answers_it_unchanged() -> None:
    """A terminal run's cancel answers the run unchanged (idempotent)."""
    engine = _engine()
    runner = _FakeRunner(result=_run_result([]))
    jobs = _jobs(engine, runner, ["mrun_a"])
    jobs.submit(TENANT, _request())
    await asyncio.gather(*list(jobs._tasks.values()))
    cancelled = jobs.cancel(TENANT, "mrun_a")
    assert cancelled.status == "complete"
    assert jobs.get(TENANT, "mrun_a").status == "complete"


def test_cancel_scopes_to_the_tenant_and_404s_unknown_runs() -> None:
    """Cancellation stays within the tenant and 404s unknown ids."""
    engine = _engine()
    # Both stores open before the run exists: opening one marks the
    # in-flight rows of the others failed, the restart semantics.
    jobs = _jobs(engine, _FakeRunner(result=_run_result([])))
    store = _store(engine, ["mrun_a"])
    _create(store)
    with pytest.raises(errors.NotFoundError):
        jobs.cancel(OTHER, "mrun_a")
    with pytest.raises(errors.NotFoundError):
        jobs.cancel(TENANT, "mrun_missing")
    # The refusals left the run pending and untouched.
    assert store.get(TENANT, "mrun_a").status == "pending"


def test_default_service_degrades_without_the_wheel(
    monkeypatch: pytest.MonkeyPatch,
    caplog: pytest.LogCaptureFixture,
) -> None:
    """Without the wheel the factory warns and returns None."""
    monkeypatch.setattr(multi_backtest, "_MULTI_MODULE", "no_such_multi_wheel")
    caplog.set_level(logging.WARNING)

    made = multi_runs.default_service(
        cast("Any", None),
        cast("Any", None),
        cast("Any", None),
    )

    assert made is None
    assert "multi backtests disabled" in caplog.text
