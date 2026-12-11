# Copyright 2026 Joseph Platform contributors
# SPDX-License-Identifier: MIT

"""Writes and checks market databases through the Python Market adapters.

The Rust ``joseph-market-store`` crate shares tables with the Python Market
service. This script drives the Python side of the compatibility tests:

* ``write PATH`` creates a SQLite database at ``PATH`` with the Python
  adapters and stores the shared dataset;
* ``verify PATH`` reads a database (written by Rust) with the Python
  adapters and exits nonzero unless it holds exactly the shared dataset;
* ``dump PATH`` writes the dataset with Python into a temporary database and
  saves its SQL dump at ``PATH``;
* ``migrate URL`` migrates the SQLite or PostgreSQL database at ``URL`` with
  the Python service's versioned migrations and prints the outcome as JSON;
  a refused database exits nonzero with the service's message.

Run it from the repository root, for example::

    uv run --project joseph-market-engine python tools/market_store_compat.py \
        dump crates/market-store/fixtures/python-market.sql

The dataset lives in ``crates/market-store/fixtures/compat-dataset.json``;
signal bodies come from the contract fixture ``signal.fixture.json``. Its
``scripts`` rows are tenant script versions (``python_script_versions``),
the head ones also visible (``python_script_heads``). Its
``workspace_sets`` are Terminal workspace sets (``terminal_workspace_sets``),
each saved once per entry of ``saves``.
"""

from __future__ import annotations

import dataclasses
import json
import pathlib
import sqlite3
import sys
import tempfile
from collections.abc import Mapping
from typing import Any

import sqlalchemy as sa

from joseph.alerts.adapters import sql as alert_sql
from joseph.alerts.domain import model
from joseph.domain import decimals
from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import quality
from joseph.domain import timeframes
from joseph.market_data.adapters import bar_archive_sql
from joseph.platform import db
from joseph.platform import schema_migrations
from joseph.scripts import models as script_models
from joseph.scripts import repository as script_repository
from joseph.signals.adapters import sql as signal_sql
from joseph.signals.app import ports as signal_ports
from joseph.signals.domain import signal as signal_domain
from joseph.workspaces import sql as workspace_sql

_ROOT = pathlib.Path(__file__).resolve().parents[1]
_DATASET = _ROOT / "crates/market-store/fixtures/compat-dataset.json"
_SIGNALS = (
    _ROOT / "joseph-terminal/packages/contracts/fixtures/signal.fixture.json"
)
_MINUTE_MS = 60_000


def _dataset() -> dict[str, Any]:
    """Loads the shared dataset.

    Returns:
        The parsed dataset JSON.
    """
    return dict(json.loads(_DATASET.read_text()))


def _signal_bodies(dataset: Mapping[str, Any]) -> list[dict[str, Any]]:
    """Returns the contract signal bodies the dataset selects.

    Each body is round-tripped through the Python signal model, so it is the
    exact contract the Python repository stores (decimals such as ``rr``
    lose trailing zeros).

    Args:
        dataset: Shared dataset.

    Returns:
        Signal contract objects in dataset order.
    """
    valid = json.loads(_SIGNALS.read_text())["valid"]
    return [
        signal_domain.Signal.from_contract(dict(valid[index])).to_contract()
        for index in dataset["signal_indexes"]
    ]


def _optional(value: str | None) -> Any:
    """Parses an optional decimal string.

    Args:
        value: Decimal text or ``None``.

    Returns:
        Decimal or ``None``.
    """
    return None if value is None else decimals.to_decimal(value)


def _bars(dataset: Mapping[str, Any]) -> list[market.Candle]:
    """Builds the dataset's sparse bars as final one-minute candles.

    Args:
        dataset: Shared dataset.

    Returns:
        Candles in dataset order.
    """
    sparse = dataset["sparse"]
    instrument = instruments.InstrumentId.parse(sparse["instrument_id"])
    rows = []
    for bar in sparse["bars"]:
        method = bar["taker_buy_method"]
        rows.append(
            market.Candle(
                instrument_id=instrument,
                timeframe=timeframes.Timeframe.M1,
                start_ms=bar["start_ms"],
                end_ms=bar["start_ms"] + _MINUTE_MS,
                open=decimals.to_decimal(bar["open"]),
                high=decimals.to_decimal(bar["high"]),
                low=decimals.to_decimal(bar["low"]),
                close=decimals.to_decimal(bar["close"]),
                base_volume=decimals.to_decimal(bar["base_volume"]),
                is_final=True,
                source=bar["source"],
                feed_state=quality.FeedState.LIVE,
                received_at_ms=bar["received_at_ms"],
                quote_turnover=_optional(bar["quote_turnover"]),
                trade_count=bar["trade_count"],
                event_ts_ms=bar["event_ts_ms"],
                taker_buy_base_volume=_optional(bar["taker_buy_base_volume"]),
                taker_buy_method=(
                    None if method is None else market.BuyVolumeMethod(method)
                ),
            )
        )
    return rows


def _deliveries(dataset: Mapping[str, Any]) -> list[model.DeliveryRecord]:
    """Builds the dataset's outbox records.

    Args:
        dataset: Shared dataset.

    Returns:
        Delivery records in dataset order.
    """
    valid = json.loads(_SIGNALS.read_text())["valid"]
    return [
        model.DeliveryRecord(
            delivery_id=row["delivery_id"],
            idempotency_key=row["idempotency_key"],
            tenant_id=row["tenant_id"],
            channel=model.Channel(row["channel"]),
            target=row["target"],
            payload=dict(valid[row["signal_index"]]),
            created_at_ms=row["created_at_ms"],
            status=model.DeliveryStatus(row["status"]),
            attempts=row["attempts"],
            next_attempt_ms=row["next_attempt_ms"],
            last_error=row["last_error"],
            delivered_at_ms=row["delivered_at_ms"],
        )
        for row in dataset["outbox"]
    ]


def _engine(path: pathlib.Path) -> sa.Engine:
    """Opens a SQLite database the way the Python service does.

    Args:
        path: Database file.

    Returns:
        Engine with the platform tables.
    """
    return db.create_engine(f"sqlite:///{path.resolve()}")


def write(path: pathlib.Path) -> None:
    """Creates the Python schema at ``path`` and stores the dataset.

    Args:
        path: New database file.

    Raises:
        SystemExit: If a row is rejected as a duplicate.
    """
    dataset = _dataset()
    engine = _engine(path)
    archive = bar_archive_sql.SqlBarArchive(engine)
    alert_sql.create_schema(engine)
    signal_sql.create_schema(engine)
    sparse = dataset["sparse"]
    archive.put(
        instruments.InstrumentId.parse(sparse["instrument_id"]),
        sparse["provider"],
        _bars(dataset),
        [tuple(span) for span in sparse["coverage"]],
    )
    outbox = alert_sql.SqlOutbox(engine)
    for record in _deliveries(dataset):
        if not outbox.enqueue(record):
            sys.exit(f"duplicate delivery {record.delivery_id}")
    signals = signal_sql.SqlSignalRepository(engine)
    for body in _signal_bodies(dataset):
        if not signals.add(signal_domain.Signal.from_contract(body)):
            sys.exit(f"duplicate signal {body['signal_id']}")
    script_repository.ScriptRepository(engine)
    with engine.begin() as connection:
        for row in dataset["scripts"]:
            version = script_models.ScriptVersion.model_validate(row["body"])
            key = {
                "tenant_id": row["tenant_id"],
                "script_id": version.script_id,
                "version": version.version,
            }
            connection.execute(
                script_repository.VERSIONS.insert().values(
                    **key, body_json=version.model_dump_json()
                )
            )
            if row["head"]:
                connection.execute(
                    script_repository.HEADS.insert().values(**key)
                )
    workspaces = workspace_sql.SqlWorkspaceSetRepository(engine)
    for row in dataset["workspace_sets"]:
        for body in row["saves"]:
            workspaces.save(
                row["tenant_id"],
                row["user_id"],
                json.dumps(body, ensure_ascii=False, separators=(",", ":")),
                row["updated_at_ms"],
            )
    engine.dispose()


def _verify_scripts(engine: sa.Engine, dataset: Mapping[str, Any]) -> list[str]:
    """Reads the tenant script versions with the Python repository.

    Args:
        engine: Database.
        dataset: Shared dataset.

    Returns:
        Every difference found.
    """
    scripts = script_repository.ScriptRepository(engine)
    problems: list[str] = []
    heads: dict[tuple[str, str], int] = {}
    for row in dataset["scripts"]:
        version = script_models.ScriptVersion.model_validate(row["body"])
        tenant = row["tenant_id"]
        label = f"script {tenant}/{version.script_id} v{version.version}"
        problems += _expect(
            label,
            scripts.get(tenant, version.script_id, version.version),
            version,
        )
        if row["head"]:
            heads[(tenant, version.script_id)] = version.version
            problems += _expect(
                f"{label} head", scripts.get(tenant, version.script_id), version
            )
    try:
        scripts.get("tenant-01", "old-lib")
        problems.append("archived script old-lib has a head")
    except errors.NotFoundError:
        pass
    problems += _expect(
        "visible scripts",
        [(item.script_id, item.version) for item in scripts.list("tenant-01")],
        sorted(
            (script_id, number)
            for (tenant, script_id), number in heads.items()
            if tenant == "tenant-01"
        ),
    )
    problems += _expect(
        "version history",
        [
            item.version
            for item in scripts.list("tenant-01", script_id="close-plot")
        ],
        [2, 1],
    )
    return problems


def _verify_workspaces(
    engine: sa.Engine, dataset: Mapping[str, Any]
) -> list[str]:
    """Reads the Terminal workspace sets with the Python repository.

    Args:
        engine: Database.
        dataset: Shared dataset.

    Returns:
        Every difference found.
    """
    workspaces = workspace_sql.SqlWorkspaceSetRepository(engine)
    problems: list[str] = []
    for row in dataset["workspace_sets"]:
        label = f"workspace set {row['tenant_id']}/{row['user_id']}"
        stored = workspaces.load(row["tenant_id"], row["user_id"])
        actual: tuple[int, Any, int] | None = None
        if stored is not None:
            body = json.loads(stored.body)
            actual = (stored.revision, body, stored.updated_at_ms)
        expected = (len(row["saves"]), row["saves"][-1], row["updated_at_ms"])
        problems += _expect(label, actual, expected)
    problems += _expect(
        "workspace set of a user without one",
        workspaces.load("tenant-01", "user-02"),
        None,
    )
    return problems


def _expect(label: str, actual: object, expected: object) -> list[str]:
    """Compares two values.

    Args:
        label: What is compared.
        actual: Value read.
        expected: Value expected.

    Returns:
        A one-item list describing a mismatch, else an empty list.
    """
    if actual == expected:
        return []
    return [f"{label}: expected {expected!r}, got {actual!r}"]


def verify(path: pathlib.Path) -> None:
    """Reads ``path`` with the Python adapters and checks the dataset.

    Args:
        path: Database file written by the Rust store.

    Raises:
        SystemExit: On any mismatch, listing every difference.
    """
    dataset = _dataset()
    engine = _engine(path)
    archive = bar_archive_sql.SqlBarArchive(engine)
    alert_sql.create_schema(engine)
    signal_sql.create_schema(engine)
    problems: list[str] = []
    sparse = dataset["sparse"]
    instrument = instruments.InstrumentId.parse(sparse["instrument_id"])
    expected_bars = _bars(dataset)
    first = expected_bars[0].start_ms
    last = expected_bars[-1].end_ms
    stored = archive.minutes(instrument, sparse["provider"], first, last)
    problems += _expect("sparse bar count", len(stored), len(expected_bars))
    for got, want in zip(stored, expected_bars, strict=False):
        # A recorded bar without taker volume reads back without its method.
        expected = want
        if want.taker_buy_base_volume is None:
            expected = dataclasses.replace(want, taker_buy_method=None)
        problems += _expect(f"sparse bar {want.start_ms}", got, expected)
    spans = [tuple(span) for span in sparse["coverage"]]
    problems += _expect(
        "sparse coverage",
        archive.coverage(instrument, sparse["provider"], 0, 2**62),
        spans,
    )
    outbox = alert_sql.SqlOutbox(engine)
    for record in _deliveries(dataset):
        problems += _expect(
            f"delivery {record.delivery_id}",
            outbox.get(record.delivery_id),
            record,
        )
    signals = signal_sql.SqlSignalRepository(engine)
    bodies = _signal_bodies(dataset)
    for body in bodies:
        got = signals.get(body["tenant_id"], body["signal_id"])
        problems += _expect(
            f"signal {body['signal_id']}",
            None if got is None else got.to_contract(),
            body,
        )
    listed = signals.query("tenant-01", signal_ports.SignalFilter(limit=10))
    problems += _expect(
        "signal order",
        [item.signal_id for item in listed],
        [
            body["signal_id"]
            for body in sorted(
                bodies, key=lambda b: (-b["bar_close_ms"], b["signal_id"])
            )
        ],
    )
    problems += _verify_scripts(engine, dataset)
    problems += _verify_workspaces(engine, dataset)
    engine.dispose()
    if problems:
        sys.exit("\n".join(problems))


def dump(path: pathlib.Path) -> None:
    """Writes the dataset with Python and saves the database's SQL dump.

    Args:
        path: Output ``.sql`` file.
    """
    with tempfile.TemporaryDirectory() as tmp:
        database = pathlib.Path(tmp) / "python-market.db"
        write(database)
        connection = sqlite3.connect(database)
        try:
            text = "\n".join(connection.iterdump()) + "\n"
        finally:
            connection.close()
    path.write_text(text)


def migrate(url: str) -> None:
    """Migrates a database with the Python migrator and prints the outcome.

    Args:
        url: SQLite or PostgreSQL URL (``postgres://`` is accepted).

    Raises:
        SystemExit: With the service's message when it refuses the
            database.
    """
    for prefix in ("postgres://", "postgresql://"):
        if url.startswith(prefix):
            url = "postgresql+psycopg://" + url.removeprefix(prefix)
    engine = sa.create_engine(url, poolclass=sa.pool.NullPool)
    try:
        outcome = db.migrate(engine)
    except schema_migrations.SchemaMigrationError as err:
        sys.exit(str(err))
    finally:
        engine.dispose()
    sys.stdout.write(json.dumps(dataclasses.asdict(outcome)) + "\n")


def main(argv: list[str]) -> None:
    """Runs one command.

    Args:
        argv: ``[command, path]``.

    Raises:
        SystemExit: On bad usage or a failed check.
    """
    commands = {"write": write, "verify": verify, "dump": dump}
    if len(argv) == 2 and argv[0] == "migrate":
        migrate(argv[1])
        return
    if len(argv) != 2 or argv[0] not in commands:
        sys.exit(
            "usage: market_store_compat.py {write|verify|dump} PATH | "
            "migrate URL"
        )
    commands[argv[0]](pathlib.Path(argv[1]))


if __name__ == "__main__":
    main(sys.argv[1:])
