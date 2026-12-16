# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Integration tests for the Alpaca options and extended-hours routes.

The routes run over a mocked Alpaca transport (no live network): the
contract master list, the chain snapshots, the stock snapshots and the
trades window all answer from fixed payloads.
"""

from __future__ import annotations

from collections.abc import Callable
from collections.abc import Mapping
from typing import Any
from typing import TypeAlias

import fastapi
import httpx
import pytest
from fastapi import testclient

from joseph.api import deps
from joseph.api import errors as api_errors
from joseph.domain import clock as clock_lib
from joseph.domain import instruments
from joseph.market_data.adapters import alpaca
from joseph.market_data.adapters import http
from joseph.market_data.adapters.alpaca import options as option_rules
from joseph.market_data.app import us_markets
from joseph.platform import auth
from joseph.platform import config

_TOKEN = "***"
_HEADERS = {"Authorization": f"Bearer {_TOKEN}"}
"""Authenticated caller of the routes."""

_NOW_MS = alpaca.rfc3339_ms("2026-12-15T22:00:00Z")
"""Tuesday 17:00 New York (after the close, inside post-market)."""

_CONTRACTS_KEY = (
    f"{option_rules.TRADING_URL.removeprefix('https://')}/v2/options/contracts"
)
_DATA_HOST = alpaca.DATA_URL.removeprefix("https://")
_CHAIN_KEY = f"{_DATA_HOST}/v1beta1/options/snapshots/SPY"
_SNAPSHOTS_KEY = f"{_DATA_HOST}/v2/stocks/snapshots"
_TRADES_KEY = f"{_DATA_HOST}/v2/stocks/SPY/trades"

_Handler: TypeAlias = Callable[[httpx.Request], httpx.Response]
"""A MockTransport reply handler of one mocked path."""


def _master_row(
    symbol: str, expiry: str, side: str, strike: str, oi: str | None
) -> dict[str, Any]:
    """Builds one contract master-list row.

    Args:
        symbol: OCC contract symbol.
        expiry: Expiration date.
        side: ``call`` or ``put``.
        strike: Strike price text.
        oi: Open interest text, or ``None`` when unpublished.

    Returns:
        Contract master-list row.
    """
    row: dict[str, Any] = {
        "symbol": symbol,
        "expiration_date": expiry,
        "type": side,
        "strike_price": strike,
    }
    if oi is not None:
        row["open_interest"] = oi
    return row


def _chain_row(
    *,
    last: float | None = None,
    bid: float = 0.0,
    ask: float = 0.0,
    volume: int | None = None,
    iv: float | None = None,
) -> dict[str, Any]:
    """Builds one chain snapshot.

    Args:
        last: Latest trade price, omitted when ``None``.
        bid: Bid price (zero means no bid).
        ask: Ask price (zero means no ask).
        volume: Daily bar volume, omitted when ``None``.
        iv: Implied volatility, omitted when ``None``.

    Returns:
        Chain snapshot row.
    """
    row: dict[str, Any] = {}
    if last is not None:
        row["latestTrade"] = {"p": last, "t": "2026-12-15T21:09:10.4Z"}
    if bid or ask:
        row["latestQuote"] = {"bp": bid, "bs": 10, "ap": ask, "as": 10}
    if volume is not None:
        row["dailyBar"] = {
            "v": volume,
            "c": last or 1.0,
            "t": "2026-12-15T05:00:00Z",
        }
    if iv is not None:
        row["impliedVolatility"] = iv
    return row


def _underlying() -> dict[str, Any]:
    """Builds the stock snapshots reply of the underlying.

    Returns:
        Snapshots payload with SPY last 689.42 and close 697.43.
    """
    return {
        "snapshots": {
            "SPY": {
                "latestTrade": {"p": 689.42, "t": "2026-12-15T21:19:54Z"},
                "prevDailyBar": {"c": 697.43, "t": "2026-12-14T05:00:00Z"},
            }
        }
    }


def _dispatch(
    routes: Mapping[str, _Handler],
) -> _Handler:
    """Returns a transport handler dispatching on the request path.

    Args:
        routes: Reply handler per ``host+path``; unmocked paths 404.

    Returns:
        A MockTransport handler.
    """

    def handler(request: httpx.Request) -> httpx.Response:
        """Answers with the route of the request's ``host+path``.

        Args:
            request: Incoming HTTP request.

        Returns:
            The mocked response, or a 404 for an unmocked path.
        """
        key = f"{request.url.host}{request.url.path}"
        route = routes.get(key)
        if route is None:
            return httpx.Response(404, json={"error": f"unmocked {key}"})
        return route(request)

    return handler


def _service(handler: _Handler) -> us_markets.UsMarketsService:
    """Builds the service over one mocked Alpaca transport.

    Args:
        handler: Replies to serve on every Alpaca path.

    Returns:
        Service bound to a configured source and contracts client.
    """
    transport = httpx.AsyncClient(transport=httpx.MockTransport(handler))
    source = alpaca.AlpacaSource(
        alpaca.AlpacaConfig(key_id="kid", secret_key="sek"),
        http.VenueHttp(
            instruments.Venue.NASDAQ, alpaca.DATA_URL, client=transport
        ),
        http.VenueHttp(
            instruments.Venue.NASDAQ,
            alpaca.SYMDIR_URL,
            client=transport,
        ),
        clock_lib.ManualClock(_NOW_MS),
    )
    contracts = http.VenueHttp(
        instruments.Venue.NASDAQ, option_rules.TRADING_URL, client=transport
    )
    return us_markets.UsMarketsService(source, contracts)


def _app(service: us_markets.UsMarketsService) -> fastapi.FastAPI:
    """Builds a minimal app with the routes, auth and error rendering.

    Args:
        service: The service behind the routes.

    Returns:
        An app mounting the us-markets router.
    """
    app = fastapi.FastAPI()
    app.state.authenticator = auth.TokenAuthenticator(
        config.parse_dev_tokens(f"{_TOKEN}:tenant-a:user-a")
    )
    api_errors.install(app)
    app.include_router(us_markets.build_router(service, deps.get_principal))
    return app


def _chain_routes(
    contracts: dict[str, Any], chains: Mapping[str, dict[str, Any]]
) -> dict[str, _Handler]:
    """Builds the master-list and chain routes of the option routes.

    Args:
        contracts: Contract master-list payload.
        chains: Chain snapshots per expiration date.

    Returns:
        Routes for the contracts and chain endpoints.
    """
    return {
        _CONTRACTS_KEY: lambda request: httpx.Response(200, json=contracts),
        _CHAIN_KEY: lambda request: httpx.Response(
            200, json=chains[request.url.params["expiration_date"]]
        ),
        _SNAPSHOTS_KEY: lambda request: httpx.Response(200, json=_underlying()),
    }


_SPY_CONTRACTS = {
    "option_contracts": [
        _master_row("SPY261216C00550000", "2026-12-16", "call", "550", "10"),
        _master_row("SPY261216C00690000", "2026-12-16", "call", "690", "100"),
        _master_row("SPY261216P00680000", "2026-12-16", "put", "680", "50"),
    ]
}
_SPY_CHAINS = {
    "2026-12-16": {
        "snapshots": {
            "SPY261216C00550000": _chain_row(
                last=139.4, bid=138.85, ask=139.4, volume=500, iv=0.3372
            ),
            "SPY261216C00690000": _chain_row(ask=0.55),
            "SPY261216P00680000": _chain_row(last=0.35, volume=120),
        }
    }
}


def test_chain_serves_the_nearest_expiry() -> None:
    """The chain route merges the master list and sorts by strike."""
    app = _app(
        _service(_dispatch({**_chain_routes(_SPY_CONTRACTS, _SPY_CHAINS)}))
    )
    with testclient.TestClient(app) as conn:
        response = conn.get(
            "/v1/options/chain", params={"symbol": "spy"}, headers=_HEADERS
        )
    assert response.status_code == 200, response.text
    body = response.json()
    assert body["symbol"] == "SPY"
    assert body["requested_expiry"] == "2026-12-16"
    assert body["available_expiries"] == ["2026-12-16"]
    assert body["call_count"] == 2 and body["put_count"] == 1
    assert [row["strike"] for row in body["calls"]] == [550.0, 690.0]
    assert body["calls"][0]["open_interest"] == 10
    assert body["calls"][0]["in_the_money"] is True
    assert body["underlying_price"] == 689.42
    assert body["underlying_change_pct"] == -1.15
    assert body["source"] == "alpaca"


def test_chain_unknown_expiry_answers_404() -> None:
    """An expiry the master list lacks answers 404 naming the nearest."""
    app = _app(
        _service(_dispatch({**_chain_routes(_SPY_CONTRACTS, _SPY_CHAINS)}))
    )
    with testclient.TestClient(app) as conn:
        response = conn.get(
            "/v1/options/chain",
            params={"symbol": "SPY", "expiry": "2030-01-02"},
            headers=_HEADERS,
        )
    assert response.status_code == 404
    body = response.json()
    assert body["code"] == "NOT_FOUND"
    assert "2026-12-16" in body["message"]


def test_chain_contracts_rejection_answers_503() -> None:
    """A 403 on the master list answers 503 with the key hint."""
    routes = _chain_routes(_SPY_CONTRACTS, _SPY_CHAINS)
    routes[_CONTRACTS_KEY] = lambda request: httpx.Response(
        403, json={"message": "forbidden"}
    )
    app = _app(_service(_dispatch(routes)))
    with testclient.TestClient(app) as conn:
        response = conn.get(
            "/v1/options/chain", params={"symbol": "SPY"}, headers=_HEADERS
        )
    assert response.status_code == 503
    body = response.json()
    assert body["code"] == "VENUE_UNAVAILABLE"
    assert "check the Alpaca keys" in body["message"]


def test_unusual_activity_ranks_contracts() -> None:
    """The activity route ranks by volume over open interest."""
    contracts = {
        "option_contracts": [
            _master_row(
                "SPY261216C00550000", "2026-12-16", "call", "550", "10"
            ),
            _master_row("SPY261216P00680000", "2026-12-16", "put", "680", "50"),
            _master_row("SPY261223C00700000", "2026-12-23", "call", "700", "5"),
        ]
    }
    chains = {
        "2026-12-16": {
            "snapshots": {
                "SPY261216C00550000": _chain_row(last=55.4, volume=500),
                "SPY261216P00680000": _chain_row(last=0.35, volume=120),
            }
        },
        "2026-12-23": {
            "snapshots": {
                "SPY261223C00700000": _chain_row(last=11.7, volume=300),
            }
        },
    }
    routes = _chain_routes(contracts, chains)
    app = _app(_service(_dispatch(routes)))
    with testclient.TestClient(app) as conn:
        response = conn.get(
            "/v1/options/unusual-activity",
            params={
                "symbol": "SPY",
                "top_n": 5,
                "min_volume": 100,
                "expiries": 2,
            },
            headers=_HEADERS,
        )
    assert response.status_code == 200, response.text
    body = response.json()
    assert body["symbol"] == "SPY"
    assert body["expiries_scanned"] == ["2026-12-16", "2026-12-23"]
    assert body["total_call_volume"] == 800
    assert body["total_put_volume"] == 120
    assert body["put_call_volume_ratio"] == 0.15
    assert body["filter"] == {
        "min_volume": 100,
        "top_n": 5,
        "expiries_checked": 2,
    }
    ranked = body["unusual"]
    assert [row["contract_symbol"] for row in ranked] == [
        "SPY261223C00700000",
        "SPY261216C00550000",
        "SPY261216P00680000",
    ]
    assert ranked[0]["v_oi_ratio"] == 60.0
    assert ranked[0]["strike_vs_spot_pct"] == pytest.approx(1.53, abs=0.01)


def test_unusual_activity_without_contracts_answers_404() -> None:
    """An underlying the master list lacks answers 404."""
    routes = _chain_routes({"option_contracts": []}, {})
    app = _app(_service(_dispatch(routes)))
    with testclient.TestClient(app) as conn:
        response = conn.get(
            "/v1/options/unusual-activity",
            params={"symbol": "NOPE"},
            headers=_HEADERS,
        )
    assert response.status_code == 404
    body = response.json()
    assert body["code"] == "NOT_FOUND"
    assert "NOPE" in body["message"]


def test_unusual_activity_empty_chains_answer_422() -> None:
    """Contracts without any chain snapshot answer 422 MISSING_DATA."""
    contracts = {
        "option_contracts": [
            _master_row(
                "SPY261216C00550000", "2026-12-16", "call", "550", "10"
            ),
        ]
    }
    chains: dict[str, dict[str, Any]] = {"2026-12-16": {"snapshots": {}}}
    app = _app(_service(_dispatch(_chain_routes(contracts, chains))))
    with testclient.TestClient(app) as conn:
        response = conn.get(
            "/v1/options/unusual-activity",
            params={"symbol": "SPY"},
            headers=_HEADERS,
        )
    assert response.status_code == 422
    body = response.json()
    assert body["code"] == "MISSING_DATA"


def test_extended_hours_serves_the_sessions() -> None:
    """The quote route reports the post-close blocks of the session."""
    routes = {
        _SNAPSHOTS_KEY: lambda request: httpx.Response(
            200,
            json={
                "snapshots": {
                    "SPY": {
                        "latestTrade": {
                            "p": 687.661,
                            "t": "2026-12-16T00:59:59.744Z",
                        },
                        "dailyBar": {
                            "c": 688.57,
                            "t": "2026-12-15T05:00:00Z",
                        },
                        "prevDailyBar": {
                            "c": 697.43,
                            "t": "2026-12-14T05:00:00Z",
                        },
                    }
                }
            },
        ),
        _TRADES_KEY: lambda request: httpx.Response(
            200,
            json={
                "trades": [{"p": 702.22, "t": "2026-12-15T09:00:00.009177235Z"}]
            },
        ),
    }
    app = _app(_service(_dispatch(routes)))
    with testclient.TestClient(app) as conn:
        response = conn.get(
            "/v1/quotes/extended-hours",
            params={"symbol": "SPY"},
            headers=_HEADERS,
        )
    assert response.status_code == 200, response.text
    body = response.json()
    assert body["symbol"] == "SPY"
    assert body["currency"] == "USD"
    assert body["market_state"] == "POST"
    assert body["previous_close"] == 697.43
    assert body["regular"] == {
        "price": 688.57,
        "as_of_utc": "2026-12-15 21:00 UTC",
        "change_pct": -1.27,
    }
    assert body["pre_market"]["price"] == 702.22
    assert body["post_market"]["price"] == 687.661
    assert body["source"] == "alpaca"


def test_routes_require_the_bearer_token() -> None:
    """Every route answers 401 without the bearer token."""
    app = _app(_service(_dispatch({})))
    with testclient.TestClient(app) as conn:
        for path in (
            "/v1/options/chain",
            "/v1/options/unusual-activity",
            "/v1/quotes/extended-hours",
        ):
            response = conn.get(path, params={"symbol": "SPY"})
            assert response.status_code == 401, path
            assert response.json()["code"] == "UNAUTHENTICATED"


def test_routes_reject_malformed_queries() -> None:
    """Bad symbols, expiries and bounds answer 422 before Alpaca."""
    app = _app(_service(_dispatch({})))
    with testclient.TestClient(app, raise_server_exceptions=False) as conn:
        bad_symbol = conn.get(
            "/v1/options/chain",
            params={"symbol": "not a symbol!"},
            headers=_HEADERS,
        )
        assert bad_symbol.status_code == 422
        bad_expiry = conn.get(
            "/v1/options/chain",
            params={"symbol": "SPY", "expiry": "tomorrow"},
            headers=_HEADERS,
        )
        assert bad_expiry.status_code == 422
        bad_top_n = conn.get(
            "/v1/options/unusual-activity",
            params={"symbol": "SPY", "top_n": 0},
            headers=_HEADERS,
        )
        assert bad_top_n.status_code == 422
        missing = conn.get("/v1/options/chain", headers=_HEADERS)
        assert missing.status_code == 422


def test_routes_answer_503_without_a_us_venue() -> None:
    """The unbound service explains the missing US venue on every route."""
    app = _app(us_markets.UsMarketsService(None, None))
    with testclient.TestClient(app) as conn:
        for path in (
            "/v1/options/chain",
            "/v1/options/unusual-activity",
            "/v1/quotes/extended-hours",
        ):
            response = conn.get(
                path, params={"symbol": "SPY"}, headers=_HEADERS
            )
            assert response.status_code == 503, path
            body = response.json()
            assert body["code"] == "VENUE_UNAVAILABLE"
            assert "JOSEPH_ALPACA_KEY_ID" in body["message"]
