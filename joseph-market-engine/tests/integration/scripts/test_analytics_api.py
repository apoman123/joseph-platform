# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Integration tests for the analytics surface on the DEMO app.

The Pine strategy runs in process through the ``joseph_pine`` extension
(the ``rust`` extra), so these tests skip without it. The app fixture
wires the fixture-backed metrics provider; a second fixture serves
without one to prove the backward-compatible default.
"""

from __future__ import annotations

import dataclasses
import json
import pathlib
from collections.abc import Iterator
from typing import Any

import fastapi
import pytest
from fastapi import testclient

from joseph import bootstrap
from joseph.domain import clock
from joseph.mcp import catalog
from joseph.platform import config
from joseph.scripts import analytics
from joseph.scripts import pine

pytestmark = pytest.mark.skipif(
    not pine.available(), reason="needs the rust extra (joseph_pine)"
)

FIXTURE_DIR = (
    pathlib.Path(__file__).resolve().parents[2] / "fixtures" / "analytics"
)

HEADERS = {"Authorization": "Bearer ana-a"}

NOW_MS = 1_795_277_530_000

RUN = {"instrument_id": "mock:perp:BTCUSD", "tf": "5m", "limit": 120}

COMPARE = {"instrument_id": "mock:perp:BTCUSD", "timeframe": "5m", "limit": 120}

BENCHMARK = "mock:perp:ETHUSD"

CROSS = (
    '//@version=6\nstrategy("Cross")\nf = ta.ema(close, 5)\n'
    "s = ta.ema(close, 13)\nif ta.crossover(f, s)\n"
    '    strategy.entry("L", strategy.long)\nif ta.crossunder(f, s)\n'
    '    strategy.close("L")\nplot(f)\n'
)


def _load_bundles() -> dict[str, analytics.MetricsBundle]:
    """Loads every committed contract fixture.

    Returns:
        The fixture bundles, by stem.
    """
    return {
        path.stem: analytics.MetricsBundle.model_validate(
            json.loads(path.read_text())
        )
        for path in sorted(FIXTURE_DIR.glob("*.json"))
    }


def _container() -> Any:
    """Builds the DEMO container the two app fixtures share.

    Returns:
        The shared container.
    """
    settings = dataclasses.replace(
        config.Settings(),
        demo_only=True,
        database_url="sqlite://",
        strategy_activations_enabled=False,
        script_runtime="disabled",
        dev_tokens=config.parse_dev_tokens("ana-a:tenant-a:user-a"),
    )
    return bootstrap.build_container(settings, clock=clock.ManualClock(NOW_MS))


@pytest.fixture
def app() -> Iterator[tuple[testclient.TestClient, fastapi.FastAPI]]:
    """Serves the DEMO engine with the fixture metrics provider wired.

    Yields:
        The test client and the FastAPI application.
    """
    provider = analytics.FixtureMetricsProvider(_load_bundles())
    application = bootstrap.create_application(
        _container(), analytics_provider=provider
    )
    with testclient.TestClient(application) as connection:
        yield connection, application


@pytest.fixture
def bare_app() -> Iterator[testclient.TestClient]:
    """Serves the DEMO engine with no metrics provider (the default).

    Yields:
        The test client.
    """
    with testclient.TestClient(bootstrap.create_application(_container())) as (
        connection
    ):
        yield connection


def _save_strategy(client: testclient.TestClient) -> None:
    """Saves the DEMO Pine strategy the tests run.

    Args:
        client: The test client.
    """
    saved = client.post(
        "/v1/scripts",
        headers=HEADERS,
        json={
            "script_id": "cross",
            "kind": "strategy",
            "name": "cross",
            "source": CROSS,
            "language": "pine",
        },
    )
    assert saved.status_code == 201, saved.text


def _compare(client: testclient.TestClient, **overrides: Any) -> dict[str, Any]:
    """Runs one compare request and checks the 200.

    Args:
        client: The test client.
        **overrides: Compare request overrides.

    Returns:
        The compare response body.
    """
    response = client.post(
        "/v1/backtests/compare",
        headers=HEADERS,
        json={"script_ids": ["cross"], **COMPARE, **overrides},
    )
    assert response.status_code == 200, response.text
    result: dict[str, Any] = response.json()
    return result


def _run(client: testclient.TestClient, **overrides: Any) -> dict[str, Any]:
    """Runs the saved strategy and checks the 200.

    Args:
        client: The test client.
        **overrides: Run request overrides.

    Returns:
        The run response body.
    """
    response = client.post(
        "/v1/scripts/cross/run",
        headers=HEADERS,
        json={**RUN, **overrides},
    )
    assert response.status_code == 200, response.text
    result: dict[str, Any] = response.json()
    return result


def test_compare_rows_carry_valid_bundles(
    app: tuple[testclient.TestClient, fastapi.FastAPI],
) -> None:
    """The compare rows carry a schema-valid bundle, benchmark null."""
    client, _ = app
    _save_strategy(client)
    payload = _compare(client)
    row = payload["ranking"][0]
    bundle = analytics.MetricsBundle.model_validate(row["analytics"])
    assert bundle.meta.symbol == "mock:perp:BTCUSD"
    assert bundle.meta.strategy_id == "cross"
    assert bundle.meta.bar_seconds == 300
    assert bundle.meta.periods_per_year == 105120
    assert bundle.meta.benchmark_symbol is None
    for key in analytics.BENCHMARK_METRICS:
        assert bundle.metrics[key].value is None, key
    assert bundle.series.benchmark_equity is None
    assert bundle.series.equity


def test_compare_with_benchmark_populates(
    app: tuple[testclient.TestClient, fastapi.FastAPI],
) -> None:
    """A benchmarked compare fills the benchmark-relative metrics."""
    client, _ = app
    _save_strategy(client)
    payload = _compare(client, benchmark_instrument=BENCHMARK)
    bundle = analytics.MetricsBundle.model_validate(
        payload["ranking"][0]["analytics"]
    )
    assert bundle.meta.benchmark_symbol == BENCHMARK
    for key in analytics.BENCHMARK_METRICS:
        assert bundle.metrics[key].value is not None, key
    assert bundle.series.benchmark_equity


def test_compare_bogus_benchmark_is_not_500(
    app: tuple[testclient.TestClient, fastapi.FastAPI],
) -> None:
    """An unavailable benchmark isolates into ``failed``, never a 500."""
    client, _ = app
    _save_strategy(client)
    response = client.post(
        "/v1/backtests/compare",
        headers=HEADERS,
        json={
            "script_ids": ["cross"],
            **COMPARE,
            "benchmark_instrument": "mock:perp:NOPE",
        },
    )
    assert response.status_code == 200, response.text
    payload = _compare(client, benchmark_instrument="mock:perp:NOPE")
    assert payload["ranking"] == []
    assert payload["failed"] == [
        {"script_id": "cross", "error": "unknown instrument mock:perp:NOPE"}
    ]


def test_run_with_analytics(
    app: tuple[testclient.TestClient, fastapi.FastAPI],
) -> None:
    """An opted-in run returns a validated bundle from the provider."""
    client, _ = app
    _save_strategy(client)
    result = _run(
        client, include_analytics=True, benchmark_instrument=BENCHMARK
    )
    bundle = analytics.MetricsBundle.model_validate(result["analytics"])
    assert bundle.meta.strategy_id == "cross"
    assert bundle.meta.benchmark_symbol == BENCHMARK
    assert bundle.metrics["alpha"].value is not None
    assert 0 < len(bundle.series.equity) <= len(result["equity_curve"])
    assert bundle.meta.start and bundle.meta.end


def test_run_without_flag_omits_analytics(
    app: tuple[testclient.TestClient, fastapi.FastAPI],
) -> None:
    """Without the flag the result carries no analytics key at all."""
    client, _ = app
    _save_strategy(client)
    result = _run(client)
    assert "analytics" not in result


def test_run_without_benchmark_nulls(
    app: tuple[testclient.TestClient, fastapi.FastAPI],
) -> None:
    """An opted-in run without a benchmark nulls the gated metrics."""
    client, _ = app
    _save_strategy(client)
    result = _run(client, include_analytics=True)
    bundle = analytics.MetricsBundle.model_validate(result["analytics"])
    for key in analytics.BENCHMARK_METRICS:
        assert bundle.metrics[key].value is None, key
    assert bundle.series.benchmark_equity is None


def test_tearsheet_html_export(
    app: tuple[testclient.TestClient, fastapi.FastAPI],
) -> None:
    """The export returns an attachment document with real chart data."""
    client, _ = app
    _save_strategy(client)
    bundle = _load_bundles()["daily_2y_with_bench"]
    response = client.post(
        "/v1/backtests/tearsheet",
        headers=HEADERS,
        params={"mode": "html"},
        json=json.loads(bundle.model_dump_json()),
    )
    assert response.status_code == 200, response.text
    assert response.headers["content-type"].startswith("text/html")
    disposition = response.headers["content-disposition"]
    assert disposition.startswith("attachment;")
    assert "tearsheet" in disposition
    document = response.text
    assert document.startswith("<!doctype html>")
    for marker in ("http://", "https://", "<script src", "<link"):
        assert marker not in document, marker
    assert document.count("<svg") >= 4
    assert "SYNTH:DEMO" in document


def test_tearsheet_json_default(
    app: tuple[testclient.TestClient, fastapi.FastAPI],
) -> None:
    """The default mode wraps the document in the JSON envelope."""
    client, _ = app
    bundle = _load_bundles()["daily_2y"]
    response = client.post(
        "/v1/backtests/tearsheet",
        headers=HEADERS,
        json=json.loads(bundle.model_dump_json()),
    )
    assert response.status_code == 200, response.text
    envelope = response.json()
    assert set(envelope) == {
        "filename",
        "content_type",
        "size_bytes",
        "html",
    }
    assert envelope["content_type"] == "text/html"
    assert envelope["size_bytes"] == len(envelope["html"].encode())
    assert "http://" not in envelope["html"]


def test_tearsheet_invalid_bundle_422(
    app: tuple[testclient.TestClient, fastapi.FastAPI],
) -> None:
    """A body that is not a valid contract bundle is a 422."""
    client, _ = app
    response = client.post(
        "/v1/backtests/tearsheet",
        headers=HEADERS,
        json={"schema_version": 1},
    )
    assert response.status_code == 422


def test_tearsheet_requires_auth(
    app: tuple[testclient.TestClient, fastapi.FastAPI],
) -> None:
    """The export needs a bearer token like every other route."""
    client, _ = app
    bundle = _load_bundles()["daily_2y"]
    response = client.post(
        "/v1/backtests/tearsheet",
        json=json.loads(bundle.model_dump_json()),
    )
    assert response.status_code == 401


def test_mcp_tool_parity(
    app: tuple[testclient.TestClient, fastapi.FastAPI],
) -> None:
    """The MCP catalog derives the new surface with matching schemas."""
    _, application = app
    operations = catalog.operations("market", application.openapi())
    by_name = {operation.tool.name: operation for operation in operations}
    assert "market_post_backtests_tearsheet" in by_name
    assert "market_post_backtests_compare" in by_name
    assert "market_post_scripts_script_id_run" in by_name
    tearsheet_tool = by_name["market_post_backtests_tearsheet"]
    assert tearsheet_tool.read_only
    assert tearsheet_tool.method == "POST"
    assert tearsheet_tool.path == "/v1/backtests/tearsheet"
    assert "benchmark_instrument" in json.dumps(
        by_name["market_post_backtests_compare"].tool.input_schema
    )
    assert "include_analytics" in json.dumps(
        by_name["market_post_scripts_script_id_run"].tool.input_schema
    )


def test_bare_app_omits_analytics(
    bare_app: testclient.TestClient,
) -> None:
    """Without a provider the surfaces stay exactly as before."""
    _save_strategy(bare_app)
    payload = _compare(bare_app)
    assert payload["ranking"][0]["analytics"] is None
    result = _run(bare_app, include_analytics=True)
    assert "analytics" not in result
