# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Persisted strategy backtest runs (``backtest_runs``).

Each row keeps one run that asked to persist (``ScriptRun.persist``): the
request shape, the resolved settings and inputs, the Summary and the
Strategy Report snapshot, all as contract JSON. Rows are immutable; the
list reads newest first. The Rust service
(``crates/market-store/src/backtest_runs.rs``) reads and writes the same
rows.
"""

from __future__ import annotations

import json
import secrets
from collections.abc import Callable
from typing import Any

import sqlalchemy as sa

from joseph.domain import errors
from joseph.domain import identity
from joseph.platform import db
from joseph.scripts import models

METADATA = sa.MetaData()

RUNS = sa.Table(
    "backtest_runs",
    METADATA,
    sa.Column("tenant_id", sa.String(128), primary_key=True),
    sa.Column("run_id", sa.String(32), primary_key=True),
    sa.Column("script_id", sa.String(128), nullable=False),
    sa.Column("version", sa.Integer, nullable=False),
    sa.Column("language", sa.String(16), nullable=False),
    sa.Column("instrument_id", sa.String(128), nullable=False),
    sa.Column("timeframe", sa.String(16), nullable=False),
    sa.Column("from_ms", sa.BigInteger, nullable=True),
    sa.Column("to_ms", sa.BigInteger, nullable=True),
    sa.Column("settings_json", sa.Text, nullable=False),
    sa.Column("inputs_json", sa.Text, nullable=False),
    sa.Column("summary_json", sa.Text, nullable=False),
    sa.Column("report_json", sa.Text, nullable=False),
    sa.Column("created_at_ms", sa.BigInteger, nullable=False),
)


def new_run_id() -> str:
    """Draws a new run id.

    Returns:
        ``run_`` and 16 random lowercase hexadecimal digits.
    """
    return f"run_{secrets.token_hex(8)}"


def _dumps(value: Any) -> str:
    """Serializes a stored column the way both services store it.

    Args:
        value: JSON-serializable value.

    Returns:
        Compact JSON text, non-ASCII characters kept.
    """
    return json.dumps(value, separators=(",", ":"), ensure_ascii=False)


def _tenant(
    principal: identity.Principal, run_id: str | None = None
) -> sa.ColumnElement[bool]:
    """Selects the tenant's rows, or one of them.

    Args:
        principal: Caller.
        run_id: One run, or None for all.

    Returns:
        SQL predicate.
    """
    clauses = [RUNS.c.tenant_id == principal.tenant_id]
    if run_id is not None:
        clauses.append(RUNS.c.run_id == run_id)
    return sa.and_(*clauses)


def _unknown(run_id: str) -> errors.NotFoundError:
    """Builds the error for a run the tenant does not have.

    Args:
        run_id: Requested id.

    Returns:
        A 404 ``NOT_FOUND`` error.
    """
    return errors.NotFoundError(f"unknown backtest run {run_id}")


def _item(row: sa.Row[tuple[Any, ...]]) -> models.BacktestRunItem:
    """Builds a history list item from a stored row.

    Args:
        row: One ``backtest_runs`` row.

    Returns:
        The list item with the parsed Summary.
    """
    return models.BacktestRunItem(
        run_id=row.run_id,
        script_id=row.script_id,
        version=row.version,
        language=row.language,
        instrument_id=row.instrument_id,
        timeframe=row.timeframe,
        from_ms=row.from_ms,
        to_ms=row.to_ms,
        created_at_ms=row.created_at_ms,
        summary=json.loads(row.summary_json),
    )


def _run(row: sa.Row[tuple[Any, ...]]) -> models.BacktestRun:
    """Builds the full run from a stored row.

    Args:
        row: One ``backtest_runs`` row.

    Returns:
        The run with its settings, inputs, Summary and report parsed.
    """
    return models.BacktestRun(
        run_id=row.run_id,
        script_id=row.script_id,
        version=row.version,
        language=row.language,
        instrument_id=row.instrument_id,
        timeframe=row.timeframe,
        from_ms=row.from_ms,
        to_ms=row.to_ms,
        created_at_ms=row.created_at_ms,
        settings=json.loads(row.settings_json),
        inputs=json.loads(row.inputs_json),
        summary=json.loads(row.summary_json),
        report=json.loads(row.report_json),
    )


class BacktestRuns:
    """Reads and changes the tenant's persisted backtest runs."""

    def __init__(
        self,
        engine: sa.Engine,
        now_ms: Callable[[], int],
        new_id: Callable[[], str] | None = None,
    ) -> None:
        """Connects the service and migrates the database if needed.

        Args:
            engine: Application SQL engine.
            now_ms: Service clock in UTC epoch milliseconds.
            new_id: Run id generator, or None for ``new_run_id``
                (looked up on each call, so a recorder can pin it).
        """
        self._engine = engine
        self._now_ms = now_ms
        self._new_id = new_id
        db.migrate(engine)

    def save(
        self,
        principal: identity.Principal,
        *,
        script_id: str,
        version: int,
        language: str,
        request: models.ScriptRun,
        summary: dict[str, float],
        report: dict[str, Any] | None,
    ) -> str:
        """Keeps one finished strategy run.

        Args:
            principal: Tenant the run belongs to.
            script_id: Id of the script that was run.
            version: Script version, 0 for catalog scripts.
            language: Language the script ran in.
            request: The run request whose settings and inputs are kept.
            summary: The run's Summary — the report's headline numbers.
            report: The Strategy Report snapshot of the run.

        Returns:
            The new run id.
        """
        settings: dict[str, Any] = {
            "limit": request.limit,
            "initial_equity": request.initial_equity,
            "commission_bps": request.commission_bps,
            "slippage_bps": request.slippage_bps,
        }
        if request.strategy_properties is not None:
            settings["strategy_properties"] = request.strategy_properties
        run_id = (self._new_id or new_run_id)()
        with self._engine.begin() as connection:
            connection.execute(
                RUNS.insert().values(
                    tenant_id=principal.tenant_id,
                    run_id=run_id,
                    script_id=script_id,
                    version=version,
                    language=language,
                    instrument_id=request.instrument_id,
                    timeframe=request.tf.value,
                    from_ms=request.from_ms,
                    to_ms=request.to_ms,
                    settings_json=_dumps(settings),
                    inputs_json=_dumps(request.inputs),
                    summary_json=_dumps(summary),
                    report_json=_dumps(report if report is not None else {}),
                    created_at_ms=self._now_ms(),
                )
            )
        return run_id

    def list_runs(
        self, principal: identity.Principal
    ) -> models.BacktestRunList:
        """Lists the tenant's persisted runs.

        Args:
            principal: Caller.

        Returns:
            Runs, newest first (ties by id).
        """
        with self._engine.connect() as connection:
            rows = connection.execute(
                sa.select(RUNS)
                .where(_tenant(principal))
                .order_by(sa.desc(RUNS.c.created_at_ms), sa.desc(RUNS.c.run_id))
            )
        return models.BacktestRunList(runs=[_item(row) for row in rows])

    def get(
        self, principal: identity.Principal, run_id: str
    ) -> models.BacktestRun:
        """Reads one of the tenant's runs.

        Args:
            principal: Caller.
            run_id: Run id.

        Returns:
            The run.

        Raises:
            errors.NotFoundError: If the tenant has no such run.
        """
        with self._engine.connect() as connection:
            row = connection.execute(
                sa.select(RUNS).where(_tenant(principal, run_id))
            ).first()
        if row is None:
            raise _unknown(run_id)
        return _run(row)

    def delete(self, principal: identity.Principal, run_id: str) -> None:
        """Deletes a run.

        Args:
            principal: Caller.
            run_id: Run id.

        Raises:
            errors.NotFoundError: If the tenant has no such run.
        """
        with self._engine.begin() as connection:
            deleted = connection.execute(
                RUNS.delete().where(_tenant(principal, run_id))
            ).rowcount
        if deleted != 1:
            raise _unknown(run_id)
