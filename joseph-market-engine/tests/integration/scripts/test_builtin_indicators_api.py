# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Built-in indicator scripts served through the script run routes.

These tests cover the Python built-ins (DEMO mode mirrors them), so they run
with the Rust catalogue off.
"""

from __future__ import annotations

import dataclasses
import time
from collections.abc import Iterator
from typing import Any

import pytest
from fastapi import testclient

from joseph import bootstrap
from joseph.domain import clock
from joseph.platform import config
from joseph.scripts import delta

HEADERS = {"Authorization": "Bearer study-a"}
"""Ordinary authenticated user."""

DEFAULT_STUDIES = (
    "builtin:ema",
    "builtin:volume_delta",
    "builtin:pivot_points",
)
"""Studies of a new chart."""


@pytest.fixture
def client() -> Iterator[testclient.TestClient]:
    """Serves a DEMO engine with the isolated runtime disabled.

    Yields:
        Started application client.
    """
    settings = dataclasses.replace(
        config.Settings(),
        script_rust_builtins=False,
        demo_only=True,
        database_url="sqlite://",
        strategy_activations_enabled=False,
        script_runtime="disabled",
        dev_tokens=config.parse_dev_tokens("study-a:tenant-a:user-a"),
    )
    container = bootstrap.build_container(
        settings, clock=clock.ManualClock(1_795_277_530_000)
    )
    with testclient.TestClient(
        bootstrap.create_application(container)
    ) as connection:
        yield connection


@pytest.mark.parametrize(
    "script_id",
    [
        "builtin:sma",
        "builtin:ema",
        "builtin:bollinger_bands",
        "builtin:rsi",
        "builtin:atr",
        "builtin:volume_delta",
        "builtin:pivot_points",
        "builtin:anchored_vwap",
        "builtin:regression_channel",
        "builtin:smart_money",
    ],
)
def test_every_builtin_runs_on_demo_candles(
    client: testclient.TestClient, script_id: str
) -> None:
    """Each built-in indicator returns a validated result on real routes.

    Args:
        client: Application client.
        script_id: Built-in catalog id.
    """
    response = client.post(
        f"/v1/scripts/{script_id}/run",
        headers=HEADERS,
        json={
            "instrument_id": "mock:perp:BTCUSD",
            "tf": "5m",
            "limit": 600,
            "include_open": True,
        },
    )
    assert response.status_code == 200, response.text
    body = response.json()
    assert body["kind"] == "indicator"
    assert body["plots"] or body["visuals"]


def test_pivot_points_draw_labelled_levels(
    client: testclient.TestClient,
) -> None:
    """Pivot points draw seven labelled lines per period instead of AOIs.

    Args:
        client: Application client.
    """
    body = client.post(
        "/v1/scripts/builtin:pivot_points/run",
        headers=HEADERS,
        json={"instrument_id": "mock:perp:BTCUSD", "tf": "1h", "limit": 400},
    ).json()
    lines = [row for row in body["visuals"] if row["kind"] == "line"]
    labels = [row for row in body["visuals"] if row["kind"] == "label"]
    assert lines
    assert len(lines) % 7 == 0
    assert len(labels) == len(lines)


def test_volume_delta_labels_its_method(
    client: testclient.TestClient,
) -> None:
    """Volume delta publishes a histogram and names its method.

    Args:
        client: Application client.
    """
    body = client.post(
        "/v1/scripts/builtin:volume_delta/run",
        headers=HEADERS,
        json={
            "instrument_id": "mock:perp:BTCUSD",
            "tf": "5m",
            "limit": 300,
            "window_from_ms": 1_795_270_000_000,
        },
    ).json()
    assert body["overlay"] is False
    assert body["plot_styles"]["Delta %"]["style"] == "histogram"
    assert body["plot_styles"]["Coverage %"]["display"] == "data_window"
    table = next(row for row in body["visuals"] if row["kind"] == "table")
    assert table["data"]["rows"][0][0] == "Method"


def test_batched_default_studies_are_fast(
    client: testclient.TestClient,
) -> None:
    """The default chart studies compute in one batch, quickly.

    The bound carries headroom for slow or loaded runners; a gross
    regression (an order of magnitude slower) still trips it.

    Args:
        client: Application client.
    """
    request = {
        "instrument_id": "mock:perp:BTCUSD",
        "tf": "5m",
        "limit": 2000,
        "include_open": True,
        "runs": [{"script_id": script_id} for script_id in DEFAULT_STUDIES],
    }
    client.post("/v1/scripts/run-batch", headers=HEADERS, json=request)
    started = time.perf_counter()
    response = client.post(
        "/v1/scripts/run-batch",
        headers=HEADERS,
        json={**request, "inputs": {"length": 21}},
    )
    elapsed = time.perf_counter() - started
    assert response.status_code == 200, response.text
    results = response.json()["results"]
    assert [row["script_id"] for row in results] == list(DEFAULT_STUDIES)
    assert all(row["error"] is None for row in results), results
    assert results[0]["result"]["bars_count"] == 2000
    # Idle this batch measures near 0.4 s; the bound keeps room for the
    # slower GitHub runners and loaded machines.
    assert elapsed < 3.0


def test_batch_isolates_failing_studies(client: testclient.TestClient) -> None:
    """One failing study reports its error without failing the batch.

    Args:
        client: Application client.
    """
    response = client.post(
        "/v1/scripts/run-batch",
        headers=HEADERS,
        json={
            "instrument_id": "mock:perp:BTCUSD",
            "tf": "1d",
            "limit": 50,
            "runs": [
                {"script_id": "builtin:ema"},
                {
                    "script_id": "builtin:pivot_points",
                    "inputs": {"period": "1d"},
                },
            ],
        },
    )
    assert response.status_code == 200, response.text
    first, second = response.json()["results"]
    assert first["error"] is None
    assert second["result"] is None
    assert "shorter than the 1d period" in second["error"]


def test_live_refreshes_keep_their_window_and_send_patches() -> None:
    """Live refreshes keep the first bar and patch the held results."""
    manual = clock.ManualClock(1_795_277_530_000)
    settings = dataclasses.replace(
        config.Settings(),
        script_rust_builtins=False,
        demo_only=True,
        database_url="sqlite://",
        strategy_activations_enabled=False,
        script_runtime="disabled",
        dev_tokens=config.parse_dev_tokens("study-a:tenant-a:user-a"),
    )
    container = bootstrap.build_container(settings, clock=manual)
    request = {
        "instrument_id": "mock:perp:BTCUSD",
        "tf": "5m",
        "limit": 600,
        "include_open": True,
        "runs": [{"script_id": "builtin:ema"}],
    }
    with testclient.TestClient(
        bootstrap.create_application(container)
    ) as connection:

        def post(body: dict[str, Any]) -> dict[str, Any]:
            """Runs one batch.

            Args:
                body: Batch request.

            Returns:
                The only entry.
            """
            response = connection.post(
                "/v1/scripts/run-batch", headers=HEADERS, json=body
            )
            assert response.status_code == 200, response.text
            entry: dict[str, Any] = response.json()["results"][0]
            assert entry["error"] is None, entry
            return entry

        first = post(request)
        assert first["result"]["bars_count"] == 600
        held = {
            **request,
            "runs": [{"script_id": "builtin:ema", "base_etag": first["etag"]}],
        }
        unchanged = post(held)
        assert unchanged["patch"] == {}
        assert unchanged["etag"] == first["etag"]
        manual.advance(600_000)
        patched = post(held)
        full = post(request)
        assert patched["result"] is None
        assert patched["etag"] == full["etag"]
        assert delta.apply(first["result"], patched["patch"]) == full["result"]
        # Two new bars grow the anchored window instead of moving it.
        assert full["result"]["bars_count"] == 602
        first_bar = min(full["result"]["bar_closes"], key=int)
        assert first_bar == min(first["result"]["bar_closes"], key=int)
        other = post(
            {
                **request,
                "runs": [{"script_id": "builtin:ema", "base_etag": "0" * 32}],
            }
        )
        assert other["result"] == full["result"]


def test_provisional_batches_fail_only_their_strategies(
    client: testclient.TestClient,
) -> None:
    """include_open refuses each strategy study, not the whole batch.

    A live chart batches its indicators with any strategy it shows; the
    indicators still evaluate the provisional bar.

    Args:
        client: Application client.
    """
    response = client.post(
        "/v1/scripts/run-batch",
        headers=HEADERS,
        json={
            "instrument_id": "mock:perp:BTCUSD",
            "tf": "1m",
            "limit": 100,
            "include_open": True,
            "runs": [
                {"script_id": "builtin:ema"},
                {"script_id": "builtin:ema-trend-long"},
            ],
        },
    )
    assert response.status_code == 200, response.text
    indicator, strategy = response.json()["results"]
    assert indicator["error"] is None
    assert strategy["result"] is None
    assert strategy["error"] == (
        "provisional bars are supported only for indicators"
    )


def test_backtest_settings_refuse_non_strategies(
    client: testclient.TestClient,
) -> None:
    """Only strategies accept backtest settings; batches refuse per study.

    An indicator run that carries simulation settings is rejected, while
    settings left at their defaults still run. A batch refuses each
    non-strategy study instead of the whole batch.

    Args:
        client: Application client.
    """
    refused = client.post(
        "/v1/scripts/builtin:ema/run",
        headers=HEADERS,
        json={
            "instrument_id": "mock:perp:BTCUSD",
            "tf": "1m",
            "limit": 100,
            "initial_equity": 50000,
        },
    )
    assert refused.status_code == 422, refused.text
    assert refused.json()["message"] == (
        "only strategy scripts accept backtest settings"
    )
    default = client.post(
        "/v1/scripts/builtin:ema/run",
        headers=HEADERS,
        json={
            "instrument_id": "mock:perp:BTCUSD",
            "tf": "1m",
            "limit": 100,
            "initial_equity": 10000,
        },
    )
    assert default.status_code == 200, default.text
    response = client.post(
        "/v1/scripts/run-batch",
        headers=HEADERS,
        json={
            "instrument_id": "mock:perp:BTCUSD",
            "tf": "1m",
            "limit": 100,
            "initial_equity": 50000,
            "runs": [
                {"script_id": "builtin:ema"},
                {
                    "script_id": "builtin:ema-trend-long",
                    "inputs": {"require_flow": False},
                },
            ],
        },
    )
    assert response.status_code == 200, response.text
    indicator, strategy = response.json()["results"]
    assert indicator["error"] == (
        "only strategy scripts accept backtest settings"
    )
    assert strategy["error"] != (
        "only strategy scripts accept backtest settings"
    )


def test_runs_read_the_run_limit_not_the_history_budget() -> None:
    """The smallest JOSEPH_MAX_ANCHORED_BARS still serves 5,000-bar runs.

    The deep-history budget sizes the candle store (at least 20,000 bars
    per series); a script run reads at most 5,000 bars whatever it says.
    """
    settings = dataclasses.replace(
        config.Settings(),
        script_rust_builtins=False,
        demo_only=True,
        database_url="sqlite://",
        strategy_activations_enabled=False,
        script_runtime="disabled",
        max_anchored_bars=2_000,
        dev_tokens=config.parse_dev_tokens("study-a:tenant-a:user-a"),
    )
    container = bootstrap.build_container(
        settings, clock=clock.ManualClock(1_795_277_530_000)
    )
    with testclient.TestClient(
        bootstrap.create_application(container)
    ) as client:
        response = client.post(
            "/v1/scripts/builtin:ema/run",
            headers=HEADERS,
            json={
                "instrument_id": "mock:perp:BTCUSD",
                "tf": "1m",
                "limit": 5_000,
            },
        )
    assert response.status_code == 200, response.text
    assert response.json()["bars_count"] > 2_000
