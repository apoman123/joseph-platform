# Copyright 2026 Joseph Platform contributors
# SPDX-License-Identifier: MIT

"""Writes and checks Execution databases through the Python adapters.

The Rust ``joseph-execution-engine`` crate stores its state in the tables of
the Python Execution service. This script drives the Python side of the
cross-language migration tests:

* ``write DB SNAPSHOT`` runs a fixed scenario through the Python service
  (HTTP API, OMS, kill switch, deployments, signal intake, a venue
  connection with a vault envelope, a pending SUBMIT and an unknown ACK) on
  a new SQLite database at ``DB`` and writes the snapshot of every table,
  read back through the Python repositories, to ``SNAPSHOT``;
* ``verify DB SNAPSHOT`` reads ``DB`` (written by Rust) through the Python
  repositories and exits nonzero unless its snapshot equals ``SNAPSHOT``
  (written by Rust from its own reads), every audit chain verifies and
  every credential envelope opens with the test vault key;
* ``dump SQL SNAPSHOT`` runs the scenario into a temporary database and
  writes its SQL dump to ``SQL`` and its snapshot to ``SNAPSHOT`` (the
  committed fixtures ``crates/execution-engine/tests/fixtures/
  python-execution.sql`` and ``python-execution.snapshot.json``);
* ``ddl`` prints the SQLite DDL SQLAlchemy would create from the
  repositories' table definitions, for review against the baseline
  migration (``adapters/persistence/migrations/sqlite/0001_baseline.sql``);
* ``migrate URL`` migrates the SQLite or PostgreSQL database at ``URL``
  with the Python service's versioned migrations and prints the outcome
  as JSON; a refused database exits nonzero with the service's message;
* ``vault-vectors OUT`` writes envelopes sealed by the Python vault with
  fixed data keys and nonces (and random ones) for
  ``crates/execution-engine/tests/fixtures/vault-vectors.json``;
* ``vault-open VECTORS`` opens envelopes sealed by Rust and exits nonzero
  unless every one opens to its expected fields.

Run it from the repository root, for example::

    uv run --project joseph-execution-engine python \
        tools/execution_store_compat.py write /tmp/py.db /tmp/py.json

The snapshot format is shared with ``tests/python_compat.rs``: lists are
sorted by id, decimals use the contract formatting, and the vault key is
``b"k" * 32`` (the Python test harness key).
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
from unittest import mock

import sqlalchemy as sa
from fastapi import testclient
from joseph_execution import bootstrap
from joseph_execution.adapters import vault as vault_lib
from joseph_execution.adapters.persistence import schema
from joseph_execution.adapters.persistence import schema_migrations
from joseph_execution.adapters.persistence import sql
from joseph_execution.audit import service as audit_service
from joseph_execution.domain import accounts
from joseph_execution.domain import decimals
from joseph_execution.domain import enums
from joseph_execution.testing import harness
from sqlalchemy.dialects import sqlite as sqlite_dialect

VAULT_KEY = b"k" * 32
"""Vault master key of the Python test harness."""

_TOKEN_A = harness.TOKEN_A
_TOKEN_B = harness.TOKEN_B
_MODES = (
    None,
    enums.OrderMode.PAPER,
    enums.OrderMode.SHADOW,
    enums.OrderMode.LIVE,
)


def _fmt(value: Any) -> str | None:
    """Formats an optional decimal like the contract.

    Args:
        value: Decimal or ``None``.

    Returns:
        Contract decimal string or ``None``.
    """
    return None if value is None else decimals.fmt(value)


def _headers(token: str = _TOKEN_A, key: str | None = None) -> dict[str, str]:
    """Returns request headers.

    Args:
        token: Bearer token.
        key: Idempotency key, if any.

    Returns:
        Headers.
    """
    return dict(harness.headers(token, key))


def _check(response: Any, *statuses: int) -> dict[str, Any]:
    """Asserts a response status and returns its JSON body.

    Args:
        response: HTTP response.
        statuses: Accepted status codes.

    Returns:
        JSON body.

    Raises:
        SystemExit: On an unexpected status.
    """
    if response.status_code not in statuses:
        raise SystemExit(f"unexpected {response.status_code}: {response.text}")
    body: dict[str, Any] = response.json()
    return body


def run_scenario(db_path: pathlib.Path) -> harness.Harness:
    """Runs the shared scenario on a new SQLite database.

    Args:
        db_path: Database file to create.

    Returns:
        The harness (its clock and container).
    """
    h = harness.build(database_url=f"sqlite:///{db_path}")
    btc, eth, sol = harness.BTC, harness.ETH, "mock:perp:SOLUSD"
    with testclient.TestClient(bootstrap.build_app(h.container)) as client:
        body = harness.intent_body()
        preview = _check(
            client.post("/v1/orders/preview", json=body, headers=_headers()),
            200,
        )
        _check(
            client.post(
                "/v1/orders/intents",
                json={
                    **preview["normalized"],
                    "preview_token": preview["preview_token"],
                },
                headers=_headers(key="k-market"),
            ),
            201,
        )
        h.clock.advance(1000)
        resting = _check(
            client.post(
                "/v1/orders/intents",
                json=harness.intent_body(
                    order_type="limit", limit_price="90000", time_in_force="GTC"
                ),
                headers=_headers(key="k-limit"),
            ),
            201,
        )["orders"][0]
        h.clock.advance(1000)
        _check(
            client.post(
                f"/v1/orders/{resting['order_id']}/amend",
                json={
                    "limit_price": "90500",
                    "expected_version": resting["version"],
                },
                headers=_headers(),
            ),
            200,
        )
        doomed = _check(
            client.post(
                "/v1/orders/intents",
                json=harness.intent_body(
                    order_type="limit", limit_price="89000", time_in_force="GTC"
                ),
                headers=_headers(key="k-cancel"),
            ),
            201,
        )["orders"][0]
        _check(
            client.post(
                f"/v1/orders/{doomed['order_id']}/cancel", headers=_headers()
            ),
            200,
        )
        h.clock.advance(1000)
        _check(
            client.post(
                "/v1/orders/intents",
                json=harness.intent_body(
                    bracket={
                        "stop_loss": {"trigger": "90000", "basis": "mark"},
                        "take_profit": [{"trigger": "99000", "fraction": "1"}],
                    }
                ),
                headers=_headers(key="k-bracket"),
            ),
            201,
        )
        h.clock.advance(1000)
        positions = _check(client.get("/v1/positions", headers=_headers()), 200)
        position_id = positions["positions"][0]["position_id"]
        _check(
            client.post(
                f"/v1/positions/{position_id}/close",
                json={"fraction": "0.5", "order_type": "market"},
                headers=_headers(key="k-close"),
            ),
            201,
        )
        for engage in (True, False):
            _check(
                client.post(
                    "/v1/risk/kill-switch",
                    json={
                        "scope": "ACCOUNT",
                        "target_id": harness.PAPER_A,
                        "engage": engage,
                        "cancel_open_orders": False,
                        "flatten_positions": False,
                        "reason": "compat drill",
                    },
                    headers=_headers(),
                ),
                200,
            )
        _check(
            client.put(
                "/v1/risk/limits",
                json={
                    "account_id": harness.PAPER_A,
                    "limits": {"max_open_positions": "7"},
                },
                headers=_headers(),
            ),
            200,
        )
        deployment = _check(
            client.post(
                "/v1/deployments",
                json={
                    "strategy_version_id": "compat-trend:v1",
                    "account_id": harness.PAPER_A,
                    "mode": "PAPER",
                    "limits": {
                        "max_notional": "5000",
                        "max_open_positions": 3,
                        "max_daily_loss": "500",
                        "allowed_instruments": [btc],
                        "max_leverage": "2",
                    },
                    "sizing": {"model": "FIXED_QTY", "fixed_qty": "0.002"},
                },
                headers=_headers(),
            ),
            201,
        )
        h.clock.advance(1000)
        _check(
            client.post(
                "/internal/v1/signals",
                json={
                    "signal_id": "sig-compat-1",
                    "tenant_id": "tenant-a",
                    "strategy_version_id": "compat-trend:v1",
                    "instrument_id": btc,
                    "direction": "LONG",
                    "kind": "ENTRY_CONFIRMED",
                    "mode": "PAPER",
                    "bar_close_ms": h.clock.now_ms() - 500,
                    "entry_price": None,
                    "stop_price": "94000",
                    "target_price": "97000",
                },
                headers={"X-Joseph-Service-Token": harness.SERVICE_TOKEN},
            ),
            202,
        )
        auto = _check(
            client.post(
                "/v1/deployments",
                json={
                    **_deployment_body(harness.PAPER_A, btc),
                    "mode": "AUTO_LIVE",
                },
                headers=_headers(),
            ),
            201,
        )
        _check(
            client.post(
                f"/v1/deployments/{auto['deployment_id']}/live-consent",
                json={"step_up_code": h.totp(), "acknowledge_risk": True},
                headers=_headers(),
            ),
            403,
        )
        _check(
            client.post(
                f"/v1/deployments/{deployment['deployment_id']}/disable",
                headers=_headers(),
            ),
            200,
        )
        venue = _check(
            client.post(
                "/v1/accounts/connect/start",
                json={
                    "venue": "binance",
                    "label": "Compat binance",
                    "credentials": {
                        "api_key": "ak-compat-0001",
                        "api_secret": "sk-compat-0002",
                    },
                    "withdrawal_permission_disabled": True,
                },
                headers=_headers(),
            ),
            201,
        )
        _check(
            client.post(
                f"/v1/accounts/{venue['account_id']}/verify", headers=_headers()
            ),
            200,
        )
        _check(
            client.post(
                "/v1/orders/intents",
                json=harness.intent_body(
                    account_id=harness.PAPER_B, side="sell"
                ),
                headers=_headers(_TOKEN_B, "k-b-short"),
            ),
            201,
        )
        with h.container.uow_factory() as uow:
            account = uow.accounts.get(venue["account_id"])
            if account is None:
                raise RuntimeError("the venue account was not stored")
            uow.live_arming.put(
                accounts.LiveArming.grant(
                    account, "user:user-a", h.clock.now_ms(), 3_600_000
                )
            )
        h.clock.advance(1000)
        oms = h.container.services.oms
        original = oms.settings
        oms.settings = dataclasses.replace(original, inline_dispatch=False)
        _check(
            client.post(
                "/v1/orders/intents",
                json=harness.intent_body(
                    instrument_id=eth, quantity_base="0.10"
                ),
                headers=_headers(key="k-pending"),
            ),
            201,
        )
        oms.settings = original
        h.container.paper.faults.drop_ack_next = 1
        _check(
            client.post(
                "/v1/orders/intents",
                json=harness.intent_body(
                    instrument_id=sol, quantity_base="1.0"
                ),
                headers=_headers(key="k-unknown"),
            ),
            201,
        )
    return h


def _deployment_body(account_id: str, instrument_id: str) -> dict[str, Any]:
    """Returns a deployment request body.

    Args:
        account_id: Account.
        instrument_id: Allowed instrument.

    Returns:
        Body without ``mode``.
    """
    return {
        "strategy_version_id": "compat-auto:v2",
        "account_id": account_id,
        "limits": {
            "max_notional": "1000",
            "max_open_positions": 1,
            "max_daily_loss": "100",
            "allowed_instruments": [instrument_id],
            "max_leverage": "1",
        },
        "sizing": {"model": "RISK_PCT", "risk_pct": "1"},
    }


def snapshot(
    uow_factory: sql.SqlUnitOfWorkFactory, engine: sa.Engine
) -> dict[str, Any]:
    """Reads every table through the Python repositories.

    Args:
        uow_factory: Unit of work factory over the database.
        engine: Engine for the id listings the ports do not offer.

    Returns:
        The snapshot (JSON-compatible).
    """
    vault = vault_lib.AesGcmVault(VAULT_KEY)
    with engine.connect() as conn:
        intent_ids = sorted(
            r[0]
            for r in conn.execute(sa.select(schema.order_intents.c.intent_id))
        )
    with uow_factory() as uow:
        tenants = sorted(
            {
                a.tenant_id
                for t in _all_tenants(engine)
                for a in uow.accounts.list_for_tenant(t)
            }
        )
        all_accounts = sorted(
            (a for t in tenants for a in uow.accounts.list_for_tenant(t)),
            key=lambda a: a.account_id,
        )
        out: dict[str, Any] = {
            "accounts": [
                {
                    "account_id": a.account_id,
                    "tenant_id": a.tenant_id,
                    "venue": a.venue,
                    "label": a.label,
                    "status": a.status.value,
                    "modes": [m.value for m in a.modes],
                    "currency": a.currency,
                    "created_at_ms": a.created_at_ms,
                    "starting_equity": _fmt(a.starting_equity),
                    "is_paper": a.is_paper,
                    "credential_id": a.credential_id,
                    "withdrawal_disabled": a.withdrawal_disabled,
                }
                for a in all_accounts
            ],
            "credentials": {},
            "intents": [],
            "orders": [],
            "fills": [],
            "positions": [],
            "reservations": {},
            "realized": {},
            "audit": {},
            "kill_switches": {},
            "risk_limits": {},
            "deployments": {},
            "live_arming": {},
        }
        for a in all_accounts:
            if a.credential_id is not None:
                envelope = uow.credentials.get(a.credential_id)
                out["credentials"][a.credential_id] = (
                    None if envelope is None else vault.open(envelope)
                )
            out["reservations"][a.account_id] = {
                ("ALL" if m is None else m.value): _fmt(
                    uow.reservations.active_total(a.account_id, m)
                )
                for m in _MODES
            }
            out["realized"][a.account_id] = _fmt(
                uow.fills.realized_since(a.account_id, 0)
            )
            limits = uow.risk_limits.get(a.tenant_id, a.account_id)
            out["risk_limits"][f"{a.tenant_id}|{a.account_id}"] = limits
            arming = uow.live_arming.get(a.tenant_id, a.account_id)
            out["live_arming"][f"{a.tenant_id}|{a.account_id}"] = (
                None if arming is None else arming.to_contract()
            )
        for intent_id in intent_ids:
            stored = uow.intents.get(intent_id)
            if stored is None:
                raise RuntimeError(f"intent {intent_id} was not stored")
            out["intents"].append(
                {
                    "intent": stored.intent.to_contract(),
                    "decision": stored.decision.to_contract(),
                    "body_hash": stored.body_hash,
                    "deployment_id": stored.intent.deployment_id,
                }
            )
        for o in sorted(
            uow.orders.list(limit=1_000_000), key=lambda o: o.order_id
        ):
            out["orders"].append(
                {
                    "order_id": o.order_id,
                    "intent_id": o.intent_id,
                    "tenant_id": o.tenant_id,
                    "account_id": o.account_id,
                    "instrument_id": o.instrument_id,
                    "client_order_id": o.client_order_id,
                    "exchange_order_id": o.exchange_order_id,
                    "parent_order_id": o.parent_order_id,
                    "mode": o.mode.value,
                    "role": o.role.value,
                    "side": o.side.value,
                    "order_type": o.order_type.value,
                    "time_in_force": o.time_in_force.value,
                    "quantity_base": _fmt(o.quantity_base),
                    "filled_base": _fmt(o.filled_base),
                    "avg_fill_price": _fmt(o.avg_fill_price),
                    "limit_price": _fmt(o.limit_price),
                    "trigger_price": _fmt(o.trigger_price),
                    "trigger_basis": None
                    if o.trigger_basis is None
                    else o.trigger_basis.value,
                    "reduce_only": o.reduce_only,
                    "state": o.state.value,
                    "state_reason": o.state_reason,
                    "strategy_version_id": o.strategy_version_id,
                    "signal_id": o.signal_id,
                    "created_at_ms": o.created_at_ms,
                    "updated_at_ms": o.updated_at_ms,
                    "version": o.version,
                    "submit_attempts": o.submit_attempts,
                    "manual_intervention": o.manual_intervention,
                    "fill_ids": sorted(o.fill_ids),
                    "reservation": _fmt(
                        uow.reservations.active_for_order(o.order_id)
                    ),
                    "outbox": [
                        {
                            "outbox_id": i.outbox_id,
                            "event_key": i.event_key,
                            "kind": i.kind,
                            "status": i.status,
                            "attempts": i.attempts,
                            "next_attempt_ms": i.next_attempt_ms,
                            "last_error": i.last_error,
                        }
                        for i in uow.outbox.for_aggregate(o.order_id)
                    ],
                }
            )
        fills = [f for t in tenants for f in uow.fills.list(t, limit=1_000_000)]
        for f in sorted(fills, key=lambda f: f.fill_id):
            out["fills"].append(
                {
                    "fill_id": f.fill_id,
                    "order_id": f.order_id,
                    "account_id": f.account_id,
                    "instrument_id": f.instrument_id,
                    "exchange_fill_id": f.exchange_fill_id,
                    "side": f.side.value,
                    "price": _fmt(f.price),
                    "quantity_base": _fmt(f.quantity_base),
                    "fee": _fmt(f.fee),
                    "fee_asset": f.fee_asset,
                    "liquidity": f.liquidity,
                    "ts_ms": f.ts_ms,
                    "mode": f.mode.value,
                    "realized_pnl": _fmt(f.realized_pnl),
                }
            )
        for p in sorted(
            uow.positions.list(include_flat=True), key=lambda p: p.position_id
        ):
            out["positions"].append(
                {
                    "position_id": p.position_id,
                    "tenant_id": p.tenant_id,
                    "account_id": p.account_id,
                    "instrument_id": p.instrument_id,
                    "mode": p.mode.value,
                    "signed_qty": _fmt(p.signed_qty),
                    "entry_price": _fmt(p.entry_price),
                    "realized_pnl": _fmt(p.realized_pnl),
                    "fees_paid": _fmt(p.fees_paid),
                    "leverage": _fmt(p.leverage),
                    "updated_at_ms": p.updated_at_ms,
                    "unknown": p.unknown,
                }
            )
        for tenant in tenants:
            chain = uow.audit.chain(tenant)
            out["audit"][tenant] = {
                "chain": [e.to_contract() for e in chain],
                "valid": audit_service.AuditLog.verify(uow, tenant),
            }
            out["kill_switches"][tenant] = sorted(
                (s.to_contract() for s in uow.kill_switches.list(tenant)),
                key=lambda s: (s["scope"], s["target_id"] or ""),
            )
            out["deployments"][tenant] = [
                d.to_contract() for d in uow.deployments.list(tenant)
            ]
        out["simulator"] = {
            mode.value: _simulator_state(uow, mode)
            for mode in (enums.OrderMode.PAPER, enums.OrderMode.SHADOW)
        }
    return out


def _simulator_state(uow: Any, mode: enums.OrderMode) -> dict[str, Any]:
    """Reads the simulator state of one mode.

    Args:
        uow: Active unit of work.
        mode: PAPER or SHADOW.

    Returns:
        Order facts by ``account|client order id``, the fill ledger and the
        sorted venue order ids.
    """
    return {
        "orders": {
            f"{account}|{client}": {
                "accepted_ms": record.accepted_ms,
                "triggered": record.triggered,
            }
            for (account, client), record in sorted(
                uow.simulator.orders(mode).items()
            )
        },
        "ledger": [
            {
                "account_id": f.account_id,
                "exchange_fill_id": f.exchange_fill_id,
                "realized_pnl": _fmt(f.realized_pnl),
                "settlement": None
                if f.settlement is None
                else {
                    "amount": _fmt(f.settlement.amount),
                    "settles_at_ms": f.settlement.settles_at_ms,
                },
            }
            for f in uow.simulator.ledger(mode)
        ],
        "exchange_order_ids": sorted(uow.simulator.exchange_order_ids(mode)),
    }


def _all_tenants(engine: sa.Engine) -> list[str]:
    """Lists the tenants that own accounts.

    Args:
        engine: Engine.

    Returns:
        Sorted tenant ids.
    """
    with engine.connect() as conn:
        return sorted(
            {r[0] for r in conn.execute(sa.select(schema.accounts.c.tenant_id))}
        )


def _open(db_path: pathlib.Path) -> tuple[sql.SqlUnitOfWorkFactory, sa.Engine]:
    """Opens a database with the Python adapters (creating missing tables).

    Args:
        db_path: SQLite file.

    Returns:
        Unit of work factory and engine.
    """
    engine = sql.create_engine(f"sqlite:///{db_path}")
    return sql.SqlUnitOfWorkFactory(engine), engine


def _canonical(value: Any) -> Any:
    """Round-trips a value through JSON.

    Args:
        value: JSON-compatible value.

    Returns:
        The decoded copy.
    """
    return json.loads(json.dumps(value, sort_keys=True))


def _diff(left: Any, right: Any, path: str = "$") -> list[str]:
    """Lists the paths where two JSON values differ.

    Args:
        left: Expected.
        right: Actual.
        path: Path of the values.

    Returns:
        Differences (at most a few per branch).
    """
    if isinstance(left, Mapping) and isinstance(right, Mapping):
        out: list[str] = []
        for key in sorted(set(left) | set(right)):
            out += _diff(left.get(key), right.get(key), f"{path}.{key}")
        return out
    if (
        isinstance(left, list)
        and isinstance(right, list)
        and len(left) == len(right)
    ):
        out = []
        for index, (a, b) in enumerate(zip(left, right, strict=True)):
            out += _diff(a, b, f"{path}[{index}]")
        return out
    return [] if left == right else [f"{path}: {left!r} != {right!r}"]


def _write(db: str, out: str) -> None:
    """Runs the scenario into ``db`` and writes its snapshot to ``out``.

    Args:
        db: Database path.
        out: Snapshot path.
    """
    path = pathlib.Path(db)
    if path.exists():
        path.unlink()
    h = run_scenario(path)
    data = snapshot(h.container.uow_factory, h.container.uow_factory._engine)
    pathlib.Path(out).write_text(
        json.dumps(_canonical(data), indent=1, sort_keys=True) + "\n",
        encoding="utf-8",
    )


def _dump(sql_out: str, snapshot_out: str) -> None:
    """Runs the scenario in a temporary database and dumps it.

    Args:
        sql_out: Path of the SQL dump.
        snapshot_out: Path of the snapshot.
    """
    with tempfile.TemporaryDirectory() as tmp:
        db = pathlib.Path(tmp) / "python.db"
        _write(str(db), snapshot_out)
        conn = sqlite3.connect(db)
        try:
            lines = list(conn.iterdump())
        finally:
            conn.close()
    pathlib.Path(sql_out).write_text("\n".join(lines) + "\n", encoding="utf-8")


def _verify(db: str, expected: str) -> int:
    """Checks the snapshot of ``db`` against ``expected``.

    Args:
        db: Database path (written by Rust).
        expected: Snapshot path (written by Rust).

    Returns:
        Process exit code.
    """
    factory, engine = _open(pathlib.Path(db))
    actual = _canonical(snapshot(factory, engine))
    wanted = json.loads(pathlib.Path(expected).read_text(encoding="utf-8"))
    problems = _diff(wanted, actual)
    for tenant, chain in actual["audit"].items():
        if not chain["valid"]:
            problems.append(f"audit chain of {tenant} does not verify")
    for line in problems[:50]:
        print(line)  # noqa: T201 - CLI script output
    return 1 if problems else 0


def _migrate(url: str) -> int:
    """Migrates a database with the Python migrator and prints the outcome.

    Args:
        url: SQLite or PostgreSQL URL (``postgres://`` is accepted).

    Returns:
        0 when migrated, 1 when the database was refused.
    """
    for prefix in ("postgres://", "postgresql://"):
        if url.startswith(prefix):
            url = "postgresql+psycopg://" + url.removeprefix(prefix)
    engine = sa.create_engine(url, poolclass=sa.pool.NullPool)
    try:
        outcome = sql.migrate(engine)
    except schema_migrations.SchemaMigrationError as err:
        sys.stderr.write(f"{err}\n")
        return 1
    finally:
        engine.dispose()
    sys.stdout.write(json.dumps(dataclasses.asdict(outcome)) + "\n")
    return 0


def _ddl() -> None:
    """Prints the SQLite DDL of the Python schema."""
    dialect = sqlite_dialect.dialect()
    for table in schema.METADATA.sorted_tables:
        create = sa.schema.CreateTable(table).compile(dialect=dialect)
        sys.stdout.write(f"{str(create).strip()};\n")
        for index in sorted(table.indexes, key=lambda i: i.name or ""):
            create = sa.schema.CreateIndex(index).compile(dialect=dialect)
            sys.stdout.write(f"{str(create).strip()};\n")


_FIXED_INPUTS = (
    (bytes(range(32)), bytes(range(100, 112)), bytes(range(200, 212))),
    (b"\xff" * 32, b"\x00" * 12, b"\x01" * 12),
)
"""(data key, payload nonce, wrap nonce) of the deterministic vectors."""

_SECRETS: tuple[dict[str, str], ...] = (
    {"api_key": "ak-test-0001", "api_secret": "sk-test-0002"},
    {"account": "DU1234567"},
    {"agent_private_key": "0xabc", "label": 'é "quoted" \\ ünïcode 🙂'},
)


def _vault_vectors(out: str) -> None:
    """Writes Python-sealed envelopes (fixed and random inputs).

    Args:
        out: Output path.
    """
    vault = vault_lib.AesGcmVault(VAULT_KEY)
    vectors: list[dict[str, Any]] = []
    for index, (data_key, nonce, wrap_nonce) in enumerate(_FIXED_INPUTS):
        secret = _SECRETS[index]
        with (
            mock.patch.object(
                vault_lib.aead.AESGCM, "generate_key", return_value=data_key
            ),
            mock.patch.object(
                vault_lib.os, "urandom", side_effect=[nonce, wrap_nonce]
            ),
        ):
            envelope = vault.seal(secret)
        vectors.append(
            {
                "fields": secret,
                "data_key": data_key.hex(),
                "nonce": nonce.hex(),
                "wrap_nonce": wrap_nonce.hex(),
                "envelope": dict(envelope),
            }
        )
    for secret in _SECRETS:
        vectors.append({"fields": secret, "envelope": dict(vault.seal(secret))})
    other = vault_lib.AesGcmVault(VAULT_KEY, key_id="rotated-2")
    vectors.append(
        {"fields": _SECRETS[0], "envelope": dict(other.seal(_SECRETS[0]))}
    )
    pathlib.Path(out).write_text(
        json.dumps(
            {"master_key_hex": VAULT_KEY.hex(), "vectors": vectors},
            indent=1,
            ensure_ascii=False,
        )
        + "\n",
        encoding="utf-8",
    )


def _vault_open(path: str) -> int:
    """Opens Rust-sealed envelopes with the Python vault.

    Args:
        path: JSON file ``{"vectors": [{"fields", "envelope"}]}``.

    Returns:
        Process exit code.
    """
    vault = vault_lib.AesGcmVault(VAULT_KEY)
    data = json.loads(pathlib.Path(path).read_text(encoding="utf-8"))
    failures = 0
    for vector in data["vectors"]:
        if vault.open(vector["envelope"]) != vector["fields"]:
            failures += 1
            print(f"envelope did not open to its fields: {vector['fields']}")  # noqa: T201 - CLI script output
    return 1 if failures else 0


def main(argv: list[str]) -> int:  # noqa: PLR0911 - one return per command
    """Runs a command.

    Args:
        argv: Command-line arguments.

    Returns:
        Process exit code.
    """
    if len(argv) == 3 and argv[0] == "write":
        _write(argv[1], argv[2])
        return 0
    if len(argv) == 3 and argv[0] == "verify":
        return _verify(argv[1], argv[2])
    if len(argv) == 3 and argv[0] == "dump":
        _dump(argv[1], argv[2])
        return 0
    if len(argv) == 2 and argv[0] == "migrate":
        return _migrate(argv[1])
    if argv == ["ddl"]:
        _ddl()
        return 0
    if len(argv) == 2 and argv[0] == "vault-vectors":
        _vault_vectors(argv[1])
        return 0
    if len(argv) == 2 and argv[0] == "vault-open":
        return _vault_open(argv[1])
    print(__doc__)  # noqa: T201 - CLI script output
    return 2


if __name__ == "__main__":
    sqlite3.enable_callback_tracebacks(True)
    sys.exit(main(sys.argv[1:]))
