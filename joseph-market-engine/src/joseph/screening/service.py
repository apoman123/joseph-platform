# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Screens: universes, value columns, filters and their background jobs.

A screen selects instruments (a watchlist, a venue's preset list or a
venue), measures the fixed columns from each instrument's daily bars,
runs every value column's script on bars of the column's timeframe and
keeps the instruments that pass every filter. It runs as a background
job stored with the scans in ``python_script_jobs`` (kind ``screen``):
submit, poll, cancel and retry the instruments that failed.

The Rust Market service (``crates/market-engine/src/screening``) runs the
same steps in the same order with the same messages.
"""

from __future__ import annotations

import asyncio
import dataclasses
import decimal
import importlib.resources
import json
import uuid
from collections.abc import Callable
from collections.abc import Sequence
from typing import Literal

import sqlalchemy as sa

from joseph.domain import errors
from joseph.domain import identity
from joseph.domain import instruments
from joseph.domain import timeframes
from joseph.market_data.adapters import http as venue_http
from joseph.market_data.app import service as market_service
from joseph.market_data.app import universe as market_universe
from joseph.platform import db
from joseph.screening import measure
from joseph.screening import models
from joseph.scripts import jobs as script_jobs
from joseph.scripts import models as script_models
from joseph.scripts import pine
from joseph.scripts import service as scripts_service
from joseph.watchlists import service as watchlist_service

JOBS = script_jobs.JOBS
"""The scan job table; screens are its ``screen`` rows."""

KIND = "screen"
"""Job kind of a screen."""

BATCH = 25
"""Instruments evaluated, then stored, together."""

DAILY_BARS = 400
"""Daily bars read for the fixed columns (a year back and more)."""

MAX_RUNNING = 4
"""Screens one process runs at once."""

RESTARTED = "server restarted before this screen completed; submit it again"
"""Error of a screen a stopped process left unfinished."""

BOOK_DEPTH = 100
"""Order-book levels per side a Filter column's snapshot carries."""

UNKNOWN_INSTRUMENT = "unknown instrument"
"""Reason of a listed instrument the service does not know."""


def new_job_id() -> str:
    """Draws a new screen job id.

    Returns:
        32 random lowercase hexadecimal digits.
    """
    return uuid.uuid4().hex


def presets() -> list[models.ScreenPreset]:
    """Reads every preset list.

    Returns:
        The presets of ``presets.json``, in file order.
    """
    text = (
        importlib.resources.files("joseph.screening")
        .joinpath("presets.json")
        .read_text(encoding="utf-8")
    )
    return [models.ScreenPreset.model_validate(row) for row in json.loads(text)]


@dataclasses.dataclass(frozen=True)
class _Outcome:
    """What evaluating one instrument gave.

    Attributes:
        instrument_id: Instrument.
        state: ``row``, ``excluded``, ``unavailable`` or ``error``.
        values: The row's latest values, for ``row``.
        message: Reason, for ``unavailable`` and ``error``.
    """

    instrument_id: str
    state: str
    values: dict[str, float | None] = dataclasses.field(default_factory=dict)
    message: str = ""


class Screens:
    """Runs screens and answers the screener's catalog questions.

    Attributes:
        scripts: Script resolution and runs.
        universe: Instrument universe and quotes.
        watchlists: The callers' watchlists.
        engine: Application SQL engine.
    """

    def __init__(
        self,
        scripts: scripts_service.ScriptService,
        source: market_universe.UniverseService,
        watchlists: watchlist_service.WatchlistService,
        engine: sa.Engine,
        new_id: Callable[[], str] | None = None,
    ) -> None:
        """Connects the service and fails screens a stopped process left.

        Args:
            scripts: Script resolution and runs.
            source: Instrument universe and quotes.
            watchlists: The caller's watchlists.
            engine: Application SQL engine.
            new_id: Job id generator, or None for ``new_job_id`` (looked up
                on each call, so a recorder can pin it).
        """
        self.scripts = scripts
        self.universe = source
        self.watchlists = watchlists
        self.engine = engine
        self._new_id = new_id
        self._tasks: dict[str, asyncio.Task[None]] = {}
        self._fetches = asyncio.Semaphore(8)
        db.migrate(engine)
        with engine.begin() as connection:
            for row in connection.execute(
                sa.select(JOBS).where(JOBS.c.kind == KIND)
            ).mappings():
                job = models.ScreenJob.model_validate_json(row["body_json"])
                if job.status in {"pending", "running"}:
                    job.status = "failed"
                    job.error = RESTARTED
                    connection.execute(
                        JOBS.update()
                        .where(
                            JOBS.c.tenant_id == row["tenant_id"],
                            JOBS.c.job_id == job.job_id,
                        )
                        .values(body_json=job.model_dump_json())
                    )

    async def stop(self) -> None:
        """Cancels the running screens before the service closes.

        Returns:
            None after every screen task ended.
        """
        tasks = list(self._tasks.values())
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)

    @property
    def market_data(self) -> market_service.MarketDataService:
        """The market data service the scripts read."""
        return self.scripts.market_data

    def presets(self) -> models.ScreenPresetList:
        """Lists the preset lists of the enabled venues.

        Returns:
            Presets in their fixed order.
        """
        enabled = set(self.market_data.registry.venues)
        return models.ScreenPresetList(
            presets=[row for row in presets() if row.venue in enabled]
        )

    def outputs(
        self,
        principal: identity.Principal,
        script_id: str,
        version: int | None,
    ) -> models.ScreenSourceOutputs:
        """Describes what a script offers a value column.

        Args:
            principal: Caller.
            script_id: Catalog id or own script slug.
            version: Own script version, latest when None.

        Returns:
            The script's inputs, plots, Pine Screener plots and alert
            conditions.

        Raises:
            errors.ValidationFailedError: For a library or a Pine source
                that does not compile.
            errors.NotFoundError: If an own script has no source.
        """
        script = self.scripts.resolve(principal.tenant_id, script_id, version)
        if script.kind == "library":
            raise errors.ValidationFailedError(
                f"{script.script_id} is a library; pick an indicator, "
                "filter, alert or strategy"
            )
        plots: list[str] = []
        screener: list[str] = []
        conditions: list[str] = []
        language: Literal["python", "pine"] = "python"
        if script.entry is not None:
            inputs = {
                name: dict(spec) for name, spec in script.entry.inputs.items()
            }
        else:
            version_body = script.tenant
            if version_body is None:
                raise errors.NotFoundError("script source is unavailable")
            stored = json.loads(version_body.model_dump_json())
            inputs = dict(stored.get("inputs") or {})
            if version_body.language == "pine":
                language = "pine"
                libraries = self.scripts.pine_libraries(
                    principal.tenant_id, version_body
                )
                report = pine.compile_source(version_body, libraries)
                if not report.get("valid"):
                    raise errors.ValidationFailedError(
                        str(report.get("message") or "invalid Pine source")[
                            :1000
                        ]
                    )
                plots = [str(name) for name in report["series_plots"]]
                screener = [str(name) for name in report["screener_plots"]]
                conditions = [
                    str(row["title"])
                    for row in report["declaration"]["alertconditions"]
                ]
        return models.ScreenSourceOutputs(
            script_id=script.script_id,
            version=script.version,
            title=script.name,
            kind=script.kind,
            language=language,
            inputs=inputs,
            defaults=dict(script.defaults),
            plots=plots,
            screener_plots=screener,
            alertconditions=conditions,
        )

    def _pin(
        self,
        principal: identity.Principal,
        index: int,
        column: models.ScreenColumn,
    ) -> models.ScreenColumnPin:
        """Resolves and checks one value column.

        Args:
            principal: Caller.
            index: Column position, for messages.
            column: Column.

        Returns:
            The pinned column.

        Raises:
            errors.ValidationFailedError: For a library, undeclared
                inputs, or a Filter column naming a plot or condition.
            errors.UnsupportedError: For own Python source while the
                isolated runtime is off.
        """
        script = self.scripts.resolve(
            principal.tenant_id, column.script_id, column.version
        )
        if script.kind == "library":
            raise errors.ValidationFailedError(
                f"{script.script_id} is a library; pick an indicator, "
                "filter, alert or strategy"
            )
        if not self.scripts.runnable(script):
            raise errors.UnsupportedError(
                "running a tenant Python script requires the enabled Docker "
                "runtime; built-in scripts run without it"
            )
        script_jobs.check_inputs(script, dict(column.inputs))
        if script.kind == "filter" and (
            column.plot is not None or column.alertcondition is not None
        ):
            raise errors.ValidationFailedError(
                f"columns[{index}] reads a Filter script, whose value is its "
                "decision"
            )
        pine_version = (
            script.tenant is not None and script.tenant.language == "pine"
        )
        return models.ScreenColumnPin(
            column_id=column.column_id,
            script_id=script.script_id,
            version=script.version,
            source_hash=script.source_hash,
            title=column.title or script.name,
            kind=script.kind,
            language="pine" if pine_version else "python",
            tf=column.tf.value,
            plot=column.plot,
            alertcondition=column.alertcondition,
            inputs={**script.defaults, **column.inputs},
        )

    def _check_universe(
        self, principal: identity.Principal, universe: models.ScreenUniverse
    ) -> None:
        """Checks that a universe exists for the caller.

        Args:
            principal: Caller.
            universe: Universe.

        Raises:
            errors.NotFoundError: For an unknown watchlist or preset, or a
                venue that is not enabled.
        """
        if universe.kind == "watchlist":
            self.watchlists.get(principal, str(universe.watchlist_id))
        elif universe.kind == "preset":
            known = {row.preset_id for row in self.presets().presets}
            if universe.preset_id not in known:
                raise errors.NotFoundError(
                    f"unknown preset {universe.preset_id}"
                )
        elif universe.venue not in self.market_data.registry.venues:
            raise errors.NotFoundError(f"venue {universe.venue} is not enabled")

    def submit(
        self, principal: identity.Principal, request: models.ScreenInput
    ) -> models.ScreenJob:
        """Checks a screen, pins its columns and starts it.

        Args:
            principal: Author.
            request: The screen.

        Returns:
            The pending job; poll it for progress and rows.

        Raises:
            errors.ConflictError: If four screens are already running.
        """
        scripts_service.require_write(principal)
        models.check_screen(request)
        pins = [
            self._pin(principal, index, column)
            for index, column in enumerate(request.columns)
        ]
        self._check_universe(principal, request.universe)
        if len(self._tasks) >= MAX_RUNNING:
            raise errors.ConflictError(
                "four screens are already running; wait or cancel one"
            )
        job = models.ScreenJob(
            job_id=(self._new_id or new_job_id)(),
            status="pending",
            created_at_ms=self.market_data.now_ms(),
            request=request,
            columns=pins,
        )
        with self.engine.begin() as connection:
            connection.execute(
                JOBS.insert().values(
                    tenant_id=principal.tenant_id,
                    job_id=job.job_id,
                    kind=KIND,
                    body_json=job.model_dump_json(),
                )
            )
        self._start(principal, job, None)
        return job

    def _start(
        self,
        principal: identity.Principal,
        job: models.ScreenJob,
        retried: list[str] | None,
    ) -> None:
        """Starts a screen's background task.

        Args:
            principal: Owner.
            job: The stored job.
            retried: Instrument ids to evaluate again, or None for the
                whole universe.
        """
        snapshot = job.model_copy(deep=True)
        # Screens yield the venue rate limit to waiting chart loads; the
        # task inherits the background mark.
        with venue_http.background():
            task = asyncio.create_task(self._run(principal, snapshot, retried))
        self._tasks[job.job_id] = task
        task.add_done_callback(lambda _: self._tasks.pop(job.job_id, None))

    def get(
        self, principal: identity.Principal, job_id: str
    ) -> models.ScreenJob:
        """Reads one of the caller's screens.

        Args:
            principal: Caller.
            job_id: Job id.

        Returns:
            The job.

        Raises:
            errors.NotFoundError: If the caller has no such screen.
        """
        with self.engine.connect() as connection:
            body = connection.execute(
                sa.select(JOBS.c.body_json).where(
                    JOBS.c.tenant_id == principal.tenant_id,
                    JOBS.c.job_id == job_id,
                    JOBS.c.kind == KIND,
                )
            ).scalar_one_or_none()
        if body is None:
            raise errors.NotFoundError(f"unknown screen {job_id}")
        return models.ScreenJob.model_validate_json(body)

    def _replace(
        self,
        principal: identity.Principal,
        job: models.ScreenJob,
        previous: models.ScreenJob,
    ) -> bool:
        """Stores a job only if nothing changed it since it was read.

        Args:
            principal: Owner.
            job: New state.
            previous: State read before the change.

        Returns:
            True when stored; False when it changed meanwhile (cancelled).
        """
        with self.engine.begin() as connection:
            result = connection.execute(
                JOBS.update()
                .where(
                    JOBS.c.tenant_id == principal.tenant_id,
                    JOBS.c.job_id == job.job_id,
                    JOBS.c.body_json == previous.model_dump_json(),
                )
                .values(body_json=job.model_dump_json())
            )
            return result.rowcount == 1

    def cancel(
        self, principal: identity.Principal, job_id: str
    ) -> models.ScreenJob:
        """Cancels a screen, keeping what it found so far.

        Args:
            principal: Author.
            job_id: Job id.

        Returns:
            The cancelled, or already finished, job.
        """
        scripts_service.require_write(principal)
        task = self._tasks.pop(job_id, None)
        self.get(principal, job_id)
        if task is not None:
            task.cancel()
        while True:
            job = self.get(principal, job_id)
            if job.status not in {"pending", "running"}:
                return job
            previous = job.model_copy(deep=True)
            job.status = "cancelled"
            if self._replace(principal, job, previous):
                return job

    def retry(
        self, principal: identity.Principal, job_id: str
    ) -> models.ScreenJob:
        """Evaluates a finished screen's failed instruments again.

        The unavailable instruments, then those with errors, are taken off
        their lists and evaluated again; rows that pass are appended.

        Args:
            principal: Author.
            job_id: Job id.

        Returns:
            The running job, or the job unchanged when nothing failed.

        Raises:
            errors.ConflictError: While it runs, when four screens run, or
                when it changed meanwhile.
        """
        scripts_service.require_write(principal)
        job = self.get(principal, job_id)
        if job.status in {"pending", "running"}:
            raise errors.ConflictError(f"screen {job_id} is still running")
        failed = [row.instrument_id for row in (*job.unavailable, *job.errors)]
        if not failed:
            return job
        if len(self._tasks) >= MAX_RUNNING:
            raise errors.ConflictError(
                "four screens are already running; wait or cancel one"
            )
        previous = job.model_copy(deep=True)
        job.unavailable = []
        job.errors = []
        job.scanned -= len(failed)
        job.status = "running"
        job.error = None
        if not self._replace(principal, job, previous):
            raise errors.ConflictError(
                f"screen {job_id} changed meanwhile; reload it"
            )
        self._start(principal, job, failed)
        return job

    async def _listed(
        self, ids: Sequence[str]
    ) -> list[tuple[str, instruments.Instrument | None]]:
        """Looks listed instrument ids up.

        Args:
            ids: Instrument ids in order.

        Returns:
            Each id with its instrument, or None when it is unknown.
        """
        found: list[tuple[str, instruments.Instrument | None]] = []
        for instrument_id in ids:
            try:
                row = await self.market_data.registry.get(
                    instruments.InstrumentId.parse(instrument_id)
                )
            except (errors.JosephError, ValueError):
                found.append((instrument_id, None))
                continue
            found.append((instrument_id, row))
        return found

    async def _universe(
        self, principal: identity.Principal, request: models.ScreenInput
    ) -> tuple[list[tuple[str, instruments.Instrument | None]], int]:
        """Selects a screen's instruments, in evaluation order.

        Args:
            principal: Owner of a watchlist universe.
            request: The screen.

        Returns:
            At most ``max_symbols`` instruments (None when unknown) and the
            universe's size.
        """
        universe = request.universe
        if universe.kind == "venue":
            rows = await self.universe.select(
                venue=universe.venue,
                market_type=universe.market_type,
                query=universe.query,
            )
            if request.order_by == "turnover":
                quotes, _ = await self.universe.quotes(rows, budget_s=30)

                def turnover(row: instruments.Instrument) -> decimal.Decimal:
                    """Reads a row's 24h turnover for ordering.

                    Args:
                        row: Instrument.

                    Returns:
                        Turnover, or -1 without a quote so it sorts last.
                    """
                    quote = quotes.get(str(row.instrument_id))
                    value = None if quote is None else quote.turnover_24h_quote
                    return decimal.Decimal(-1) if value is None else value

                rows = sorted(rows, key=turnover, reverse=True)
            selected = rows[: request.max_symbols]
            return [(str(row.instrument_id), row) for row in selected], len(
                rows
            )
        if universe.kind == "watchlist":
            listed = self.watchlists.get(
                principal, str(universe.watchlist_id)
            ).instrument_ids()
        else:
            known = {row.preset_id: row for row in presets()}
            listed = list(known[str(universe.preset_id)].instrument_ids)
        bounded = listed[: request.max_symbols]
        return await self._listed(bounded), len(listed)

    async def _run(
        self,
        principal: identity.Principal,
        job: models.ScreenJob,
        retried: list[str] | None,
    ) -> None:
        """Evaluates a screen's instruments in batches, storing each batch.

        Args:
            principal: Owner.
            job: The job as stored when it started.
            retried: Instrument ids to evaluate again, or None for the
                whole universe.
        """
        previous = job.model_copy(deep=True)
        try:
            if retried is None:
                items, job.universe_count = await self._universe(
                    principal, job.request
                )
                job.total = len(items)
                job.status = "running"
                if not self._replace(principal, job, previous):
                    return
            else:
                items = await self._listed(retried)
            for offset in range(0, len(items), BATCH):
                previous = job.model_copy(deep=True)
                group = items[offset : offset + BATCH]
                outcomes = await asyncio.gather(
                    *(
                        self._evaluate(principal, job, key, row)
                        for key, row in group
                    )
                )
                for outcome in outcomes:
                    _record(job, outcome)
                job.scanned += len(group)
                if not self._replace(principal, job, previous):
                    return
            previous = job.model_copy(deep=True)
            job.status = "complete"
            self._replace(principal, job, previous)
        except asyncio.CancelledError:
            raise
        except (errors.JosephError, ValueError, KeyError, TypeError) as exc:
            try:
                persisted = self.get(principal, job.job_id)
            except errors.NotFoundError:
                return
            if persisted.status not in {"cancelled", "complete"}:
                job.status = "failed"
                job.error = (
                    exc.message
                    if isinstance(exc, errors.JosephError)
                    else str(exc)
                )[:400]
                self._replace(principal, job, persisted)

    async def _evaluate(
        self,
        principal: identity.Principal,
        job: models.ScreenJob,
        instrument_id: str,
        row: instruments.Instrument | None,
    ) -> _Outcome:
        """Measures one instrument's columns and applies the filters.

        Missing data (no daily bars, no bars of a column, an instrument
        the service does not know) makes it unavailable; a script failure
        is its error.

        Args:
            principal: Owner.
            job: The job; its pins learn their scripts' plot names.
            instrument_id: Instrument id.
            row: The instrument, or None when it is unknown.

        Returns:
            The outcome.
        """
        if row is None:
            return _Outcome(
                instrument_id, "unavailable", message=UNKNOWN_INSTRUMENT
            )
        async with self._fetches:
            try:
                series = await self._columns(principal, job, row)
            except errors.JosephError as exc:
                state = "unavailable" if exc.code == "MISSING_DATA" else "error"
                return _Outcome(instrument_id, state, message=exc.message[:400])
        values = {
            column: series[column].latest() if column in series else None
            for column in (
                *models.FIXED_COLUMNS,
                *(pin.column_id for pin in job.columns),
            )
        }
        for rule in job.request.filters:
            if not measure.passes(
                rule.op,
                series.get(rule.column),
                rule.value,
                rule.value2,
                None if rule.against is None else series.get(rule.against),
                rule.within,
                rule.closed,
            ):
                return _Outcome(instrument_id, "excluded")
        return _Outcome(instrument_id, "row", values=values)

    async def _columns(
        self,
        principal: identity.Principal,
        job: models.ScreenJob,
        row: instruments.Instrument,
    ) -> dict[str, measure.Series]:
        """Measures every column of one instrument.

        Args:
            principal: Owner.
            job: The job.
            row: The instrument.

        Returns:
            Series by column id.

        Raises:
            errors.MissingDataError: Without daily bars or bars of a
                column, with the column title in the message.
            errors.JosephError: When a column's script fails, with the
                column title in the message.
        """
        key = str(row.instrument_id)
        daily = await self.market_data.get_batch(key, "1d", limit=DAILY_BARS)
        records = [scripts_service.bar_record(bar) for bar in daily.candles]
        if not records:
            raise errors.MissingDataError("no daily bars")
        series = measure.fixed_series(records)
        batches: dict[str, market_service.CandleBatchResult] = {}
        results: dict[str, script_models.ScriptResult] = {}
        decisions: dict[str, measure.Series] = {}
        for pin in job.columns:
            try:
                batch = batches.get(pin.tf)
                if batch is None:
                    batch = await self.market_data.get_batch(
                        key, pin.tf, limit=job.request.history_bars
                    )
                    batches[pin.tf] = batch
                group = json.dumps(
                    [pin.script_id, pin.version, pin.inputs, pin.tf],
                    sort_keys=True,
                )
                if pin.kind == "filter":
                    decision = decisions.get(group)
                    if decision is None:
                        decision = await self._decide(
                            principal, pin, row, batch
                        )
                        decisions[group] = decision
                    series[pin.column_id] = decision
                    continue
                result = results.get(group)
                if result is None:
                    result = await self._run_column(principal, pin, key, batch)
                    results[group] = result
                if not pin.plots and result.plots:
                    pin.plots = [plot.name for plot in result.plots]
                series[pin.column_id] = _column_series(pin, result, batch)
            except errors.JosephError as exc:
                raise errors.JosephError(
                    f"{pin.title}: {exc.message}", code=exc.code
                ) from None
        return series

    async def _decide(
        self,
        principal: identity.Principal,
        pin: models.ScreenColumnPin,
        row: instruments.Instrument,
        batch: market_service.CandleBatchResult,
    ) -> measure.Series:
        """Runs a Filter column as a scan does, on one instrument.

        The filter reads the instrument's snapshot (with the order book
        when it declares the ``order_book`` metric) and the closed bars of
        the column's timeframe.

        Args:
            principal: Owner.
            pin: The Filter column.
            row: The instrument.
            batch: Bars of the column's timeframe.

        Returns:
            1 when it matches, 0 when not, missing when the filter reports
            missing data.

        Raises:
            errors.ValidationFailedError: When the filter fails.
        """
        key = str(row.instrument_id)
        script = self.scripts.resolve(
            principal.tenant_id, pin.script_id, pin.version or None
        )
        script = dataclasses.replace(script, defaults=dict(pin.inputs))
        quote = await self.market_data.get_snapshot(key)
        now = self.market_data.now_ms()
        snapshot = quote.to_contract(now, 60000)
        snapshot["evaluated_at_ms"] = now
        if "order_book" in script.metrics:
            try:
                book = await self.market_data.get_order_book(key, BOOK_DEPTH)
                snapshot["order_book"] = book.to_contract()
            except errors.JosephError:
                snapshot["order_book"] = None
        record = {
            "instrument_id": key,
            "instrument": row.to_contract(),
            "snapshot": json.loads(json.dumps(snapshot)),
            "bars": [
                scripts_service.bar_record(bar)
                for bar in batch.candles
                if bar.is_final
            ],
        }
        output = await self.scripts.execute(
            principal.tenant_id,
            script,
            {
                "symbols": [record],
                "inputs": dict(pin.inputs),
                "timeframe": pin.tf,
            },
            cache=False,
        )
        found = [
            decision
            for decision in output.get("results", [])
            if decision.get("instrument_id") == key
        ]
        if not found or not isinstance(found[0].get("matched"), bool):
            raise errors.ValidationFailedError(
                "filter output does not match the requested universe"
            )
        decision = found[0]
        if decision.get("unavailable"):
            return measure.Series((None,), False)
        if decision.get("error"):
            raise errors.ValidationFailedError(str(decision["error"])[:400])
        return measure.Series((1.0 if decision["matched"] else 0.0,), False)

    async def _run_column(
        self,
        principal: identity.Principal,
        pin: models.ScreenColumnPin,
        instrument_id: str,
        batch: market_service.CandleBatchResult,
    ) -> script_models.ScriptResult:
        """Runs a column's script on an instrument's bars.

        Indicators and alert scripts read the forming bar too, and their
        alerts on it count; strategies and filters read closed bars.

        Args:
            principal: Owner.
            pin: The column.
            instrument_id: Instrument id.
            batch: Bars of the column's timeframe.

        Returns:
            The script's result.
        """
        provisional = pin.kind in {"indicator", "alert"}
        run = script_models.ScriptRun(
            version=pin.version or None,
            instrument_id=instrument_id,
            tf=timeframes.Timeframe(pin.tf),
            limit=max(2, len(batch.candles)),
            include_open=provisional,
            inputs=pin.inputs,
        )
        return await self.scripts.run(
            principal,
            pin.script_id,
            run,
            source=batch,
            provisional_alerts=provisional,
        )


def _record(job: models.ScreenJob, outcome: _Outcome) -> None:
    """Adds one instrument's outcome to its job.

    Args:
        job: Job, changed in place.
        outcome: The outcome.
    """
    if outcome.state == "row":
        job.rows.append(
            models.ScreenRow(
                instrument_id=outcome.instrument_id, values=outcome.values
            )
        )
    elif outcome.state == "excluded":
        job.excluded += 1
    else:
        failure = models.ScreenFailure(
            instrument_id=outcome.instrument_id, error=outcome.message
        )
        if outcome.state == "unavailable":
            job.unavailable.append(failure)
        else:
            job.errors.append(failure)


def _column_series(
    pin: models.ScreenColumnPin,
    result: script_models.ScriptResult,
    batch: market_service.CandleBatchResult,
) -> measure.Series:
    """Reads a column's value series from its script's result.

    An alertcondition column is 1 on bars where the condition fired; a
    plot column is the named plot, or the first one. (Filter columns are
    decisions; see ``Screens._decide``.)

    Args:
        pin: The column.
        result: Its script's result.
        batch: The bars it ran on.

    Returns:
        The column's series.

    Raises:
        errors.ValidationFailedError: When the plot is not in the result.
    """
    provisional = pin.kind in {"indicator", "alert"}
    starts = [
        bar.start_ms for bar in batch.candles if bar.is_final or provisional
    ]
    forming = (
        provisional and bool(batch.candles) and not batch.candles[-1].is_final
    )
    if pin.alertcondition is not None:
        events = [event.model_dump() for event in result.alerts]
        return measure.alert_series(starts, events, pin.alertcondition, forming)
    plots = result.plots
    if pin.plot is not None:
        plots = [plot for plot in result.plots if plot.name == pin.plot]
        if not plots:
            raise errors.ValidationFailedError(f"no plot named {pin.plot}")
    if not plots:
        raise errors.ValidationFailedError("the script plots nothing")
    points = [point.model_dump() for point in plots[0].points]
    return measure.plot_series(points, forming)
