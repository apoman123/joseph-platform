# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Persistence and job execution of multi-instrument backtest runs.

One ``backtest_multi_runs`` row keeps one multi-run: the pinned script,
the window, the settings, inputs and selection (explicit ids, groups with
their top-N cap, watchlists), the status, the resolution record, one
outcome entry per instrument -- its Strategy Report or its error, plus
the single-run id the completed run was kept under for deep links -- the
aggregate report, the annualisation convention, the run's warnings and
its timestamps. Long batches run as background jobs on the script-jobs
pattern so the launch call returns promptly; the cancel route marks an
in-flight run ``cancelled`` and abandons its batch, the way the scan and
screen jobs do; a restart marks every run that was still pending or
running as failed.
"""

from __future__ import annotations

import asyncio
import contextvars
import json
import logging
import secrets
from collections.abc import Callable
from collections.abc import Sequence
from typing import Annotated
from typing import Any
from typing import Literal
from typing import Protocol

import pydantic
import sqlalchemy as sa

from joseph.domain import errors
from joseph.domain import identity
from joseph.instrument_groups import service as group_service
from joseph.market_data.adapters import http as venue_http
from joseph.platform import db
from joseph.scripts import authoring
from joseph.scripts import models
from joseph.scripts import multi_backtest
from joseph.scripts import multi_models
from joseph.scripts import resolution
from joseph.scripts import runs
from joseph.scripts import service
from joseph.watchlists import service as watchlist_service

METADATA = sa.MetaData()
"""SQL metadata of the multi-run table."""

MULTI_RUNS = sa.Table(
    "backtest_multi_runs",
    METADATA,
    sa.Column("tenant_id", sa.String(128), primary_key=True),
    sa.Column("run_id", sa.String(32), primary_key=True),
    sa.Column("script_id", sa.String(128), nullable=False),
    sa.Column("version", sa.Integer, nullable=False),
    sa.Column("language", sa.String(16), nullable=False),
    sa.Column("timeframe", sa.String(16), nullable=False),
    sa.Column("from_ms", sa.BigInteger, nullable=True),
    sa.Column("to_ms", sa.BigInteger, nullable=True),
    sa.Column("settings_json", sa.Text, nullable=False),
    sa.Column("inputs_json", sa.Text, nullable=False),
    sa.Column("selection_json", sa.Text, nullable=False),
    sa.Column("status", sa.String(16), nullable=False),
    sa.Column("resolution_json", sa.Text, nullable=True),
    sa.Column("outcomes_json", sa.Text, nullable=True),
    sa.Column("aggregate_json", sa.Text, nullable=True),
    sa.Column("periods_per_year", sa.Float, nullable=True),
    sa.Column("warnings_json", sa.Text, nullable=False),
    sa.Column("error", sa.Text, nullable=True),
    sa.Column("created_at_ms", sa.BigInteger, nullable=False),
    sa.Column("updated_at_ms", sa.BigInteger, nullable=False),
)
"""One multi-run per row: request, selection, status, outcomes and
aggregate as contract JSON; rows change only through this module."""

LOGGER = logging.getLogger(__name__)
"""Module logger; the wheel-absent degradation warning goes here."""

_ABANDONED = (
    "server restarted before this multi-run completed; submit a new run"
)
"""Error a restart stamps onto runs that were still in flight."""

_MAX_RUNNING = 2
"""Multi-runs one process launches at once."""

_RUNNING_PRINCIPAL: contextvars.ContextVar[identity.Principal | None] = (
    contextvars.ContextVar("joseph_multi_run_principal", default=None)
)
"""The owner of the multi-run whose task is in flight; the group
resolver adapter reads it so ``ug_`` ids scope to that tenant."""


class MultiRunSelection(pydantic.BaseModel):
    """The instrument selection a multi-run asked for.

    Attributes:
        instrument_ids: Explicitly selected instrument ids.
        group_ids: Group ids the run expands.
        group_top_n: Membership cap handed to every group, or None.
        watchlist_ids: Watchlist ids the run expands.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    instrument_ids: list[str] = pydantic.Field(default_factory=list)
    group_ids: list[str] = pydantic.Field(default_factory=list)
    group_top_n: Annotated[int, pydantic.Field(ge=1)] | None = None
    watchlist_ids: list[str] = pydantic.Field(default_factory=list)


class MultiRunOutcomeItem(pydantic.BaseModel):
    """One instrument's slot: its kept run, its result or its failure.

    Attributes:
        instrument_id: The instrument the run targeted.
        run_id: The single-run id the completed run was kept under in
            the backtest history (``GET /v1/backtests/{run_id}``); None
            when the instrument failed.
        result: Its Strategy Report contract; None when it failed.
        error: Why it failed; None when it succeeded.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    instrument_id: str
    run_id: str | None = None
    result: models.ScriptResult | None = None
    error: str | None = None


class MultiRunItem(pydantic.BaseModel):
    """One multi-run as the history list shows it.

    Attributes:
        run_id: ``mrun_`` and 16 hexadecimal digits.
        script_id: The script every instrument ran.
        version: Pinned script version, 0 for catalog scripts.
        language: Language the script runs in.
        timeframe: The chart timeframe of the runs.
        from_ms: Requested window start, or None.
        to_ms: Requested window end, or None.
        status: pending, running, complete, failed or cancelled.
        instruments: Instruments the selection resolved to; 0 before
            the resolution.
        completed: Instruments whose run completed.
        failed: Instruments captured as errors.
        created_at_ms: Launch time, UTC epoch milliseconds.
        updated_at_ms: Time of the last status change.
        error: Job-level failure reason, otherwise None.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    run_id: str
    script_id: str
    version: int
    language: str
    timeframe: str
    from_ms: int | None = None
    to_ms: int | None = None
    status: Literal["pending", "running", "complete", "failed", "cancelled"]
    instruments: int = 0
    completed: int = 0
    failed: int = 0
    created_at_ms: int
    updated_at_ms: int
    error: str | None = None


class MultiRun(pydantic.BaseModel):
    """One persisted multi-run with its full record.

    Attributes:
        run_id: ``mrun_`` and 16 hexadecimal digits.
        script_id: The script every instrument ran.
        version: Pinned script version, 0 for catalog scripts.
        language: Language the script runs in.
        timeframe: The chart timeframe of the runs.
        from_ms: Requested window start, or None.
        to_ms: Requested window end, or None.
        status: pending, running, complete, failed or cancelled.
        created_at_ms: Launch time, UTC epoch milliseconds.
        updated_at_ms: Time of the last status change.
        error: Job-level failure reason, otherwise None.
        settings: The per-instrument run settings: limit, initial
            equity, commission and slippage, account currency, rf and,
            when the request carried them, the strategy properties
            every run used.
        inputs: The script input values the runs used.
        selection: The selection as asked.
        resolution: How the selection expanded; None before the runs
            resolved it.
        periods_per_year: The aggregate's annualisation convention;
            None when no instrument completed.
        outcomes: One entry per selected instrument, in run order.
        aggregate: The aggregate report bundle; None when no
            instrument completed.
        warnings: Pooling and convention warnings of the run.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    run_id: str
    script_id: str
    version: int
    language: str
    timeframe: str
    from_ms: int | None = None
    to_ms: int | None = None
    status: Literal["pending", "running", "complete", "failed", "cancelled"]
    created_at_ms: int
    updated_at_ms: int
    error: str | None = None
    settings: dict[str, Any]
    inputs: dict[str, Any]
    selection: MultiRunSelection
    resolution: multi_models.MultiResolution | None = None
    periods_per_year: float | None = None
    outcomes: list[MultiRunOutcomeItem] = pydantic.Field(default_factory=list)
    aggregate: multi_models.MultiBundle | None = None
    warnings: list[str] = pydantic.Field(default_factory=list)


class MultiRunList(pydantic.BaseModel):
    """Answer of ``GET /v1/backtests/multi``.

    Attributes:
        runs: The tenant's persisted multi-runs, newest first.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    runs: list[MultiRunItem]


class MultiRunLaunch(pydantic.BaseModel):
    """Answer of ``POST /v1/backtests/multi``.

    Attributes:
        run_id: The new multi-run id to poll.
        script_id: The resolved script id.
        version: The pinned script version, 0 for catalog scripts.
        status: Always ``pending`` at launch.
        created_at_ms: Launch time, UTC epoch milliseconds.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    run_id: str
    script_id: str
    version: int
    status: Literal["pending"]
    created_at_ms: int


def new_multi_run_id() -> str:
    """Draws a new multi-run id.

    Returns:
        ``mrun_`` and 16 random lowercase hexadecimal digits.
    """
    return f"mrun_{secrets.token_hex(8)}"


def _dumps(value: Any) -> str:
    """Serializes a stored column the way the run store stores it.

    Args:
        value: JSON-serializable value.

    Returns:
        Compact JSON text, non-ASCII characters kept.
    """
    return json.dumps(value, separators=(",", ":"), ensure_ascii=False)


def _tenant(
    principal: identity.Principal, run_id: str | None = None
) -> sa.ColumnElement[bool]:
    """Selects the tenant's multi-runs, or one of them.

    Args:
        principal: Caller.
        run_id: One multi-run, or None for all.

    Returns:
        SQL predicate.
    """
    clauses = [MULTI_RUNS.c.tenant_id == principal.tenant_id]
    if run_id is not None:
        clauses.append(MULTI_RUNS.c.run_id == run_id)
    return sa.and_(*clauses)


def _unknown(run_id: str) -> errors.NotFoundError:
    """Builds the error for a multi-run the tenant does not have.

    Args:
        run_id: Requested id.

    Returns:
        A 404 ``NOT_FOUND`` error.
    """
    return errors.NotFoundError(f"unknown multi backtest run {run_id}")


def _item(row: sa.Row[tuple[Any, ...]]) -> MultiRunItem:
    """Builds a history list item from a stored row.

    Args:
        row: One ``backtest_multi_runs`` row.

    Returns:
        The list item with its outcome counts.
    """
    outcomes: list[dict[str, Any]] = (
        json.loads(row.outcomes_json) if row.outcomes_json is not None else []
    )
    resolution_record: dict[str, Any] | None = (
        json.loads(row.resolution_json)
        if row.resolution_json is not None
        else None
    )
    return MultiRunItem(
        run_id=row.run_id,
        script_id=row.script_id,
        version=row.version,
        language=row.language,
        timeframe=row.timeframe,
        from_ms=row.from_ms,
        to_ms=row.to_ms,
        status=row.status,
        instruments=(
            len(resolution_record["selected"])
            if resolution_record is not None
            else 0
        ),
        completed=sum(1 for item in outcomes if item["error"] is None),
        failed=sum(1 for item in outcomes if item["error"] is not None),
        created_at_ms=row.created_at_ms,
        updated_at_ms=row.updated_at_ms,
        error=row.error,
    )


def _detail(row: sa.Row[tuple[Any, ...]]) -> MultiRun:
    """Builds the full multi-run from a stored row.

    Args:
        row: One ``backtest_multi_runs`` row.

    Returns:
        The run with every stored section parsed.
    """
    outcomes = json.loads(row.outcomes_json or "[]")
    record: multi_models.MultiResolution | None = None
    if row.resolution_json is not None:
        record = multi_models.MultiResolution.model_validate_json(
            row.resolution_json
        )
    bundle: multi_models.MultiBundle | None = None
    if row.aggregate_json is not None:
        bundle = multi_models.MultiBundle.model_validate_json(
            row.aggregate_json
        )
    return MultiRun(
        run_id=row.run_id,
        script_id=row.script_id,
        version=row.version,
        language=row.language,
        timeframe=row.timeframe,
        from_ms=row.from_ms,
        to_ms=row.to_ms,
        status=row.status,
        created_at_ms=row.created_at_ms,
        updated_at_ms=row.updated_at_ms,
        error=row.error,
        settings=json.loads(row.settings_json),
        inputs=json.loads(row.inputs_json),
        selection=MultiRunSelection.model_validate_json(row.selection_json),
        resolution=record,
        periods_per_year=row.periods_per_year,
        outcomes=[
            MultiRunOutcomeItem.model_validate(item) for item in outcomes
        ],
        aggregate=bundle,
        warnings=json.loads(row.warnings_json),
    )


class MultiRunStore:
    """Reads and changes the tenant's persisted multi-instrument runs."""

    def __init__(
        self,
        engine: sa.Engine,
        now_ms: Callable[[], int],
        new_id: Callable[[], str] | None = None,
    ) -> None:
        """Connects the store, migrates the database and marks abandoned runs.

        Args:
            engine: Application SQL engine.
            now_ms: Service clock in UTC epoch milliseconds.
            new_id: Multi-run id generator, or None for
                ``new_multi_run_id`` (looked up on each call, so a test
                can pin it).
        """
        self._engine = engine
        self._now_ms = now_ms
        self._new_id = new_id
        db.migrate(engine)
        with engine.begin() as connection:
            connection.execute(
                MULTI_RUNS.update()
                .where(MULTI_RUNS.c.status.in_(["pending", "running"]))
                .values(
                    status="failed",
                    error=_ABANDONED,
                    updated_at_ms=self._now_ms(),
                )
            )

    def create(
        self,
        principal: identity.Principal,
        *,
        script_id: str,
        version: int,
        language: str,
        request: multi_models.MultiRunRequest,
    ) -> str:
        """Keeps a launched multi-run as pending.

        Args:
            principal: Tenant the run belongs to.
            script_id: Resolved script id.
            version: Pinned script version, 0 for catalog scripts.
            language: Language the script runs in.
            request: The multi-run request whose settings, inputs and
                selection are kept.

        Returns:
            The new multi-run id.
        """
        settings: dict[str, Any] = {
            "limit": request.limit,
            "initial_equity": request.initial_equity,
            "commission_bps": request.commission_bps,
            "slippage_bps": request.slippage_bps,
            "account_currency": request.account_currency,
            "rf": request.rf,
        }
        if request.strategy_properties is not None:
            settings["strategy_properties"] = request.strategy_properties
        selection = MultiRunSelection(
            instrument_ids=list(request.instrument_ids),
            group_ids=list(request.group_ids),
            group_top_n=request.group_top_n,
            watchlist_ids=list(request.watchlist_ids),
        )
        run_id = (self._new_id or new_multi_run_id)()
        now = self._now_ms()
        with self._engine.begin() as connection:
            connection.execute(
                MULTI_RUNS.insert().values(
                    tenant_id=principal.tenant_id,
                    run_id=run_id,
                    script_id=script_id,
                    version=version,
                    language=language,
                    timeframe=request.tf.value,
                    from_ms=request.from_ms,
                    to_ms=request.to_ms,
                    settings_json=_dumps(settings),
                    inputs_json=_dumps(request.inputs),
                    selection_json=selection.model_dump_json(),
                    status="pending",
                    warnings_json="[]",
                    created_at_ms=now,
                    updated_at_ms=now,
                )
            )
        return run_id

    def start(self, principal: identity.Principal, run_id: str) -> None:
        """Marks a pending multi-run as running.

        A run that is not pending, one another tenant owns, or one the
        tenant deleted changes nothing.

        Args:
            principal: Caller.
            run_id: Multi-run id.

        Returns:
            None after the status change.
        """
        with self._engine.begin() as connection:
            connection.execute(
                MULTI_RUNS.update()
                .where(
                    _tenant(principal, run_id),
                    MULTI_RUNS.c.status == "pending",
                )
                .values(status="running", updated_at_ms=self._now_ms())
            )

    def complete(
        self,
        principal: identity.Principal,
        run_id: str,
        *,
        resolution: multi_models.MultiResolution,
        outcomes: Sequence[MultiRunOutcomeItem],
        aggregate: multi_models.MultiBundle | None,
        periods_per_year: float | None,
        warnings: Sequence[str],
    ) -> None:
        """Stores a finished multi-run's outcomes and aggregate report.

        A run the tenant deleted while the batch ran changes nothing.

        Args:
            principal: Caller.
            run_id: Multi-run id.
            resolution: How the selection expanded.
            outcomes: One entry per selected instrument, in run order.
            aggregate: The validated aggregate bundle, or None when no
                instrument completed.
            periods_per_year: The aggregate's annualisation convention.
            warnings: Pooling and convention warnings of the run.

        Returns:
            None after the row was kept.
        """
        with self._engine.begin() as connection:
            connection.execute(
                MULTI_RUNS.update()
                .where(
                    _tenant(principal, run_id),
                    MULTI_RUNS.c.status.in_(["pending", "running"]),
                )
                .values(
                    status="complete",
                    resolution_json=resolution.model_dump_json(),
                    outcomes_json=_dumps(
                        [item.model_dump(mode="json") for item in outcomes]
                    ),
                    aggregate_json=(
                        aggregate.model_dump_json()
                        if aggregate is not None
                        else None
                    ),
                    periods_per_year=periods_per_year,
                    warnings_json=_dumps(list(warnings)),
                    error=None,
                    updated_at_ms=self._now_ms(),
                )
            )

    def fail(
        self, principal: identity.Principal, run_id: str, error: str
    ) -> None:
        """Marks a multi-run failed with its job-level error.

        A run that already reached a terminal state, one another tenant
        owns, or one the tenant deleted changes nothing.

        Args:
            principal: Caller.
            run_id: Multi-run id.
            error: Why the batch failed.

        Returns:
            None after the status change.
        """
        with self._engine.begin() as connection:
            connection.execute(
                MULTI_RUNS.update()
                .where(
                    _tenant(principal, run_id),
                    MULTI_RUNS.c.status.in_(["pending", "running"]),
                )
                .values(
                    status="failed",
                    error=error[:400],
                    updated_at_ms=self._now_ms(),
                )
            )

    def cancel(self, principal: identity.Principal, run_id: str) -> None:
        """Marks a pending or running multi-run cancelled.

        A run that already reached a terminal state, one another tenant
        owns, or one the tenant deleted changes nothing.

        Args:
            principal: Caller.
            run_id: Multi-run id.

        Returns:
            None after the status change.
        """
        with self._engine.begin() as connection:
            connection.execute(
                MULTI_RUNS.update()
                .where(
                    _tenant(principal, run_id),
                    MULTI_RUNS.c.status.in_(["pending", "running"]),
                )
                .values(
                    status="cancelled",
                    updated_at_ms=self._now_ms(),
                )
            )

    def list_runs(self, principal: identity.Principal) -> MultiRunList:
        """Lists the tenant's persisted multi-runs.

        Args:
            principal: Caller.

        Returns:
            Multi-runs, newest first (ties by id).
        """
        with self._engine.connect() as connection:
            rows = connection.execute(
                sa.select(MULTI_RUNS)
                .where(_tenant(principal))
                .order_by(
                    sa.desc(MULTI_RUNS.c.created_at_ms),
                    sa.desc(MULTI_RUNS.c.run_id),
                )
            )
        return MultiRunList(runs=[_item(row) for row in rows])

    def get(self, principal: identity.Principal, run_id: str) -> MultiRun:
        """Reads one of the tenant's multi-runs.

        Args:
            principal: Caller.
            run_id: Multi-run id.

        Returns:
            The run.

        Raises:
            errors.NotFoundError: If the tenant has no such run.
        """
        with self._engine.connect() as connection:
            row = connection.execute(
                sa.select(MULTI_RUNS).where(_tenant(principal, run_id))
            ).first()
        if row is None:
            raise _unknown(run_id)
        return _detail(row)

    def delete(self, principal: identity.Principal, run_id: str) -> None:
        """Deletes a multi-run.

        Args:
            principal: Caller.
            run_id: Multi-run id.

        Raises:
            errors.NotFoundError: If the tenant has no such run.
        """
        with self._engine.begin() as connection:
            deleted = connection.execute(
                MULTI_RUNS.delete().where(_tenant(principal, run_id))
            ).rowcount
        if deleted != 1:
            raise _unknown(run_id)


class MultiRunner(Protocol):
    """The multi-instrument orchestration a batch job runs."""

    async def run(
        self,
        principal: identity.Principal,
        request: multi_models.MultiRunRequest,
    ) -> multi_models.MultiRunResult:
        """Runs the script over every selected instrument.

        Args:
            principal: Authenticated tenant owner.
            request: The multi-run request.

        Returns:
            The per-instrument outcomes, the validated aggregate when at
            least one instrument completed, and the run's warnings.
        """
        ...


class GroupResolverAdapter:
    """Expands group ids through the group service within the running tenant.

    The ``MultiBacktestService`` group protocol carries no principal, so
    the adapter reads the owner of the multi-run whose task is in flight
    from :data:`_RUNNING_PRINCIPAL`; outside a multi-run task it resolves
    with no principal, which serves presets but not ``ug_`` user groups.

    Attributes:
        groups: The instrument-group service.
    """

    def __init__(self, groups: group_service.InstrumentGroupService) -> None:
        """Binds the group service.

        Args:
            groups: Group resolution over the live instrument registry.
        """
        self.groups = groups

    async def __call__(self, group_id: str, top_n: int | None) -> Sequence[str]:
        """Resolves one group within the running multi-run's tenant.

        Args:
            group_id: Preset or user-group id.
            top_n: Membership cap for top-N style groups, or None.

        Returns:
            The member instrument ids, in resolver order.
        """
        resolved = await self.groups.resolve(
            group_id, top_n=top_n, principal=_RUNNING_PRINCIPAL.get()
        )
        return resolved.members


class WatchlistResolverAdapter:
    """Expands watchlist ids through the watchlist service.

    Attributes:
        watchlists: The watchlist store.
    """

    def __init__(self, watchlists: watchlist_service.WatchlistService) -> None:
        """Binds the watchlist store.

        Args:
            watchlists: Named-list store scoped per tenant and user.
        """
        self.watchlists = watchlists

    async def __call__(
        self, principal: identity.Principal, watchlist_id: str
    ) -> Sequence[str]:
        """Resolves one watchlist for its owner.

        Args:
            principal: The authenticated owner of the watchlist.
            watchlist_id: The watchlist to expand.

        Returns:
            The member instrument ids, in list order.
        """
        watchlist = self.watchlists.get(principal, watchlist_id)
        return watchlist.instrument_ids()


class MultiRunJobs:
    """Launches multi-instrument backtests as background jobs.

    Every instrument's completed run is kept in the single-run history,
    so the multi-run's outcomes carry the ids the UI deep-links each
    instrument's Strategy Report with.
    """

    def __init__(
        self,
        *,
        multi: MultiRunner,
        store: MultiRunStore,
        history: runs.BacktestRuns,
        resolve: Callable[[str, str, int | None], resolution.ResolvedScript],
        now_ms: Callable[[], int],
        max_running: int = _MAX_RUNNING,
    ) -> None:
        """Connects the batch runner, the stores and the script resolution.

        Args:
            multi: The orchestration every batch runs through.
            store: The multi-run store.
            history: The single-run store each completed instrument run
                is kept in.
            resolve: Script resolution (tenant, id, version), used to
                pin the version and language at launch.
            now_ms: Service clock in UTC epoch milliseconds.
            max_running: Multi-runs this process launches at once.
        """
        self._multi = multi
        self._store = store
        self._history = history
        self._resolve = resolve
        self._now_ms = now_ms
        self._max_running = max_running
        self._tasks: dict[str, asyncio.Task[None]] = {}

    def submit(
        self,
        principal: identity.Principal,
        request: multi_models.MultiRunRequest,
    ) -> MultiRunLaunch:
        """Pins the script and starts a background multi-run.

        At most ``max_running`` multi-runs run at once. The cap counts
        this process's tasks and needs no storage: a restart marks every
        run that was still pending or running as failed, so none
        outlives the count.

        Args:
            principal: Authenticated owner.
            request: The multi-run selection and settings.

        Returns:
            The pending multi-run to poll at
            ``GET /v1/backtests/multi/{run_id}``.

        Raises:
            errors.ForbiddenError: If the caller's scopes forbid authoring.
            errors.NotFoundError: If the script or version is absent.
            errors.UnsupportedError: If a catalog script is disabled.
            errors.ValidationFailedError: If the script is not a strategy.
            errors.ConflictError: If the running cap is already reached.
        """
        authoring.require_write(principal)
        script = self._resolve(
            principal.tenant_id, request.script_id, request.version
        )
        if script.kind != "strategy":
            raise errors.ValidationFailedError(
                "a multi-run backtests a strategy script"
            )
        if len(self._tasks) >= self._max_running:
            raise errors.ConflictError(
                f"{self._max_running} multi-runs are already running; "
                "wait for one to finish"
            )
        language = (
            script.tenant.language if script.tenant is not None else "python"
        )
        run_id = self._store.create(
            principal,
            script_id=script.script_id,
            version=script.version,
            language=language,
            request=request,
        )
        # Batch candle loads yield the venue rate limit to waiting chart
        # loads; the task inherits the background mark.
        with venue_http.background():
            task = asyncio.create_task(
                self._execute(principal, run_id, language, request)
            )
        self._tasks[run_id] = task
        task.add_done_callback(lambda _: self._tasks.pop(run_id, None))
        return MultiRunLaunch(
            run_id=run_id,
            script_id=script.script_id,
            version=script.version,
            status="pending",
            created_at_ms=self._now_ms(),
        )

    def list_runs(self, principal: identity.Principal) -> MultiRunList:
        """Lists the tenant's persisted multi-runs.

        Args:
            principal: Caller.

        Returns:
            Multi-runs, newest first (ties by id).
        """
        return self._store.list_runs(principal)

    def get(self, principal: identity.Principal, run_id: str) -> MultiRun:
        """Reads one of the tenant's multi-runs.

        Args:
            principal: Caller.
            run_id: Multi-run id.

        Returns:
            The run.

        Raises:
            errors.NotFoundError: If the tenant has no such run.
        """
        return self._store.get(principal, run_id)

    def delete(self, principal: identity.Principal, run_id: str) -> None:
        """Deletes a multi-run.

        A run still in flight keeps running; its later writes change
        nothing.

        Args:
            principal: Caller.
            run_id: Multi-run id.

        Raises:
            errors.NotFoundError: If the tenant has no such run.
        """
        self._store.delete(principal, run_id)

    def cancel(self, principal: identity.Principal, run_id: str) -> MultiRun:
        """Cancels an owned multi-run, abandoning its in-flight batch.

        The batch task is cancelled at its next suspension point: the
        instruments still working keep no outcome, because the batch
        keeps its outcomes only when every instrument finishes. A run
        that already reached a terminal state answers unchanged, and a
        cancelled run frees its slot of the running cap.

        Args:
            principal: Authenticated owner.
            run_id: Multi-run id.

        Returns:
            The cancelled, or already finished, multi-run.

        Raises:
            errors.ForbiddenError: If the caller's scopes forbid authoring.
            errors.NotFoundError: If the tenant has no such run.
        """
        authoring.require_write(principal)
        run = self.get(principal, run_id)
        if run.status in {"pending", "running"}:
            self._store.cancel(principal, run_id)
            task = self._tasks.pop(run_id, None)
            if task is not None:
                task.cancel()
        return self.get(principal, run_id)

    async def _execute(
        self,
        principal: identity.Principal,
        run_id: str,
        language: str,
        request: multi_models.MultiRunRequest,
    ) -> None:
        """Runs the batch in the background and keeps its outcome.

        A failing batch is kept as a failed multi-run with its error,
        never raised into the event loop; a run deleted mid-flight
        changes nothing.

        Args:
            principal: Authenticated owner.
            run_id: The pending multi-run to run.
            language: The script's language for the kept single runs.
            request: The multi-run request.

        Returns:
            None when the batch finished or failed.
        """
        token = _RUNNING_PRINCIPAL.set(principal)
        try:
            self._store.start(principal, run_id)
            result = await self._multi.run(principal, request)
            outcomes = [
                self._keep(principal, request, outcome, language)
                for outcome in result.outcomes
            ]
            self._store.complete(
                principal,
                run_id,
                resolution=result.resolution,
                outcomes=outcomes,
                aggregate=result.aggregate,
                periods_per_year=result.periods_per_year,
                warnings=result.warnings,
            )
        except asyncio.CancelledError:
            raise
        except Exception as exc:  # noqa: BLE001 - isolation point: a failing batch must not take the server down
            self._store.fail(principal, run_id, _error_text(exc))
        finally:
            _RUNNING_PRINCIPAL.reset(token)

    def _keep(
        self,
        principal: identity.Principal,
        request: multi_models.MultiRunRequest,
        outcome: multi_models.MultiInstrumentOutcome,
        language: str,
    ) -> MultiRunOutcomeItem:
        """Keeps one completed instrument run in the single-run history.

        A failed instrument keeps no run: its error entry carries the
        reason instead. The kept run's id lets the UI deep-link each
        instrument's Strategy Report.

        Args:
            principal: Authenticated owner.
            request: The multi-run request.
            outcome: The instrument's outcome from the batch.
            language: The script's language for the kept run.

        Returns:
            The outcome entry, with its kept run id when it completed.
        """
        if outcome.result is None:
            return MultiRunOutcomeItem(
                instrument_id=outcome.instrument_id, error=outcome.error
            )
        run_id = self._history.save(
            principal,
            script_id=outcome.result.script_id,
            version=outcome.result.version,
            language=language,
            request=_instrument_run(request, outcome.instrument_id),
            summary=outcome.result.metrics,
            report=outcome.result.strategy,
        )
        return MultiRunOutcomeItem(
            instrument_id=outcome.instrument_id,
            run_id=run_id,
            result=outcome.result,
        )


def _instrument_run(
    request: multi_models.MultiRunRequest, instrument_id: str
) -> models.ScriptRun:
    """Builds one instrument's single-run request for the history.

    Args:
        request: The multi-run request.
        instrument_id: The instrument the run targeted.

    Returns:
        The ScriptRun whose settings, inputs and strategy properties the
        kept run records.
    """
    return models.ScriptRun(
        version=request.version,
        instrument_id=instrument_id,
        tf=request.tf,
        limit=request.limit,
        from_ms=request.from_ms,
        to_ms=request.to_ms,
        inputs=request.inputs,
        initial_equity=request.initial_equity,
        commission_bps=request.commission_bps,
        slippage_bps=request.slippage_bps,
        strategy_properties=request.strategy_properties,
    )


def _error_text(exc: Exception) -> str:
    """Renders a batch failure as the run's error entry.

    Args:
        exc: The failure the batch raised.

    Returns:
        The domain message or the exception text, bounded to 400
        characters.
    """
    message = exc.message if isinstance(exc, errors.JosephError) else str(exc)
    return message[:400]


def default_service(
    scripts: service.ScriptService,
    groups: GroupResolverAdapter,
    watchlists: WatchlistResolverAdapter,
) -> multi_backtest.MultiBacktestService | None:
    """Builds the multi-run orchestration, degrading without the wheel.

    Args:
        scripts: The script service every instrument run goes through.
        groups: Group resolver adapter over the group service.
        watchlists: Watchlist resolver adapter over the watchlist store.

    Returns:
        The connected service, or ``None`` when the
        ``joseph_backtest_multi_py`` wheel is not installed; the multi
        routes then stay unmounted, the pre-wire behaviour.
    """
    try:
        return multi_backtest.MultiBacktestService(
            scripts, groups=groups, watchlists=watchlists
        )
    except ImportError as exc:
        LOGGER.warning("multi backtests disabled: %s", exc)
        return None
