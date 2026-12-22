# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for composition-root helpers: senders, logging, plugins."""

from __future__ import annotations

import dataclasses
import logging

import httpx
import pytest
from fastapi import testclient

from joseph import bootstrap
from joseph.alerts.domain import model as alert_model
from joseph.domain import clock as clock_lib
from joseph.platform import config
from joseph.platform import redaction
from joseph.platform import streaming


async def test_every_configured_channel_gets_a_sender() -> None:
    """Configured credentials enable their channel; others stay absent."""
    settings = config.Settings(
        telegram_bot_token="tg-token-1",
        line_channel_token="line-token-1",
        webhook_secret="hook-secret-1",
        smtp_host="smtp.example",
        smtp_from="alerts@example.com",
        service_token="svc-token-1",
    )
    hub = streaming.StreamHub(clock_lib.ManualClock(0))
    async with httpx.AsyncClient() as client:
        senders = bootstrap._senders(settings, hub, client)
    assert set(senders) == {
        alert_model.Channel.UI,
        alert_model.Channel.TELEGRAM,
        alert_model.Channel.LINE,
        alert_model.Channel.WEBHOOK,
        alert_model.Channel.EMAIL,
        alert_model.Channel.EXECUTION,
    }
    async with httpx.AsyncClient() as client:
        plain = bootstrap._senders(config.Settings(), hub, client)
    assert set(plain) == {alert_model.Channel.UI}


def test_logging_setup_redacts_every_handler(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """configure_logging adds the redacting filter once per handler."""
    root = logging.getLogger()
    monkeypatch.setattr(root, "handlers", [])
    redaction.configure_logging(logging.WARNING)
    redaction.configure_logging(logging.WARNING)
    assert len(root.handlers) == 1
    filters = root.handlers[0].filters
    assert sum(isinstance(f, redaction.RedactingFilter) for f in filters) == 1
    record = logging.LogRecord(
        "x", logging.ERROR, __file__, 1, "token=%s", ("abc123",), None
    )
    record.exc_text = "Traceback: password=hunter22"
    assert redaction.RedactingFilter().filter(record)
    assert record.getMessage() == "token=***"
    assert record.exc_text == "Traceback: password=***"


def test_script_catalog_follows_plugin_settings() -> None:
    """Script plugin settings shape the catalog the API serves."""
    settings = dataclasses.replace(
        config.Settings(),
        demo_only=True,
        database_url="sqlite://",
        strategy_activations_enabled=False,
        script_plugin_packages="none",
        script_plugins_disabled=("builtin:rsi",),
        dev_tokens=config.parse_dev_tokens("wiring:tenant:user"),
    )
    container = bootstrap.build_container(
        settings, clock=clock_lib.ManualClock(1_795_132_800_000)
    )
    with testclient.TestClient(
        bootstrap.create_application(container)
    ) as client:
        listing = client.get(
            "/v1/scripts/catalog",
            params={"kind": "indicator"},
            headers={"Authorization": "Bearer wiring"},
        ).json()["scripts"]
    enabled = {row["script_id"]: row["enabled"] for row in listing}
    assert enabled["builtin:rsi"] is False
    assert enabled["builtin:ema"] is True


def test_wiring_mounts_the_feature_packages(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The wired packages serve their routes on a DEMO app.

    The overview and the pulse answer with per-row and partial results
    (no venue is enabled in DEMO mode), the news routes stay behind the
    bearer authentication and answer 503 without a Marketaux token, the
    fundamentals route stays behind the bearer authentication and
    answers 503 without the Yahoo helper, and the compare, walk-forward,
    options and extended-hours routes are mounted (they spend the Alpaca
    budget, so DEMO mode binds no source).
    """
    monkeypatch.setenv("JOSEPH_MARKETAUX_API_KEY", "")
    settings = dataclasses.replace(
        config.Settings(),
        demo_only=True,
        database_url="sqlite://",
        strategy_activations_enabled=False,
        script_runtime="disabled",
        dev_tokens=config.parse_dev_tokens("wiring:tenant:user"),
    )
    container = bootstrap.build_container(
        settings, clock=clock_lib.ManualClock(1_795_132_800_000)
    )
    app = bootstrap.create_application(container)
    paths = set(app.openapi()["paths"])
    assert {
        "/v1/overview",
        "/v1/overview/bitcoin-pulse",
        "/v1/backtests/compare",
        "/v1/backtests/walk-forward",
        "/v1/news",
        "/v1/news/sentiment",
        "/v1/fundamentals",
        "/v1/options/chain",
        "/v1/options/unusual-activity",
        "/v1/quotes/extended-hours",
    } <= paths
    headers = {"Authorization": "Bearer wiring"}
    with testclient.TestClient(app) as client:
        overview = client.get("/v1/overview", headers=headers)
        assert overview.status_code == 200, overview.text
        assert overview.json()["groups"]
        pulse = client.get("/v1/overview/bitcoin-pulse", headers=headers)
        assert pulse.status_code == 200, pulse.text
        body = pulse.json()
        assert body["assessment"]["label"] == "UNKNOWN"
        assert body["errors"]
        news = client.get("/v1/news", headers=headers)
        assert news.status_code == 503
        assert news.json()["code"] == "VENUE_UNAVAILABLE"
        assert client.get("/v1/news").status_code == 401
        fundamentals = client.get(
            "/v1/fundamentals",
            params={"symbol": "nasdaq:stock:AAPL"},
            headers=headers,
        )
        assert fundamentals.status_code == 503
        assert fundamentals.json()["code"] == "VENUE_UNAVAILABLE"
        assert (
            client.get(
                "/v1/fundamentals", params={"symbol": "nasdaq:stock:AAPL"}
            ).status_code
            == 401
        )
        options = client.get(
            "/v1/options/chain", params={"symbol": "SPY"}, headers=headers
        )
        assert options.status_code == 503
        assert "US exchange venue" in options.json()["message"]
