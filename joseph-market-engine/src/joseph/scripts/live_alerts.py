# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Live alert evaluation: alert jobs on the forming bar of the live stream.

Jobs whose frequency is only once, once per bar or every time are
evaluated on live prices; once-per-bar-close jobs stay with the closed-bar
pass of ``jobs.ScriptJobs``. The engine reads the enabled, active live jobs
from the database (on start, every ``refresh_s`` and right after a local
save or delete), so it reloads them after a restart and follows edits made
through the other Market service. It holds one market subscription per
series (instrument and timeframe) with live jobs and releases it when the
last job of the series goes away.

Cost control:

* Price alerts compare decimals on every update of their series: a few
  microseconds per job and update (docs/scripting/ALERTS.md, "Live
  evaluation and its cost").
* Script alerts never run per update. Updates only mark their series
  dirty; a series runs its scripts at most once per ``script_interval_s``
  on the newest candle (updates in between coalesce), jobs that pin the
  same script, version, inputs and history share one run, and at most
  ``concurrency`` script runs execute at a time across all series. The
  script service's own bounds (worker slots, run time limit, result cache)
  still apply to each run.

Firing state that must survive a restart (state, last fire, bar of the last
fire) is stored on the job; crossing memory starts fresh, so a crossing
needs one update after a restart to know which side the price is on.
"""

from __future__ import annotations

import asyncio
import contextlib
import dataclasses
import decimal
import logging
from collections.abc import AsyncIterator
from collections.abc import Sequence
from typing import Protocol

from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import timeframes
from joseph.market_data.app import feed_router
from joseph.market_data.domain import codec
from joseph.platform import streaming
from joseph.scripts import alert_triggers
from joseph.scripts import catalog
from joseph.scripts import models
from joseph.scripts import study_alerts

_LOG = logging.getLogger(__name__)

PRICE_STRATEGY_ID = "price-alert"
"""Signal ``strategy_id`` of quick price alerts."""


class Feed(Protocol):
    """Live candle updates of one series."""

    def stream(
        self, instrument_id: str, tf: str
    ) -> AsyncIterator[market.Candle]:
        """Yields the series' candle updates until cancelled.

        Args:
            instrument_id: Canonical instrument id.
            tf: Timeframe token.

        Returns:
            Candle updates, the forming bar and each bar as it closes.
        """
        ...


class HubFeed:
    """Feed of the Market stream hub: the candles WebSocket clients get.

    Attributes:
        router: Feed router that starts and stops venue sessions.
        hub: Stream hub the router's sessions publish to.
    """

    def __init__(
        self, router: feed_router.FeedRouter, hub: streaming.StreamHub
    ) -> None:
        """Connects the feed to the router and hub.

        Args:
            router: Feed router of the application.
            hub: Stream hub of the application.
        """
        self.router = router
        self.hub = hub

    async def stream(
        self, instrument_id: str, tf: str
    ) -> AsyncIterator[market.Candle]:
        """Yields one series' candle updates, holding its feed session.

        Args:
            instrument_id: Canonical instrument id.
            tf: Timeframe token.

        Yields:
            Candle updates in arrival order; updates dropped while the
            consumer was behind are skipped.
        """
        instrument = instruments.InstrumentId.parse(instrument_id)
        timeframe = timeframes.parse(tf)
        await self.router.acquire(instrument, timeframe)
        subscription = self.hub.open(None)
        try:
            await self.hub.add_channels(
                subscription,
                [streaming.candle_channel(instrument_id, timeframe.value)],
            )
            while True:
                envelope = await subscription.queue.get()
                if subscription.overflowed and subscription.queue.empty():
                    subscription.overflowed = False
                yield codec.candle_from_contract(envelope.payload)
        finally:
            await self.hub.close(subscription)
            await self.router.release(instrument, timeframe)


@dataclasses.dataclass(frozen=True, slots=True)
class Fire:
    """One trigger that fires, before it becomes a signal.

    Attributes:
        bar: Bar the trigger is on.
        name: Condition name (script event name or price operator).
        message: Script event message; empty for price alerts.
        severity: Notification priority.
        key: Signal dedupe key.
        source_hash: Source identity recorded on the signal.
        data_source: Feed state of the evaluated bars.
    """

    bar: alert_triggers.Bar
    name: str
    message: str
    severity: str
    key: str
    source_hash: str
    data_source: str


@dataclasses.dataclass(frozen=True, slots=True)
class LiveRun:
    """A script alert job's run on the live edge.

    Attributes:
        result: Script output.
        bars: Evaluated bars by start, closed and forming.
        data_source: Feed state of the fetched candles.
    """

    result: models.ScriptResult
    bars: dict[int, alert_triggers.Bar]
    data_source: str


class Host(Protocol):
    """What the live engine needs from the alert job service."""

    def now_ms(self) -> int:
        """Returns the service clock.

        Returns:
            UTC epoch milliseconds.
        """
        ...

    def live_jobs(self) -> list[tuple[str, models.AlertJob]]:
        """Lists enabled, active jobs with a live frequency.

        Returns:
            ``(tenant_id, job)`` pairs.
        """
        ...

    async def fire(
        self, tenant_id: str, job: models.AlertJob, fires: Sequence[Fire]
    ) -> models.AlertJob | None:
        """Records and routes fires and stores the job's firing state.

        Args:
            tenant_id: Job owner.
            job: The job as the engine evaluated it.
            fires: Triggers that fire, in order.

        Returns:
            The stored job after the fire, or None when it was edited or
            deleted meanwhile.
        """
        ...

    async def expire(self, tenant_id: str, job: models.AlertJob) -> None:
        """Marks a job Expired.

        Args:
            tenant_id: Job owner.
            job: The job as the engine evaluated it.
        """
        ...

    async def report(
        self, tenant_id: str, job: models.AlertJob, error: str | None
    ) -> None:
        """Stores a job's visible error (None clears it).

        Args:
            tenant_id: Job owner.
            job: The job as the engine evaluated it.
            error: Error text, or None.
        """
        ...

    async def live_run(
        self, tenant_id: str, job: models.AlertJob, candle: market.Candle
    ) -> LiveRun:
        """Runs a script job on its newest bars, the forming one included.

        Args:
            tenant_id: Job owner.
            job: Script alert job.
            candle: Newest candle of the job's series.

        Returns:
            The run.
        """
        ...


def fingerprint(job: models.AlertJob) -> str:
    """Identifies a job's configuration as saved.

    Saving a job stores a new save time (``last_processed_ms``), so a saved
    job always gets a new fingerprint and fresh live memory.

    Args:
        job: Stored job.

    Returns:
        Text that changes whenever the job is saved.
    """
    fields = {*models.AlertJobInput.model_fields, "job_id", "last_processed_ms"}
    return job.model_dump_json(include=fields)


def bar_of(candle: market.Candle) -> alert_triggers.Bar:
    """Converts a candle to the bar an alert evaluates.

    Args:
        candle: Closed or forming candle.

    Returns:
        The bar.
    """
    return alert_triggers.Bar(
        start_ms=candle.start_ms,
        end_ms=candle.end_ms,
        open=candle.open,
        high=candle.high,
        low=candle.low,
        close=candle.close,
        volume=candle.base_volume,
        is_final=candle.is_final,
    )


@dataclasses.dataclass
class _Job:
    """A live job with its memory between updates.

    Attributes:
        tenant_id: Owner.
        job: The job as last stored.
        fingerprint: Configuration identity (see ``fingerprint``).
        watch: Crossing memory of a price alert.
        floor_ms: Script alerts: start of the newest bar of the previous
            run, so an event on a bar that closed between runs still counts.
    """

    tenant_id: str
    job: models.AlertJob
    fingerprint: str
    watch: alert_triggers.PriceWatch = dataclasses.field(
        default_factory=alert_triggers.PriceWatch
    )
    floor_ms: int | None = None


@dataclasses.dataclass
class _Series:
    """One subscribed series and its jobs.

    Attributes:
        instrument_id: Canonical instrument id.
        tf: Timeframe token.
        jobs: Live jobs of the series.
        latest: Newest candle received.
        dirty: Whether script jobs have an update to evaluate.
        task: Subscription task.
        scripts: Script evaluation task, while one runs.
        last_run: Event loop time of the last script round.
        error: Last feed error reported to the series' jobs.
    """

    instrument_id: str
    tf: str
    jobs: list[_Job] = dataclasses.field(default_factory=list)
    latest: market.Candle | None = None
    dirty: bool = False
    task: asyncio.Task[None] | None = None
    scripts: asyncio.Task[None] | None = None
    last_run: float = -1e18
    error: str | None = None


class LiveAlerts:
    """Evaluates live alert jobs on their series' candle updates.

    Attributes:
        host: Alert job service.
        feed: Live candle source.
        script_interval_s: Shortest time between two script rounds of one
            series.
        refresh_s: Time between job reloads from the database.
        retry_s: Wait before resubscribing a failed series.
        stats: Counters for cost measurements: ``updates``, ``price_checks``,
            ``script_rounds``, ``script_runs``, ``script_checks`` and
            ``fires``.
    """

    def __init__(
        self,
        host: Host,
        feed: Feed,
        *,
        script_interval_s: float = 1.0,
        concurrency: int = 2,
        refresh_s: float = 5.0,
        retry_s: float = 30.0,
    ) -> None:
        """Creates a stopped engine.

        Args:
            host: Alert job service.
            feed: Live candle source.
            script_interval_s: Shortest time between two script rounds of
                one series.
            concurrency: Script runs that may execute at once.
            refresh_s: Time between job reloads from the database.
            retry_s: Wait before resubscribing a failed series.
        """
        self.host = host
        self.feed = feed
        self.script_interval_s = script_interval_s
        self.refresh_s = refresh_s
        self.retry_s = retry_s
        self.stats = dict.fromkeys(
            (
                "updates",
                "price_checks",
                "script_rounds",
                "script_runs",
                "script_checks",
                "fires",
            ),
            0,
        )
        self._runs = asyncio.Semaphore(max(1, concurrency))
        self._series: dict[tuple[str, str], _Series] = {}
        self._wake = asyncio.Event()
        self._task: asyncio.Task[None] | None = None

    def series(self) -> list[tuple[str, str]]:
        """Lists the subscribed series.

        Returns:
            ``(instrument_id, tf)`` pairs, sorted.
        """
        return sorted(self._series)

    def wake(self) -> None:
        """Reloads the jobs soon, after a local save or delete."""
        self._wake.set()

    def start(self) -> None:
        """Starts the reload loop (idempotent)."""
        if self._task is None:
            self._task = asyncio.create_task(self._loop())

    async def stop(self) -> None:
        """Stops the reload loop and every subscription."""
        tasks = [] if self._task is None else [self._task]
        self._task = None
        for series in self._series.values():
            tasks.extend(task for task in (series.task, series.scripts) if task)
        self._series.clear()
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)

    async def _loop(self) -> None:
        """Reloads the jobs every ``refresh_s`` or when woken."""
        while True:
            try:
                await self.refresh()
            except Exception:  # noqa: BLE001 - The loop must outlive a failed reload; the next one retries.
                _LOG.exception("live alert reload failed")
            self._wake.clear()
            with contextlib.suppress(TimeoutError):
                await asyncio.wait_for(self._wake.wait(), self.refresh_s)

    async def refresh(self) -> None:
        """Reloads the live jobs and opens or closes series subscriptions."""
        known: dict[tuple[str, str], _Job] = {}
        for series in self._series.values():
            for live in series.jobs:
                known[live.tenant_id, live.job.job_id] = live
        wanted: dict[tuple[str, str], list[_Job]] = {}
        for tenant_id, job in self.host.live_jobs():
            identity = fingerprint(job)
            current = known.get((tenant_id, job.job_id))
            if current is None or current.fingerprint != identity:
                current = _Job(tenant_id, job, identity)
            else:
                current.job = job
            key = (job.instrument_id, job.tf.value)
            wanted.setdefault(key, []).append(current)
        for key in list(self._series):
            if key not in wanted:
                series = self._series.pop(key)
                for task in (series.task, series.scripts):
                    if task is not None:
                        task.cancel()
        for key, jobs in wanted.items():
            found = self._series.get(key)
            if found is None:
                found = _Series(*key)
                self._series[key] = found
                found.task = asyncio.create_task(self._pump(found))
            found.jobs = jobs

    async def _pump(self, series: _Series) -> None:
        """Feeds one series' updates to its jobs, resubscribing on failure.

        Args:
            series: Subscribed series.
        """
        while True:
            try:
                async for candle in self.feed.stream(
                    series.instrument_id, series.tf
                ):
                    if series.error is not None:
                        await self._report(series, None)
                    await self.on_candle(series, candle)
            except errors.JosephError as exc:
                await self._report(series, exc.message[:400])
            except Exception as exc:  # noqa: BLE001 - A failed feed must not stop the series; it is retried.
                _LOG.warning(
                    "live alert feed %s %s failed: %s",
                    series.instrument_id,
                    series.tf,
                    exc,
                )
            await asyncio.sleep(self.retry_s)

    async def _report(self, series: _Series, error: str | None) -> None:
        """Stores a feed error on (or clears it from) the series' jobs.

        Args:
            series: Series whose feed failed or recovered.
            error: Error text, or None after recovery.
        """
        series.error = error
        for job in list(series.jobs):
            await self._set_error(job, error)

    async def _set_error(self, job: _Job, error: str | None) -> None:
        """Stores a job's visible error when it changed.

        Args:
            job: Live job.
            error: Error text, or None to clear it.
        """
        if job.job.last_error != error:
            await self.host.report(job.tenant_id, job.job, error)
            job.job = job.job.model_copy(update={"last_error": error})

    async def on_candle(self, series: _Series, candle: market.Candle) -> None:
        """Evaluates price jobs on an update and schedules script jobs.

        Args:
            series: Series of the update.
            candle: The update.
        """
        self.stats["updates"] += 1
        series.latest = candle
        bar = bar_of(candle)
        now = self.host.now_ms()
        for job in list(series.jobs):
            if job.job.state != "active":
                continue
            if alert_triggers.expired(job.job.expires_ms, now):
                await self.host.expire(job.tenant_id, job.job)
                job.job = job.job.model_copy(update={"state": "expired"})
                continue
            if job.job.condition == "price":
                fire = self._price(job, bar, now, candle.feed_state.value)
                if fire is not None:
                    await self._commit(series, job, [fire])
            else:
                series.dirty = True
        if series.dirty and (series.scripts is None or series.scripts.done()):
            series.scripts = asyncio.create_task(self._script_rounds(series))

    def _price(
        self,
        job: _Job,
        bar: alert_triggers.Bar,
        now: int,
        data_source: str,
    ) -> Fire | None:
        """Evaluates a price alert on one update.

        Args:
            job: Price alert job.
            bar: Forming (or just closed) bar.
            now: Evaluation time.
            data_source: Feed state of the update.

        Returns:
            The fire, or None.
        """
        self.stats["price_checks"] += 1
        stored = job.job
        price = stored.price
        if price is None:
            return None
        total, divisor = alert_triggers.source_value(price.source, bar)
        level = decimal.Decimal(price.value) * divisor
        hit = job.watch.observe(price.operator, total, level)
        # A bar that closed before the job was saved (a stream replaying
        # history on connect) only tells the side the price is on.
        if not hit or bar.end_ms <= stored.last_processed_ms:
            return None
        if not alert_triggers.should_fire(
            stored.frequency,
            bar_start_ms=bar.start_ms,
            now_ms=now,
            fired_bar_ms=stored.fired_bar_ms,
            last_fired_ms=stored.last_fired_ms,
        ):
            return None
        base = f"price|{job.tenant_id}|{stored.job_id}"
        if stored.frequency == "only_once":
            key = f"{base}|once|{stored.last_processed_ms}"
        elif stored.frequency == "once_per_bar":
            key = f"{base}|bar|{stored.last_processed_ms}|{bar.start_ms}"
        else:
            key = f"{base}|tick|{now}"
        return Fire(
            bar=bar,
            name=price.operator,
            message="",
            severity="INFO",
            key=key,
            source_hash=stored.source_hash or "",
            data_source=data_source,
        )

    async def _script_rounds(self, series: _Series) -> None:
        """Runs the series' script jobs while updates keep arriving.

        Args:
            series: Series with pending updates.
        """
        loop = asyncio.get_running_loop()
        while series.dirty:
            wait = series.last_run + self.script_interval_s - loop.time()
            if wait > 0:
                await asyncio.sleep(wait)
            series.dirty = False
            series.last_run = loop.time()
            candle = series.latest
            if candle is None:
                return
            self.stats["script_rounds"] += 1
            groups: dict[str, list[_Job]] = {}
            for job in series.jobs:
                stored = job.job
                if stored.condition != "script" or stored.state != "active":
                    continue
                owner = (
                    ""
                    if catalog.is_catalog_id(stored.script_id or "")
                    else job.tenant_id
                )
                key = stored.model_dump_json(
                    include={"script_id", "version", "inputs", "history_bars"}
                )
                groups.setdefault(f"{owner}|{key}", []).append(job)
            for jobs in groups.values():
                await self._run_group(series, jobs, candle)

    async def _run_group(
        self, series: _Series, jobs: list[_Job], candle: market.Candle
    ) -> None:
        """Runs one shared script and judges each of its jobs' events.

        Args:
            series: Series of the jobs.
            jobs: Jobs pinning the same script, version, inputs and history.
            candle: Newest candle of the series.
        """
        first = jobs[0]
        try:
            async with self._runs:
                self.stats["script_runs"] += 1
                run = await self.host.live_run(
                    first.tenant_id, first.job, candle
                )
        except errors.JosephError as exc:
            for job in jobs:
                await self._set_error(job, exc.message[:400])
            return
        now = self.host.now_ms()
        for job in jobs:
            self.stats["script_checks"] += 1
            try:
                fires = self._script_fires(job, run, now)
            except errors.JosephError as exc:
                # A plot condition naming a plot the script lacks.
                await self._set_error(job, exc.message[:400])
                continue
            if fires:
                await self._commit(series, job, fires)
            else:
                await self._set_error(job, None)

    def _script_fires(self, job: _Job, run: LiveRun, now: int) -> list[Fire]:
        """Selects the events of a live run that fire for one job.

        Args:
            job: Script alert job.
            run: The job's run on the live edge.
            now: Evaluation time.

        Returns:
            Fires in event order.

        Raises:
            errors.ValidationFailedError: When the job's plot condition
                names a plot the script does not have.
        """
        if not run.bars:
            return []
        stored = job.job
        newest = max(run.bars)
        floor = newest if job.floor_ms is None else job.floor_ms
        job.floor_ms = newest
        pin = (
            f"0:{run.result.source_hash}"
            if catalog.is_catalog_id(stored.script_id or "")
            else str(stored.version)
        )
        fires = []
        for event in study_alerts.study_events(stored.study, run.result):
            bar = run.bars.get(event.time_ms)
            if (
                bar is None
                or event.time_ms < floor
                or bar.end_ms <= stored.last_processed_ms
            ):
                continue
            # A Pine alert() event's own frequency judges it.
            frequency = alert_triggers.effective_frequency(
                stored.frequency, event.freq
            )
            if (frequency == "once_per_bar_close" and not bar.is_final) or (
                frequency == "every_time" and event.time_ms != newest
            ):
                continue
            if not alert_triggers.should_fire(
                frequency,
                bar_start_ms=event.time_ms,
                now_ms=now,
                fired_bar_ms=stored.fired_bar_ms,
                last_fired_ms=stored.last_fired_ms,
            ):
                continue
            base = (
                f"python|{job.tenant_id}|{stored.job_id}|{pin}|{event.name}|"
                f"{event.time_ms}"
            )
            suffix = {
                "only_once": f"|once:{stored.last_processed_ms}",
                "once_per_bar": f"|bar:{stored.last_processed_ms}",
                "every_time": f"|tick:{now}",
            }.get(frequency, "")
            fires.append(
                Fire(
                    bar=bar,
                    name=event.name,
                    message=event.message,
                    severity=event.severity,
                    key=base + suffix,
                    source_hash=run.result.source_hash,
                    data_source=run.data_source,
                )
            )
            if stored.frequency == "only_once":
                break
        return fires

    async def _commit(
        self, series: _Series, job: _Job, fires: list[Fire]
    ) -> None:
        """Hands fires to the host and keeps the stored firing state.

        Args:
            series: Series of the job.
            job: Job that fired.
            fires: Its fires.
        """
        self.stats["fires"] += len(fires)
        stored = await self.host.fire(job.tenant_id, job.job, fires)
        if stored is None:
            # Edited or deleted meanwhile: forget it until the next reload.
            with contextlib.suppress(ValueError):
                series.jobs.remove(job)
            self.wake()
            return
        job.job = stored
