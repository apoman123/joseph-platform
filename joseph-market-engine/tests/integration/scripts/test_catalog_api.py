# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Catalog routes and in-process built-in script runs without Docker."""

from __future__ import annotations

import dataclasses
from collections.abc import Iterator
from typing import Any

import pytest
from fastapi import testclient

from joseph import bootstrap
from joseph.domain import clock
from joseph.platform import config
from joseph_script import ta

HEADERS = {"Authorization": "Bearer catalog-a"}
"""Ordinary authenticated user."""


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
        dev_tokens=config.parse_dev_tokens("catalog-a:tenant-a:user-a"),
    )
    container = bootstrap.build_container(
        settings, clock=clock.ManualClock(1_795_277_530_000)
    )
    with testclient.TestClient(
        bootstrap.create_application(container)
    ) as connection:
        yield connection


def test_catalog_lists_builtins_with_public_source(
    client: testclient.TestClient,
) -> None:
    """Built-ins are listed with inputs; single reads include source."""
    listing = client.get(
        "/v1/scripts/catalog", params={"kind": "indicator"}, headers=HEADERS
    )
    assert listing.status_code == 200
    scripts = {row["script_id"]: row for row in listing.json()["scripts"]}
    assert scripts["builtin:ema"]["inputs"]["length"]["default"] == 20
    bound = scripts["builtin:ema"]["inputs"]["length"]["minimum"]
    assert (bound, type(bound)) == (1, int)
    assert scripts["builtin:ema"]["source_available"] is True
    assert scripts["builtin:ema"]["language"] == "python"
    assert "source" not in scripts["builtin:ema"] or (
        scripts["builtin:ema"]["source"] is None
    )
    single = client.get("/v1/scripts/catalog/builtin:ema", headers=HEADERS)
    assert "class ExponentialMovingAverage" in single.json()["source"]
    assert (
        client.get(
            "/v1/scripts/catalog/builtin:nope", headers=HEADERS
        ).status_code
        == 404
    )


def test_builtin_runs_in_process_without_docker(
    client: testclient.TestClient,
) -> None:
    """A built-in indicator runs although tenant source execution is off."""
    response = client.post(
        "/v1/scripts/builtin:ema/run",
        headers=HEADERS,
        json={
            "instrument_id": "mock:perp:BTCUSD",
            "tf": "1m",
            "limit": 50,
            "inputs": {"length": 5},
        },
    )
    assert response.status_code == 200, response.text
    body = response.json()
    assert body["script_id"] == "builtin:ema"
    assert body["version"] == 0
    assert body["kind"] == "indicator"
    points = body["plots"][0]["points"]
    assert len(points) == body["bars_count"]
    assert all(point["value"] is not None for point in points)
    again = client.post(
        "/v1/scripts/builtin:ema/run",
        headers=HEADERS,
        json={
            "instrument_id": "mock:perp:BTCUSD",
            "tf": "1m",
            "limit": 50,
            "inputs": {"length": 5},
        },
    )
    assert again.json()["plots"] == body["plots"]


@pytest.fixture
def rust_client() -> Iterator[testclient.TestClient]:
    """Serves a DEMO engine with the default catalogue: the Rust built-ins.

    Yields:
        Started application client.
    """
    if not ta.available():
        pytest.skip("needs the rust extra (uv sync --extra rust)")
    settings = dataclasses.replace(
        config.Settings(),
        demo_only=True,
        database_url="sqlite://",
        strategy_activations_enabled=False,
        script_runtime="disabled",
        dev_tokens=config.parse_dev_tokens("catalog-a:tenant-a:user-a"),
    )
    container = bootstrap.build_container(
        settings, clock=clock.ManualClock(1_795_277_530_000)
    )
    with testclient.TestClient(
        bootstrap.create_application(container)
    ) as connection:
        yield connection


def _run(
    client: testclient.TestClient, script_id: str, inputs: dict[str, object]
) -> dict[str, Any]:
    """Runs a catalog indicator on the DEMO perpetual.

    Args:
        client: Application client.
        script_id: Catalog id, retired or not.
        inputs: Input overrides.

    Returns:
        The run result.
    """
    response = client.post(
        f"/v1/scripts/{script_id}/run",
        headers=HEADERS,
        json={
            "instrument_id": "mock:perp:BTCUSD",
            "tf": "5m",
            "limit": 120,
            "inputs": inputs,
        },
    )
    assert response.status_code == 200, response.text
    result: dict[str, Any] = response.json()
    return result


def test_catalog_lists_the_rust_builtins_and_their_aliases(
    rust_client: testclient.TestClient,
) -> None:
    """The listing has OpenTern ids, categories and the retired ids."""
    listing = rust_client.get(
        "/v1/scripts/catalog", params={"kind": "indicator"}, headers=HEADERS
    ).json()
    scripts = {row["script_id"]: row for row in listing["scripts"]}
    # 106 indicators: the 102 Rust wrappers plus the four Python
    # built-ins (anchored_vwap, regression_channel, smart_money,
    # volume_delta). The nine classic plugin strategies register as
    # kind "strategy" and stay out of this indicator listing.
    assert len(scripts) == 106
    assert scripts["builtin:smart_money"]["language"] == "python"
    assert scripts["builtin:supertrend"]["category"] == "Trend"
    assert scripts["builtin:supertrend"]["language"] == "rust"
    assert scripts["builtin:ema"]["language"] == "rust"
    assert scripts["builtin:volume_delta"]["language"] == "python"
    assert scripts["builtin:ema"]["inputs"]["length"]["default"] == 9
    assert "builtin:bollinger_bands" not in scripts
    alias = listing["aliases"]["builtin:bollinger_bands"]
    assert alias["script_id"] == "builtin:bb"
    assert alias["colors"]["basis_color"] == "Basis"
    assert listing["aliases"]["builtin:rust-ema"]["script_id"] == "builtin:ema"
    filters = rust_client.get(
        "/v1/scripts/catalog", params={"kind": "filter"}, headers=HEADERS
    ).json()
    assert filters["aliases"] == {}


def test_retired_ids_run_as_their_target(
    rust_client: testclient.TestClient,
) -> None:
    """Retired ids and inputs give the target's result."""
    retired = _run(
        rust_client,
        "builtin:bollinger_bands",
        {"length": 10, "basis_color": "#ffffff"},
    )
    target = _run(rust_client, "builtin:bb", {"length": 10})
    assert retired["script_id"] == "builtin:bb"
    assert retired["plots"] == target["plots"]
    opt_in = _run(rust_client, "builtin:rust-macd", {"fast": 8})
    macd = _run(rust_client, "builtin:macd", {"fast": 8})
    assert opt_in["plots"] == macd["plots"]
    pivots = _run(
        rust_client,
        "builtin:pivot_points",
        {"period": "1d", "pivots_back": 2, "pivot_color": "#ffffff"},
    )
    standard = _run(
        rust_client, "builtin:pivots_std", {"tf": "Daily", "back": 2}
    )
    assert pivots["visuals"] == standard["visuals"]
