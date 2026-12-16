# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for the Alpaca option chain and unusual-activity modules."""

from __future__ import annotations

import datetime
import decimal
from collections.abc import Iterator
from typing import Any

import httpx
import pytest
import respx

from joseph.domain import clock as clock_lib
from joseph.domain import errors
from joseph.domain import instruments
from joseph.market_data.adapters import alpaca
from joseph.market_data.adapters import http
from joseph.market_data.adapters.alpaca import options

_D = decimal.Decimal
_KEYS = alpaca.AlpacaConfig(key_id="kid", secret_key="sek")
_NOW = alpaca.rfc3339_ms("2026-12-15T22:00:00Z")
"""Tuesday 17:00 New York, the probe day of 2026-12-15."""

_CHAIN_URL = "https://data.alpaca.markets/v1beta1/options/snapshots/SPY"
_CONTRACTS_URL = "https://paper-api.alpaca.markets/v2/options/contracts"
_SNAPSHOTS_URL = "https://data.alpaca.markets/v2/stocks/snapshots"


def _source(now_ms: int = _NOW) -> alpaca.AlpacaSource:
    """Builds a source over the respx-mocked Alpaca hosts.

    Args:
        now_ms: Clock instant the source reports.

    Returns:
        Shared Alpaca state with the test credentials.
    """
    data = http.VenueHttp(
        instruments.Venue.NASDAQ,
        alpaca.DATA_URL,
        client=httpx.AsyncClient(),
        name="alpaca",
    )
    return alpaca.AlpacaSource(_KEYS, data, data, clock_lib.ManualClock(now_ms))


def _contracts_client() -> http.VenueHttp:
    """Builds the trading API client for the contract master list.

    Returns:
        Venue client bound to ``options.TRADING_URL``.
    """
    return http.VenueHttp(
        instruments.Venue.NASDAQ,
        options.TRADING_URL,
        client=httpx.AsyncClient(),
        name="alpaca",
    )


def _master_row(
    symbol: str, expiry: str, side: str, strike: str, oi: str | None
) -> dict[str, Any]:
    """Builds one master-list contract row.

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


def _underlying(body: dict[str, Any] | None = None) -> dict[str, Any]:
    """Builds the stock snapshots reply of the underlying.

    Args:
        body: Optional replacement body.

    Returns:
        Snapshots payload with SPY last 689.42 and close 697.43.
    """
    if body is not None:
        return body
    return {
        "snapshots": {
            "SPY": {
                "latestTrade": {"p": 689.42, "t": "2026-12-15T21:19:54Z"},
                "prevDailyBar": {"c": 697.43, "t": "2026-12-14T05:00:00Z"},
            }
        }
    }


@pytest.fixture
def api() -> Iterator[respx.Router]:
    """Serves the mocked Alpaca hosts.

    Yields:
        The respx router.
    """
    with respx.mock(assert_all_called=False) as router:
        yield router


def _route_chain(api: respx.Router, *pages: dict[str, Any]) -> respx.Route:
    """Mocks the chain endpoint with one response per page.

    Args:
        api: Router serving the hosts.
        *pages: Chain payloads, one per request.

    Returns:
        The mocked route.
    """
    return api.get(_CHAIN_URL).mock(
        side_effect=[httpx.Response(200, json=page) for page in pages]
    )


async def test_option_chain_nearest_expiry_merges_open_interest(
    api: respx.Router,
) -> None:
    """The chain merges master-list open interest and computes ITM."""
    api.get(_CONTRACTS_URL).mock(
        side_effect=[
            httpx.Response(
                200,
                json={
                    "option_contracts": [
                        _master_row(
                            "SPY261216C00550000",
                            "2026-12-16",
                            "call",
                            "550",
                            "10",
                        ),
                        _master_row(
                            "SPY261216C00690000",
                            "2026-12-16",
                            "call",
                            "690",
                            "100",
                        ),
                        _master_row(
                            "SPY261216P00680000",
                            "2026-12-16",
                            "put",
                            "680",
                            "50",
                        ),
                    ],
                    "next_page_token": "p2",
                },
            ),
            httpx.Response(
                200,
                json={
                    "option_contracts": [
                        _master_row(
                            "SPY261216P00695000",
                            "2026-12-16",
                            "put",
                            "695",
                            None,
                        ),
                        _master_row(
                            "SPY261223C00700000",
                            "2026-12-23",
                            "call",
                            "700",
                            "5",
                        ),
                    ],
                },
            ),
        ]
    )
    _route_chain(
        api,
        {
            "snapshots": {
                "SPY261216C00550000": _chain_row(
                    last=139.4,
                    bid=138.85,
                    ask=139.4,
                    volume=500,
                    iv=0.3372405712,
                ),
                "SPY261216C00690000": _chain_row(bid=0.0, ask=0.55),
                "SPY261216P00680000": _chain_row(last=0.35, volume=120),
                "SPY261216P00695000": _chain_row(bid=8.2, ask=8.6, volume=0),
            },
        },
    )
    api.get(_SNAPSHOTS_URL).mock(
        return_value=httpx.Response(200, json=_underlying())
    )
    result = await options.option_chain(_source(), _contracts_client(), "spy")
    assert result["symbol"] == "SPY"
    assert result["requested_expiry"] == "2026-12-16"
    assert result["available_expiries"] == ["2026-12-16", "2026-12-23"]
    assert result["call_count"] == 2 and result["put_count"] == 2
    assert result["underlying_price"] == 689.42
    assert result["underlying_change_pct"] == -1.15
    assert result["source"] == "alpaca"
    calls = result["calls"]
    assert [row["strike"] for row in calls] == [550.0, 690.0]
    deep = calls[0]
    assert deep["side"] == "call"
    assert deep["last_price"] == 139.4
    assert deep["bid"] == 138.85 and deep["ask"] == 139.4
    assert deep["volume"] == 500 and deep["open_interest"] == 10
    assert deep["implied_volatility"] == 0.3372
    assert deep["in_the_money"] is True
    assert deep["expiration"] == "2026-12-16"
    far_call = calls[1]
    assert far_call["last_price"] is None
    assert far_call["bid"] is None and far_call["ask"] == 0.55
    assert far_call["volume"] == 0 and far_call["open_interest"] == 100
    assert far_call["implied_volatility"] is None
    assert far_call["in_the_money"] is False
    puts = result["puts"]
    assert [row["strike"] for row in puts] == [680.0, 695.0]
    assert puts[0]["open_interest"] == 50
    assert puts[0]["in_the_money"] is False
    assert puts[1]["open_interest"] is None
    assert puts[1]["in_the_money"] is True
    contracts_calls = [
        call
        for call in api.calls
        if call.request.url.path == "/v2/options/contracts"
    ]
    params = contracts_calls[0].request.url.params
    assert params["expiration_date_gte"] == "2026-12-15"
    assert params["underlying_symbols"] == "SPY"
    assert contracts_calls[0].request.headers["APCA-API-KEY-ID"] == "kid"
    snapshot_calls = [
        call
        for call in api.calls
        if call.request.url.path == "/v2/stocks/snapshots"
    ]
    snapshot_feed = snapshot_calls[0].request.url.params["feed"]
    assert snapshot_feed == "iex"


async def test_option_chain_unknown_expiry_raises(api: respx.Router) -> None:
    """An expiry the underlying lacks raises with the nearest listed."""
    api.get(_CONTRACTS_URL).mock(
        return_value=httpx.Response(
            200,
            json={
                "option_contracts": [
                    _master_row(
                        "SPY261216C00550000", "2026-12-16", "call", "550", "10"
                    ),
                ],
            },
        )
    )
    with pytest.raises(errors.NotFoundError, match="not available"):
        await options.option_chain(
            _source(), _contracts_client(), "SPY", "2027-01-15"
        )


async def test_option_chain_empty_expiry_gets_a_note(api: respx.Router) -> None:
    """An expiry without contracts returns the note instead of lists."""
    api.get(_CONTRACTS_URL).mock(
        return_value=httpx.Response(
            200,
            json={
                "option_contracts": [
                    _master_row(
                        "SPY261216C00550000", "2026-12-16", "call", "550", "10"
                    ),
                ],
            },
        )
    )
    _route_chain(api, {"snapshots": {}})
    api.get(_SNAPSHOTS_URL).mock(
        return_value=httpx.Response(200, json=_underlying())
    )
    result = await options.option_chain(
        _source(), _contracts_client(), "SPY", "2026-12-16"
    )
    assert result["calls"] == [] and result["puts"] == []
    assert result["note"] == "no contracts returned for this expiry"


async def test_unusual_activity_ranks_filters_and_aggregates(
    api: respx.Router,
) -> None:
    """Ranking filters noise, keeps zero-OI strikes and sums volumes."""
    api.get(_CONTRACTS_URL).mock(
        return_value=httpx.Response(
            200,
            json={
                "option_contracts": [
                    _master_row(
                        "SPY261216C00550000", "2026-12-16", "call", "550", "10"
                    ),
                    _master_row(
                        "SPY261216C00690000", "2026-12-16", "call", "690", "0"
                    ),
                    _master_row(
                        "SPY261216C00610000", "2026-12-16", "call", "610", "2"
                    ),
                    _master_row(
                        "SPY261216P00680000", "2026-12-16", "put", "680", "5"
                    ),
                    _master_row(
                        "SPY261216P00695000", "2026-12-16", "put", "695", None
                    ),
                    _master_row(
                        "SPY261223C00600000", "2026-12-23", "call", "600", "100"
                    ),
                ],
            },
        )
    )
    _route_chain(
        api,
        {
            "snapshots": {
                "SPY261216C00550000": _chain_row(volume=500),
                "SPY261216C00690000": _chain_row(volume=300),
                "SPY261216C00610000": _chain_row(volume=100),
                "SPY261216P00680000": _chain_row(volume=50),
                "SPY261216P00695000": _chain_row(volume=200),
            },
        },
        {
            "snapshots": {"SPY261223C00600000": _chain_row(volume=1000)},
        },
        # The stricter second call scans the same two expiries again.
        {
            "snapshots": {
                "SPY261216C00550000": _chain_row(volume=500),
                "SPY261216C00690000": _chain_row(volume=300),
                "SPY261216C00610000": _chain_row(volume=100),
                "SPY261216P00680000": _chain_row(volume=50),
                "SPY261216P00695000": _chain_row(volume=200),
            },
        },
        {
            "snapshots": {"SPY261223C00600000": _chain_row(volume=1000)},
        },
    )
    api.get(_SNAPSHOTS_URL).mock(
        return_value=httpx.Response(200, json=_underlying())
    )
    result = await options.unusual_options_activity(
        _source(), _contracts_client(), "SPY"
    )
    assert result["expiries_scanned"] == ["2026-12-16", "2026-12-23"]
    assert result["total_call_volume"] == 1900
    assert result["total_put_volume"] == 250
    assert result["put_call_volume_ratio"] == 0.13
    assert result["filter"] == {
        "min_volume": 100,
        "top_n": 10,
        "expiries_checked": 2,
    }
    unusual = result["unusual"]
    # C690 leads on 300/1; the 50.0 ties order by volume (550 before 610).
    assert [row["contract_symbol"] for row in unusual] == [
        "SPY261216C00690000",
        "SPY261216C00550000",
        "SPY261216C00610000",
        "SPY261223C00600000",
    ]
    assert unusual[0]["v_oi_ratio"] == 300.0
    assert unusual[1]["v_oi_ratio"] == 50.0
    assert unusual[1]["strike_vs_spot_pct"] == -20.22
    assert unusual[0]["strike_vs_spot_pct"] == 0.08
    # P680 (volume 50) is below the floor; P695 lacks open interest.
    assert result["total_put_volume"] == 250
    stricter = await options.unusual_options_activity(
        _source(), _contracts_client(), "SPY", min_volume=200
    )
    # C610 (volume 100) drops below the floor; C550 (500) stays.
    assert [row["contract_symbol"] for row in stricter["unusual"]] == [
        "SPY261216C00690000",
        "SPY261216C00550000",
        "SPY261223C00600000",
    ]


async def test_unusual_activity_skips_broken_expiry(
    api: respx.Router,
) -> None:
    """A rejected expiry is skipped instead of failing the call."""
    api.get(_CONTRACTS_URL).mock(
        return_value=httpx.Response(
            200,
            json={
                "option_contracts": [
                    _master_row(
                        "SPY261216C00550000", "2026-12-16", "call", "550", "10"
                    ),
                    _master_row(
                        "SPY261223C00600000", "2026-12-23", "call", "600", "100"
                    ),
                ],
            },
        )
    )
    api.get(_SNAPSHOTS_URL).mock(
        return_value=httpx.Response(200, json=_underlying())
    )
    # The first chain request fails outright (HTTP 403), the second serves.
    api.get(_CHAIN_URL).mock(
        side_effect=[
            httpx.Response(403),
            httpx.Response(
                200,
                json={
                    "snapshots": {
                        "SPY261223C00600000": {"dailyBar": {"v": 1000}},
                    },
                },
            ),
        ]
    )
    result = await options.unusual_options_activity(
        _source(), _contracts_client(), "SPY"
    )
    assert result["expiries_scanned"] == ["2026-12-23"]
    assert result["filter"]["expiries_checked"] == 1
    assert result["unusual"][0]["contract_symbol"] == "SPY261223C00600000"


async def test_contracts_403_maps_to_a_key_hint(api: respx.Router) -> None:
    """A rejected master-list read explains the keys, like the data host."""
    api.get(_CONTRACTS_URL).mock(return_value=httpx.Response(403))
    with pytest.raises(
        errors.VenueUnavailableError, match="check the Alpaca keys"
    ):
        await options.option_chain(_source(), _contracts_client(), "SPY")


@pytest.mark.parametrize(
    ("text", "expected"),
    [
        (
            "SPY261216C00600000",
            (datetime.date(2026, 12, 16), "call", _D("600")),
        ),
        (
            "spy261216p00055000",
            (datetime.date(2026, 12, 16), "put", _D("55")),
        ),
        ("SPY261316C00600000", None),
        ("AAPL", None),
        ("", None),
    ],
)
def test_parse_contract_symbol(
    text: str,
    expected: tuple[datetime.date, str, decimal.Decimal] | None,
) -> None:
    """OCC symbols parse into expiry, side and strike; junk returns None."""
    assert options.parse_contract_symbol(text) == expected
