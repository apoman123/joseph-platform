# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Checks the Rust candle transport through the existing Market API."""

import json
from collections.abc import Callable
from pathlib import Path
from typing import Any
from typing import cast

import httpx
import pytest
import respx
from fastapi import testclient

from joseph import bootstrap
from joseph.domain import clock
from joseph.platform import config

_RUST_URL = "http://rust-binance.test"
_SERIES = "binance:perp:BTCUSDT"
_GOLDEN = (
    Path(__file__).resolve().parents[4]
    / "crates/market-engine/fixtures/perpetual-5m-v1.json"
)


@pytest.mark.parametrize("synthetic", [False, True])
def test_rust_binance_through_market_api(
    crypto_routes: Callable[[respx.Router], None],
    synthetic: bool,
) -> None:
    """Checks parity when selected and rejects synthetic data as live.

    Args:
        crypto_routes: Installer of native fixture routes.
        synthetic: Whether the Rust service answers with DEMO data.

    Returns:
        None. Checks the v1 response and bypass of native kline HTTP.
    """
    expected = cast(dict[str, Any], json.loads(_GOLDEN.read_text()))
    batch = dict(expected)
    if synthetic:
        batch.update(source="mock.rest", feed_state="DEMO")
    settings = config.Settings.from_env(
        {
            "JOSEPH_ENABLED_VENUES": "binance",
            "JOSEPH_DATABASE_URL": "sqlite://",
            "JOSEPH_RUST_MARKET_URL": _RUST_URL,
            "JOSEPH_TRADE_RECORDING": "false",
        }
    )
    with respx.mock(assert_all_called=False) as routes:
        crypto_routes(routes)
        rust_history = routes.get(f"{_RUST_URL}/v1/candles").mock(
            return_value=httpx.Response(200, json=batch)
        )
        container = bootstrap.build_container(
            settings, clock=clock.ManualClock(expected["as_of_ms"])
        )
        with testclient.TestClient(
            bootstrap.create_application(container)
        ) as client:
            response = client.get(
                "/v1/candles",
                params={
                    "instrument_id": _SERIES,
                    "tf": "5m",
                    "from_ms": 1_795_276_800_000,
                    "to_ms": 1_795_277_700_000,
                    "limit": 3,
                },
            )
        assert rust_history.called
        assert rust_history.calls.last.request.url.params["instrument_id"] == (
            _SERIES
        )
        assert all(
            call.request.url.path != "/fapi/v1/klines" for call in routes.calls
        )
    if synthetic:
        assert response.status_code == 503
        assert response.json()["code"] == "VENUE_UNAVAILABLE"
    else:
        assert response.status_code == 200
        assert response.json() == expected
