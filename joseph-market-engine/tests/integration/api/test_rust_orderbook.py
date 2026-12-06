# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Checks the Rust order-book golden against the contract and Python output."""

import json
import pathlib
from collections.abc import Callable
from typing import Any
from typing import cast

import respx
from fastapi import testclient

from joseph import bootstrap
from joseph.domain import clock
from joseph.platform import config

_GOLDEN = (
    pathlib.Path(__file__).resolve().parents[4]
    / "crates/market-engine/fixtures/orderbook-v1.json"
)


def test_rust_orderbook_matches_contract_and_python(
    crypto_routes: Callable[[respx.Router], None],
    contract_validate: Callable[[str, str, object], None],
) -> None:
    """Validates the Rust book and stream envelope and compares Python.

    The golden is the Rust `/v1/market/orderbook` response for the captured
    Hyperliquid `l2Book` at depth 5 (see `crates/market-engine/tests/
    order_books.rs`).

    Args:
        crypto_routes: Installer of native fixture routes.
        contract_validate: Contract schema validator.

    Returns:
        None. Checks the schemas and equality with the Python serializer.
    """
    rust = cast(dict[str, Any], json.loads(_GOLDEN.read_text()))
    contract_validate("market.schema.json", "OrderBook", rust)
    contract_validate(
        "stream.schema.json",
        "StreamEnvelope",
        {
            "type": "orderbook.updated",
            "event_id": "rust-market-1",
            "schema_version": 1,
            "sequence": 1,
            "event_ts_ms": rust["received_at_ms"],
            "correlation_id": None,
            "channel": "orderbook:hyperliquid:perp:BTC",
            "payload": rust,
        },
    )
    contract_validate(
        "stream.schema.json",
        "ClientMessage",
        {
            "action": "subscribe",
            "channels": [
                {
                    "channel": "orderbook",
                    "instrument_id": "hyperliquid:perp:BTC",
                }
            ],
        },
    )
    settings = config.Settings.from_env(
        {
            "JOSEPH_ENABLED_VENUES": "hyperliquid",
            "JOSEPH_DATABASE_URL": "sqlite://",
            "JOSEPH_TRADE_RECORDING": "false",
            # The golden is a REST book; no live book connection offline.
            "JOSEPH_ORDERBOOK_IDLE_S": "0",
        }
    )
    with respx.mock(assert_all_called=False) as routes:
        crypto_routes(routes)
        container = bootstrap.build_container(
            settings, clock=clock.ManualClock(rust["received_at_ms"])
        )
        with testclient.TestClient(
            bootstrap.create_application(container)
        ) as client:
            response = client.get(
                "/v1/market/orderbook",
                params={"instrument_id": "hyperliquid:perp:BTC", "depth": 5},
            )
    assert response.status_code == 200
    assert response.json() == rust
