# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

r"""Drives the Python side of the alert handover tests with the Rust service.

The Rust test ``crates/market-engine/tests/alert_handover.rs`` hands one
database back and forth between the services. This script runs the Python
Market alert adapters against it (SQLite or PostgreSQL, by SQLAlchemy URL)
and prints JSON:

* ``queue URL --signal N --hook URL``: creates the Python tables, stores
  tenant ``t1``'s subscriptions (Telegram, a local webhook, e-mail, LINE)
  and routes signal ``N`` into the outbox like ``AlertDispatcher``;
* ``deliver URL --now-ms MS --telegram URL``: runs one ``OutboxWorker``
  pass with UI, Telegram (at the mock URL) and webhook senders, the way a
  Python deployment with those credentials would;
* ``rows URL``: prints every outbox row, tenant ``t1``'s subscriptions as
  the alerts API lists them, and whether each stored alert job is exactly
  pydantic's JSON (the text its compare-and-swap updates match);
* ``job URL``: stores an alert job of tenant ``t1`` written by pydantic.

Nothing real is contacted: the Telegram base URL and webhook target are the
Rust test's local mock. Run it from the repository root, for example::

    uv run --project joseph-market-engine python \
        tools/market_alerts_handover.py rows sqlite:////tmp/handover.db
"""

from __future__ import annotations

import argparse
import asyncio
import json
import sys
from collections.abc import Mapping
from typing import Any

import httpx
import sqlalchemy as sa

from joseph.alerts.adapters import channels
from joseph.alerts.adapters import sql as alert_sql
from joseph.alerts.app import dispatcher
from joseph.alerts.app import subscriptions
from joseph.alerts.domain import model
from joseph.domain import clock
from joseph.domain import identity
from joseph.platform import db
from joseph.scripts import jobs
from joseph.scripts import models
from joseph.signals.adapters import sql as signal_sql
from joseph.signals.domain import signal as signal_domain

TENANT = "t1"
BOT_TOKEN = "000000:handover-fake-bot-token"  # noqa: S105 - fake test value
"""Fake Telegram token the Rust test configures too."""
WEBHOOK_SECRET = "handover-fake-webhook-secret"  # noqa: S105 - fake test value
"""Fake webhook secret the Rust test configures too."""
NOW_MS = 1_795_538_833_250
"""Routing time of queued signals."""
CHANNELS = frozenset({"UI", "TELEGRAM", "WEBHOOK", "EMAIL", "LINE"})
"""Channels the routed strategy allows."""


def _engine(url: str) -> sa.Engine:
    """Opens the database and creates the Python alert tables.

    Args:
        url: SQLAlchemy URL.

    Returns:
        Engine.
    """
    engine = db.create_engine(url)
    alert_sql.create_schema(engine)
    signal_sql.create_schema(engine)
    jobs.METADATA.create_all(engine)
    return engine


def _signal(number: int) -> signal_domain.Signal:
    """Builds entry signal ``number`` of tenant ``t1``.

    Args:
        number: Distinguishes signals.

    Returns:
        Signal.
    """
    key = f"handover|{TENANT}|{number}"
    return signal_domain.Signal.from_contract(
        {
            "signal_id": signal_domain.signal_id_for(key),
            "dedupe_key": key,
            "tenant_id": TENANT,
            "strategy_id": "builtin:ema-trend-long",
            "strategy_version_id": "builtin:ema-trend-long:vabc",
            "source_hash": "abc",
            "instrument_id": "mock:perp:BTCUSD",
            "direction": "LONG",
            "timeframe": "5m",
            "kind": "ENTRY_CONFIRMED",
            "severity": "ENTRY",
            "mode": "PAPER",
            "bar_start_ms": 1_795_538_400_000,
            "bar_close_ms": 1_795_538_700_000,
            "evaluated_at_ms": NOW_MS,
            "data_source": "LIVE",
            "entry_price": "94790.5",
            "stop_price": "94000",
            "target_price": "96000",
            "rr": "1.53",
            "message": f"handover {number} é",
            "condition": None,
        }
    )


def queue(url: str, number: int, hook: str) -> dict[str, Any]:
    """Stores the subscriptions and routes signal ``number``.

    Args:
        url: SQLAlchemy URL.
        number: Signal number.
        hook: Webhook target URL.

    Returns:
        The queued deliveries.
    """
    engine = _engine(url)
    repository = alert_sql.SqlSubscriptionRepository(engine)
    for sub_id, channel, target in (
        ("py-telegram", model.Channel.TELEGRAM, "12345"),
        ("py-hook", model.Channel.WEBHOOK, hook),
        ("py-mail", model.Channel.EMAIL, "trader@example.test"),
        ("py-line", model.Channel.LINE, "U" + "0" * 32),
    ):
        repository.upsert(
            model.Subscription(
                subscription_id=sub_id,
                tenant_id=TENANT,
                channel=channel,
                target=target,
            )
        )
    outbox = alert_sql.SqlOutbox(engine)
    route = dispatcher.AlertDispatcher(
        outbox,
        repository,
        clock.ManualClock(NOW_MS),
        strategy_channels=lambda _tenant, _version: CHANNELS,
    ).route(_signal(number))
    return {
        "deliveries": [
            {"delivery_id": d.delivery_id, "channel": d.channel.value}
            for d in route.deliveries
        ]
    }


async def deliver(url: str, now_ms: int, telegram: str) -> dict[str, Any]:
    """Runs one outbox pass with the UI, Telegram and webhook senders.

    Args:
        url: SQLAlchemy URL.
        now_ms: Worker clock.
        telegram: Telegram API base URL (the mock).

    Returns:
        The pass counts.
    """
    engine = _engine(url)

    async def sink(tenant_id: str, payload: Mapping[str, object]) -> None:
        """Accepts UI deliveries.

        Args:
            tenant_id: Tenant.
            payload: Signal.
        """
        del tenant_id, payload

    async with httpx.AsyncClient() as client:
        worker = dispatcher.OutboxWorker(
            alert_sql.SqlOutbox(engine),
            {
                model.Channel.UI: channels.UiSender(sink),
                model.Channel.TELEGRAM: channels.TelegramSender(
                    client, BOT_TOKEN, base_url=telegram
                ),
                model.Channel.WEBHOOK: channels.WebhookSender(
                    client, WEBHOOK_SECRET, allow_insecure_localhost=True
                ),
            },
            clock.ManualClock(now_ms),
        )
        stats = await worker.run_once()
    return {
        "delivered": stats.delivered,
        "retried": stats.retried,
        "dead": stats.dead,
    }


def rows(url: str) -> dict[str, Any]:
    """Reads the outbox, the subscriptions and the alert jobs.

    Args:
        url: SQLAlchemy URL.

    Returns:
        Outbox rows by delivery id, the subscription list and, per alert
        job, whether its stored text is pydantic's JSON.
    """
    engine = _engine(url)
    with engine.connect() as connection:
        outbox = {
            row["delivery_id"]: {
                "channel": row["channel"],
                "status": row["status"],
                "attempts": row["attempts"],
                "next_attempt_ms": row["next_attempt_ms"],
                "last_error": row["last_error"],
            }
            for row in connection.execute(sa.select(alert_sql.OUTBOX))
            .mappings()
            .all()
        }
        stored_jobs = {
            row["job_id"]: models.AlertJob.model_validate_json(
                row["body_json"]
            ).model_dump_json()
            == row["body_json"]
            for row in connection.execute(
                sa.select(jobs.JOBS).where(jobs.JOBS.c.kind == "alert")
            )
            .mappings()
            .all()
        }
    service = subscriptions.SubscriptionService(
        alert_sql.SqlSubscriptionRepository(engine), ["UI"]
    )
    listed = service.list(
        identity.Principal(tenant_id=TENANT, user_id="u", scopes=frozenset())
    )
    pushes = [
        row.subscription_id
        for row in alert_sql.SqlSubscriptionRepository(engine).list_for_tenant(
            TENANT
        )
        if row.web_push is not None
    ]
    return {
        "outbox": outbox,
        "subscriptions": listed["subscriptions"],
        "web_push_registered": pushes,
        "alert_jobs_exact": stored_jobs,
    }


def job(url: str) -> dict[str, Any]:
    """Stores an alert job of ``t1`` as Python writes it.

    Args:
        url: SQLAlchemy URL.

    Returns:
        The stored body.
    """
    engine = _engine(url)
    alert = models.AlertJob(
        script_id="builtin:channel",
        version=0,
        instrument_id="mock:perp:BTCUSD",
        tf="1m",  # type: ignore[arg-type]
        inputs={"lower": 0, "upper": 1e12, "condition": "inside", "x": 2.5},
        subscription_ids=["py-telegram"],
        enabled=False,
        history_bars=20,
        job_id="py-job-1",
        created_at_ms=NOW_MS,
        last_processed_ms=NOW_MS,
        source_hash="abc",
        title="Channel é",
    )
    with engine.begin() as connection:
        connection.execute(
            jobs.JOBS.insert().values(
                tenant_id=TENANT,
                job_id=alert.job_id,
                kind="alert",
                body_json=alert.model_dump_json(),
            )
        )
    return {"body": alert.model_dump_json()}


def main() -> int:
    """Runs one command and prints its JSON result.

    Returns:
        Process exit status.
    """
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["queue", "deliver", "rows", "job"])
    parser.add_argument("url")
    parser.add_argument("--signal", type=int, default=1)
    parser.add_argument("--hook", default="https://hooks.example.test/x")
    parser.add_argument("--now-ms", type=int, default=NOW_MS)
    parser.add_argument("--telegram", default="http://127.0.0.1:9")
    args = parser.parse_args()
    if args.command == "queue":
        result = queue(args.url, args.signal, args.hook)
    elif args.command == "deliver":
        result = asyncio.run(deliver(args.url, args.now_ms, args.telegram))
    elif args.command == "rows":
        result = rows(args.url)
    else:
        result = job(args.url)
    print(json.dumps(result, sort_keys=True))  # noqa: T201 - CLI script output
    return 0


if __name__ == "__main__":
    sys.exit(main())
