# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Heatmap routes over recorded public sources, validated by the contracts."""

from __future__ import annotations

import dataclasses
import json
import pathlib
from collections.abc import Callable

import httpx
import jsonschema
import pytest
import respx
from fastapi import testclient

from joseph import bootstrap
from joseph.domain import clock as clock_lib
from joseph.domain import instruments
from joseph.market_data.adapters import http
from joseph.market_data.adapters import licensed_sp500
from joseph.market_data.adapters import rust_nifty_overview
from joseph.market_data.adapters import rust_spot_overview
from joseph.market_data.app import heatmap
from joseph.platform import config

_SCHEMA = json.loads(
    (
        pathlib.Path(__file__).resolve().parents[4]
        / "joseph-terminal/packages/contracts/schemas"
        / "python-scripts.schema.json"
    ).read_text(encoding="utf-8")
)


def _validate(definition: str, instance: object) -> None:
    """Validates a body against a generated heatmap contract definition.

    Args:
        definition: ``$defs`` entry such as ``HeatmapSnapshot``.
        instance: Response body.
    """
    jsonschema.Draft202012Validator(
        {**_SCHEMA, "$ref": f"#/$defs/{definition}"}
    ).validate(instance)


def test_heatmap_routes_follow_the_contract(
    heatmap_routes: Callable[[respx.Router], None],
    tokens: tuple[str, str],
) -> None:
    """Serves the catalogue and data sets, rejecting bad parameters.

    Args:
        heatmap_routes: Installer of the heatmap routes.
        tokens: Bearer tokens.
    """
    settings = dataclasses.replace(
        config.Settings(),
        dev_tokens=config.parse_dev_tokens(f"{tokens[0]}:tenant-01:user-01"),
        database_url="sqlite://",
        demo_only=True,
    )
    with respx.mock(assert_all_called=False) as router:
        heatmap_routes(router)
        clock = clock_lib.ManualClock(1_795_277_530_000)
        container = bootstrap.build_container(settings, clock=clock)
        container.heatmap_sources = bootstrap.heatmap_sources(
            clock, httpx.AsyncClient(), 5
        )
        headers = {"Authorization": f"Bearer {tokens[0]}"}
        app = bootstrap.create_application(container)
        with testclient.TestClient(app) as client:
            catalog = client.get("/v1/heatmap/catalog", headers=headers)
            assert catalog.status_code == 200
            _validate("HeatmapCatalog", catalog.json())
            assert catalog.json()["defaults"]["stocks"] == "us_sp500"
            stocks = client.get("/v1/heatmap", headers=headers).json()
            _validate("HeatmapSnapshot", stocks)
            assert stocks["dataset"] == "us_sp500"
            assert len(stocks["tiles"]) == 13
            assert stocks["tiles"][0]["key"] == "AAPL"
            taiwan = client.get(
                "/v1/heatmap",
                headers=headers,
                params={"type": "stocks", "dataset": "tw_twse", "limit": 3},
            ).json()
            _validate("HeatmapSnapshot", taiwan)
            assert [tile["key"] for tile in taiwan["tiles"]] == [
                "2330",
                "2454",
                "2317",
            ]
            coins = client.get(
                "/v1/heatmap", headers=headers, params={"type": "crypto"}
            ).json()
            _validate("HeatmapSnapshot", coins)
            for params in (
                {"type": "crypto", "dataset": "us_sp500"},
                {"type": "bonds"},
                {"limit": 0},
                {"dataset": "Bad Id"},
            ):
                response = client.get(
                    "/v1/heatmap", headers=headers, params=params
                )
                assert response.status_code == 422, params
            assert client.get("/v1/heatmap").status_code == 401
            assert client.get(
                "/v1/heatmap/metadata", headers=headers
            ).status_code in {
                404,
                405,
                422,
            }


def test_crypto_tiles_open_enabled_venue_charts(
    venue_client: tuple[testclient.TestClient, respx.Router],
    heatmap_routes: Callable[[respx.Router], None],
    tokens: tuple[str, str],
) -> None:
    """Maps coins to the Binance perpetual of the configured venues.

    Args:
        venue_client: App with fixture-backed crypto venues.
        heatmap_routes: Installer of the heatmap routes.
        tokens: Bearer tokens.
    """
    client, router = venue_client
    heatmap_routes(router)
    headers = {"Authorization": f"Bearer {tokens[0]}"}
    for _ in range(20):
        body = client.get(
            "/v1/heatmap", headers=headers, params={"type": "crypto"}
        ).json()
        if not body["pending"]:
            break
    tiles = {tile["key"]: tile for tile in body["tiles"]}
    assert tiles["bitcoin"]["instrument_id"] == "binance:perp:BTCUSDT"
    assert tiles["bitcoin"]["chart_unavailable_reason"] is None
    missing = [tile for tile in tiles.values() if tile["instrument_id"] is None]
    assert all(
        tile["chart_unavailable_reason"] == "No chart on configured venues"
        for tile in missing
    )


def test_binance_spot_board_uses_tenant_entitlements(
    tokens: tuple[str, str],
) -> None:
    """Serves the Rust spot board only to the configured tenant.

    Args:
        tokens: Tokens for the two isolated test tenants.

    Returns:
        None. Verifies the catalogue, snapshot contract and source calls.
    """
    origin = "http://rust-spot-board.test"
    settings = dataclasses.replace(
        config.Settings(),
        dev_tokens=config.parse_dev_tokens(
            f"{tokens[0]}:tenant-01:user-01,{tokens[1]}:tenant-02:user-02"
        ),
        database_url="sqlite://",
        demo_only=True,
        binance_overview_tenants=("tenant-01",),
    )
    now = 1_795_277_530_000
    board = {
        "universe_count": 160,
        "as_of_ms": now,
        "rows": [
            {
                "symbol": "BTCUSDT",
                "base_asset": "BTC",
                "price": "300.5",
                "quote_volume_24h": "123456.78",
                "as_of_ms": now,
                "returns": {
                    "change_1d": "2.4",
                    "perf_1w": "5.1",
                    "quote_volume_24h": "1",
                    "unknown_metric": "9",
                },
                "spark": ["286", "290.11", "294"],
                "history_error": None,
            },
            {
                "symbol": "牛来USDT",
                "base_asset": "牛来",
                "price": "0.02",
                "quote_volume_24h": "12345.6",
                "as_of_ms": now,
                "returns": {"change_1d": "1.5"},
                "spark": [],
                "history_error": None,
            },
        ],
    }
    dataset = "crypto_binance_usdt"
    with respx.mock(assert_all_called=False) as router:
        source = router.get(f"{origin}/internal/v1/overview/binance-spot").mock(
            return_value=httpx.Response(200, json=board)
        )
        container = bootstrap.build_container(
            settings, clock=clock_lib.ManualClock(now)
        )
        container.heatmap_sources = heatmap.HeatmapSources(
            binance_spot=rust_spot_overview.RustSpotOverview(
                http.VenueHttp(instruments.Venue.BINANCE, origin)
            )
        )
        allowed = {"Authorization": f"Bearer {tokens[0]}"}
        denied = {"Authorization": f"Bearer {tokens[1]}"}
        with testclient.TestClient(
            bootstrap.create_application(container)
        ) as client:
            url = f"/v1/heatmap?type=crypto&dataset={dataset}"
            hidden = client.get("/v1/heatmap/catalog", headers=denied)
            assert hidden.status_code == 200
            assert not next(
                row["available"]
                for row in hidden.json()["datasets"]
                if row["id"] == dataset
            )
            unauthorized = client.get(url, headers=denied)
            assert unauthorized.status_code == 403
            assert not source.called

            visible = client.get("/v1/heatmap/catalog", headers=allowed)
            assert next(
                row["available"]
                for row in visible.json()["datasets"]
                if row["id"] == dataset
            )
            response = client.get(url, headers=allowed)
            assert response.status_code == 200
            payload = response.json()
            _validate("HeatmapSnapshot", payload)
            assert payload["currency"] == "USDT"
            assert payload["universe_count"] == 160
            assert payload["default_size"] == "quote_volume_24h"
            assert payload["tiles"][0]["metrics"] == {
                "change_1d": "2.4",
                "perf_1w": "5.1",
                "quote_volume_24h": "123456.78",
            }
            assert payload["tiles"][0]["spark"] == ["286", "290.11", "294"]
            assert payload["tiles"][0]["instrument_id"] is None
            assert payload["tiles"][1]["symbol"] == "牛来"
            assert payload["tiles"][1]["instrument_id"] is None
            assert client.get(url, headers=denied).status_code == 403
            assert source.call_count == 1


@pytest.mark.parametrize(
    ("second_cap", "expected_size", "expected_weight"),
    [(None, "mono", None), ("200", "market_cap", "100")],
)
def test_nifty_board_keeps_sizing_fallback_out_of_reported_caps(
    tokens: tuple[str, str],
    second_cap: str | None,
    expected_size: str,
    expected_weight: str | None,
) -> None:
    """Checks entitlement and displays known and missing capitalization.

    Args:
        tokens: Bearer tokens for two isolated test tenants.
        second_cap: Optional INR capitalization of the second constituent.
        expected_size: Default sizing metric for this level of coverage.
        expected_weight: Display weight expected for a constituent without cap.

    Returns:
        None. Checks the response schema, values, and upstream usage.
    """
    origin = "http://rust-nifty-board.test"
    now = 1_795_277_530_000
    constituents = (("AAA", "100"), ("BBB", second_cap), ("CCC", None))
    payload = {
        "as_of_ms": now,
        "universe_count": 3,
        "pending": True,
        "rows": [
            {
                "symbol": symbol,
                "name": symbol,
                "industry": "Financial Services",
                "price": "100.5",
                "market_cap": cap,
                "as_of_ms": now,
                "returns": {"change_1d": "0.5", "market_cap": "1"},
                "spark": ["99", "100"],
                "source_error": None,
            }
            for symbol, cap in constituents
        ],
    }
    settings = dataclasses.replace(
        config.Settings(),
        dev_tokens=config.parse_dev_tokens(
            f"{tokens[0]}:tenant-01:user-01,{tokens[1]}:tenant-02:user-02"
        ),
        database_url="sqlite://",
        demo_only=True,
        nifty_overview_tenants=("tenant-01",),
    )
    allowed = {"Authorization": f"Bearer {tokens[0]}"}
    denied = {"Authorization": f"Bearer {tokens[1]}"}
    url = "/v1/heatmap?type=stocks&dataset=in_nifty500"
    with respx.mock as router:
        source = router.get(f"{origin}/internal/v1/overview/nifty500").mock(
            return_value=httpx.Response(200, json=payload)
        )
        container = bootstrap.build_container(
            settings, clock=clock_lib.ManualClock(now)
        )
        container.heatmap_sources = heatmap.HeatmapSources(
            nifty=rust_nifty_overview.RustNiftyOverview(
                http.VenueHttp(instruments.Venue.BINANCE, origin)
            )
        )
        with testclient.TestClient(
            bootstrap.create_application(container)
        ) as client:
            assert client.get(url, headers=denied).status_code == 403
            assert not source.called
            response = client.get(url, headers=allowed)
            assert response.status_code == 200
            board = response.json()
            _validate("HeatmapSnapshot", board)
            assert board["currency"] == "INR"
            assert board["universe_count"] == 3
            assert board["pending"]
            assert board["default_size"] == expected_size
            missing = next(
                tile for tile in board["tiles"] if tile["key"] == "CCC"
            )
            assert "market_cap" not in missing["metrics"]
            assert missing["layout_weight"] == expected_weight
            assert missing["metrics"] == {"change_1d": "0.5"}
            assert missing["spark"] == ["99", "100"]
            assert client.get(url, headers=denied).status_code == 403
            assert source.call_count == 1


def test_licensed_sp500_board_uses_tenant_entitlements(
    tokens: tuple[str, str], tmp_path: pathlib.Path
) -> None:
    """Serves the licensed S&P 500 file only to the configured tenant.

    Args:
        tokens: Tokens for the two isolated test tenants.
        tmp_path: Directory of the licensed membership file.
    """
    members = tmp_path / "sp500.csv"
    members.write_text(
        "Symbol,Name,Exchange,Sector,Industry,Market Cap USD\n"
        "AAPL,Apple,nasdaq,Information Technology,,3000000000000\n"
        "BRK.B,Berkshire Hathaway,nyse,Financials,Insurance,\n",
        encoding="utf-8",
    )
    settings = dataclasses.replace(
        config.Settings(),
        dev_tokens=config.parse_dev_tokens(
            f"{tokens[0]}:tenant-01:user-01,{tokens[1]}:tenant-02:user-02"
        ),
        database_url="sqlite://",
        demo_only=True,
        sp500_overview_tenants=("tenant-01",),
        sp500_members_file=str(members),
    )
    container = bootstrap.build_container(settings)
    container.heatmap_sources = heatmap.HeatmapSources(
        sp500=licensed_sp500.LicensedSp500(members)
    )
    allowed = {"Authorization": f"Bearer {tokens[0]}"}
    denied = {"Authorization": f"Bearer {tokens[1]}"}
    url = "/v1/heatmap?type=stocks&dataset=us_sp500"
    with testclient.TestClient(
        bootstrap.create_application(container)
    ) as client:
        hidden = client.get("/v1/heatmap/catalog", headers=denied).json()
        row = next(row for row in hidden["datasets"] if row["id"] == "us_sp500")
        assert not row["available"]
        assert (
            row["reason"] == "S&P 500 overview is unavailable for this tenant"
        )
        assert hidden["defaults"]["stocks"] != "us_sp500"
        refused = client.get(url, headers=denied)
        assert refused.status_code == 403
        assert refused.json()["code"] == "FORBIDDEN"
        fallback = client.get("/v1/heatmap?type=stocks", headers=denied)
        assert fallback.status_code == 200
        assert fallback.json()["dataset"] != "us_sp500"

        visible = client.get("/v1/heatmap/catalog", headers=allowed).json()
        assert next(
            row["available"]
            for row in visible["datasets"]
            if row["id"] == "us_sp500"
        )
        assert visible["defaults"]["stocks"] == "us_sp500"
        response = client.get(url, headers=allowed)
        assert response.status_code == 200
        board = response.json()
        _validate("HeatmapSnapshot", board)
        assert board["universe_count"] == 2
        assert [tile["symbol"] for tile in board["tiles"]] == ["AAPL", "BRK.B"]
        assert board["tiles"][0]["metrics"]["market_cap"] == "3000000000000"
        assert any(
            row["source"] == "Licensed S&P 500 constituent file"
            for row in board["provenance"]
        )


def test_sp500_tenants_without_the_file_leave_the_public_board_open(
    tokens: tuple[str, str],
) -> None:
    """Without the licensed source the S&P 500 board is not gated.

    Args:
        tokens: Tokens for the two isolated test tenants.
    """
    settings = dataclasses.replace(
        config.Settings(),
        dev_tokens=config.parse_dev_tokens(
            f"{tokens[0]}:tenant-01:user-01,{tokens[1]}:tenant-02:user-02"
        ),
        database_url="sqlite://",
        demo_only=True,
        sp500_overview_tenants=("tenant-01",),
    )
    container = bootstrap.build_container(settings)
    with testclient.TestClient(
        bootstrap.create_application(container)
    ) as client:
        response = client.get(
            "/v1/heatmap?type=stocks&dataset=us_sp500",
            headers={"Authorization": f"Bearer {tokens[1]}"},
        )
    assert response.status_code == 200
    assert response.json()["dataset"] == "us_sp500"
