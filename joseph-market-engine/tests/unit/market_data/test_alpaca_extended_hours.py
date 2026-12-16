# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for the Alpaca extended-hours module."""

from __future__ import annotations

import datetime
import decimal
from collections.abc import Iterator
from typing import Any

import httpx
import pytest
import respx

from joseph.domain import clock as clock_lib
from joseph.domain import instruments
from joseph.domain import sessions
from joseph.market_data.adapters import alpaca
from joseph.market_data.adapters import http
from joseph.market_data.adapters.alpaca import extended_hours

_D = decimal.Decimal
_KEYS = alpaca.AlpacaConfig(key_id="kid", secret_key="sek")
_KEYS_SIP = alpaca.AlpacaConfig(
    key_id="kid", secret_key="sek", feed=alpaca.Feed.SIP
)
_TUE_17 = alpaca.rfc3339_ms("2026-12-15T22:00:00Z")
"""Tuesday 17:00 New York (after the close, inside post-market)."""
_TUE_10 = alpaca.rfc3339_ms("2026-12-15T15:00:00Z")
"""Tuesday 10:00 New York (regular session)."""
_TUE_05 = alpaca.rfc3339_ms("2026-12-15T10:00:00Z")
"""Tuesday 05:00 New York (pre-market)."""
_TUE_02 = alpaca.rfc3339_ms("2026-12-15T07:00:00Z")
"""Tuesday 02:00 New York (overnight; the day is still Monday)."""
_SAT_10 = alpaca.rfc3339_ms("2026-12-19T15:00:00Z")
"""Saturday 10:00 New York (the day is Friday)."""

_SNAPSHOTS_URL = "https://data.alpaca.markets/v2/stocks/snapshots"
_TRADES_URL = "https://data.alpaca.markets/v2/stocks/SPY/trades"
_BARS_URL = "https://data.alpaca.markets/v2/stocks/SPY/bars"


def _source(
    now_ms: int, cfg: alpaca.AlpacaConfig = _KEYS
) -> alpaca.AlpacaSource:
    """Builds a source over the respx-mocked Alpaca hosts.

    Args:
        now_ms: Clock instant the source reports.
        cfg: Alpaca configuration.

    Returns:
        Shared Alpaca state.
    """
    data = http.VenueHttp(
        instruments.Venue.NASDAQ,
        alpaca.DATA_URL,
        client=httpx.AsyncClient(),
        name="alpaca",
    )
    return alpaca.AlpacaSource(cfg, data, data, clock_lib.ManualClock(now_ms))


def _snapshot(
    *,
    last: dict[str, Any] | None = None,
    daily: dict[str, Any] | None = None,
    prev: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Builds the stock snapshots reply of SPY.

    Args:
        last: ``latestTrade`` row, omitted when ``None``.
        daily: ``dailyBar`` row, omitted when ``None``.
        prev: ``prevDailyBar`` row, omitted when ``None``.

    Returns:
        Snapshots payload.
    """
    row: dict[str, Any] = {}
    if last is not None:
        row["latestTrade"] = last
    if daily is not None:
        row["dailyBar"] = daily
    if prev is not None:
        row["prevDailyBar"] = prev
    return {"snapshots": {"SPY": row}}


def _trade_route(api: respx.Router, *pages: list[dict[str, Any]]) -> None:
    """Mocks the trades endpoint with one page per requested window.

    Args:
        api: Router serving the hosts.
        *pages: ``trades`` payloads, one per request.
    """
    api.get(_TRADES_URL).mock(
        side_effect=[
            httpx.Response(200, json={"trades": page}) for page in pages
        ]
    )


def _calls(api: respx.Router, path: str) -> list[Any]:
    """Returns the recorded calls of one path.

    Args:
        api: Router serving the hosts.
        path: Request path to filter by.

    Returns:
        Calls in request order.
    """
    return [call for call in api.calls if call.request.url.path == path]


@pytest.fixture
def api() -> Iterator[respx.Router]:
    """Serves the mocked Alpaca hosts.

    Yields:
        The respx router.
    """
    with respx.mock(assert_all_called=False) as router:
        yield router


async def test_extended_hours_after_the_close(api: respx.Router) -> None:
    """Post-market reports the daily close as the regular price."""
    api.get(_SNAPSHOTS_URL).mock(
        return_value=httpx.Response(
            200,
            json=_snapshot(
                last={"p": 687.661, "t": "2026-12-16T00:59:59.744Z"},
                daily={"c": 688.57, "t": "2026-12-15T05:00:00Z"},
                prev={"c": 697.43, "t": "2026-12-14T05:00:00Z"},
            ),
        )
    )
    _trade_route(
        api,
        [{"p": 702.22, "t": "2026-12-15T09:00:00.009177235Z"}],
    )
    result = await extended_hours.extended_hours(_source(_TUE_17), "SPY")
    assert result["symbol"] == "SPY"
    assert result["currency"] == "USD"
    assert result["exchange"] is None
    assert result["source"] == "alpaca"
    assert result["market_state"] == "POST"
    assert result["previous_close"] == 697.43
    assert result["pre_market"] == {
        "price": 702.22,
        "as_of_utc": "2026-12-15 09:00 UTC",
        "change_vs_previous_close_pct": 0.69,
        "reference_close": 697.43,
    }
    # The regular price is the daily bar's close, not the post print.
    assert result["regular"] == {
        "price": 688.57,
        "as_of_utc": "2026-12-15 21:00 UTC",
        "change_pct": -1.27,
    }
    # The overnight latestTrade falls inside the post window and answers
    # it directly, so only the pre-market window costs a trades request.
    assert result["post_market"] == {
        "price": 687.661,
        "as_of_utc": "2026-12-16 00:59 UTC",
        "change_vs_regular_close_pct": -0.13,
    }
    trades = _calls(api, "/v2/stocks/SPY/trades")
    assert len(trades) == 1
    assert trades[0].request.url.params["start"] == ("2026-12-15T09:00:00.000Z")
    assert trades[0].request.url.params["end"] == ("2026-12-15T14:29:59.999Z")
    assert trades[0].request.url.params["feed"] == "sip"
    assert trades[0].request.url.params["sort"] == "desc"
    snapshot_feed = _calls(api, "/v2/stocks/snapshots")[0]
    assert snapshot_feed.request.url.params["feed"] == "delayed_sip"


async def test_extended_hours_post_fallback_query(api: respx.Router) -> None:
    """When the latest print is a regular one, the window query answers."""
    api.get(_SNAPSHOTS_URL).mock(
        return_value=httpx.Response(
            200,
            json=_snapshot(
                last={"p": 690.1, "t": "2026-12-15T14:59:58Z"},
                daily={"c": 688.57, "t": "2026-12-15T05:00:00Z"},
                prev={"c": 697.43, "t": "2026-12-14T05:00:00Z"},
            ),
        )
    )
    _trade_route(
        api,
        [{"p": 702.22, "t": "2026-12-15T09:00:00.009177235Z"}],
        [{"p": 689.0, "t": "2026-12-15T21:30:00Z"}],
    )
    result = await extended_hours.extended_hours(_source(_TUE_17), "SPY")
    assert result["post_market"] == {
        "price": 689.0,
        "as_of_utc": "2026-12-15 21:30 UTC",
        "change_vs_regular_close_pct": 0.06,
    }
    trades = _calls(api, "/v2/stocks/SPY/trades")
    assert len(trades) == 2
    # The post window starts one minute after the close (the cross is not
    # an after-hours print) and ends _GUARD_MS behind the clock.
    assert trades[1].request.url.params["start"] == ("2026-12-15T21:01:00.000Z")
    assert trades[1].request.url.params["end"] == ("2026-12-15T21:39:59.999Z")


async def test_extended_hours_intraday_uses_the_live_last(
    api: respx.Router,
) -> None:
    """During the session the regular price is the live last, no post."""
    api.get(_SNAPSHOTS_URL).mock(
        return_value=httpx.Response(
            200,
            json=_snapshot(
                last={"p": 690.1, "t": "2026-12-15T14:59:58.5Z"},
                daily={"c": 690.0, "t": "2026-12-15T05:00:00Z"},
                prev={"c": 697.43, "t": "2026-12-14T05:00:00Z"},
            ),
        )
    )
    _trade_route(api, [{"p": 701.0, "t": "2026-12-15T09:15:00Z"}])
    result = await extended_hours.extended_hours(_source(_TUE_10), "SPY")
    assert result["market_state"] == "REGULAR"
    assert result["regular"] == {
        "price": 690.1,
        "as_of_utc": "2026-12-15 14:59 UTC",
        "change_pct": -1.05,
    }
    assert result["post_market"] is None
    assert result["pre_market"]["price"] == 701.0
    # The post window is inverted during the session: one trades call.
    assert len(_calls(api, "/v2/stocks/SPY/trades")) == 1


async def test_extended_hours_premarket_has_no_regular_yet(
    api: respx.Router,
) -> None:
    """Before the open the regular block waits for the session."""
    api.get(_SNAPSHOTS_URL).mock(
        return_value=httpx.Response(
            200,
            json=_snapshot(
                last={"p": 697.5, "t": "2026-12-14T21:19:54Z"},
                prev={"c": 697.43, "t": "2026-12-14T05:00:00Z"},
            ),
        )
    )
    _trade_route(api, [{"p": 698.9, "t": "2026-12-15T09:05:00Z"}])
    result = await extended_hours.extended_hours(_source(_TUE_05), "SPY")
    assert result["market_state"] == "PRE"
    assert result["regular"] is None
    assert result["post_market"] is None
    assert result["pre_market"] == {
        "price": 698.9,
        "as_of_utc": "2026-12-15 09:05 UTC",
        "change_vs_previous_close_pct": 0.21,
        "reference_close": 697.43,
    }
    assert len(_calls(api, "/v2/stocks/SPY/trades")) == 1


async def test_extended_hours_weekend_reads_daily_bars(
    api: respx.Router,
) -> None:
    """A past trading day takes its closes from the daily bars."""
    api.get(_SNAPSHOTS_URL).mock(
        return_value=httpx.Response(
            200,
            json=_snapshot(
                last={"p": 688.57, "t": "2026-12-18T21:00:00Z"},
                prev={"c": 690.0, "t": "2026-12-17T05:00:00Z"},
            ),
        )
    )
    api.get(_BARS_URL).mock(
        return_value=httpx.Response(
            200,
            json={
                "bars": [
                    {"t": "2026-12-17T05:00:00Z", "c": 690.0},
                    {"t": "2026-12-18T05:00:00Z", "c": 688.57},
                ],
            },
        )
    )
    _trade_route(
        api,
        [{"p": 692.0, "t": "2026-12-18T09:10:00Z"}],
        [{"p": 687.0, "t": "2026-12-18T22:30:00Z"}],
    )
    result = await extended_hours.extended_hours(_source(_SAT_10), "SPY")
    assert result["market_state"] == "CLOSED"
    assert result["previous_close"] == 690.0
    assert result["regular"] == {
        "price": 688.57,
        "as_of_utc": "2026-12-18 21:00 UTC",
        "change_pct": -0.21,
    }
    assert result["pre_market"]["change_vs_previous_close_pct"] == 0.29
    assert result["post_market"]["change_vs_regular_close_pct"] == -0.23
    bars = _calls(api, "/v2/stocks/SPY/bars")
    assert bars[0].request.url.params["feed"] == "iex"
    assert bars[0].request.url.params["start"] == "2026-12-08"
    assert bars[0].request.url.params["end"] == "2026-12-18"


async def test_extended_hours_without_pre_prints(api: respx.Router) -> None:
    """An empty pre-market window leaves the block null."""
    api.get(_SNAPSHOTS_URL).mock(
        return_value=httpx.Response(
            200,
            json=_snapshot(
                daily={"c": 688.57, "t": "2026-12-15T05:00:00Z"},
                prev={"c": 697.43, "t": "2026-12-14T05:00:00Z"},
            ),
        )
    )
    _trade_route(api, [], [{"p": 689.0, "t": "2026-12-15T21:30:00Z"}])
    result = await extended_hours.extended_hours(_source(_TUE_17), "SPY")
    assert result["pre_market"] is None
    assert result["post_market"]["price"] == 689.0
    assert result["regular"]["price"] == 688.57


async def test_extended_hours_sip_config_asks_for_sip(
    api: respx.Router,
) -> None:
    """A paid SIP configuration reads consolidated snapshots and bars."""
    api.get(_SNAPSHOTS_URL).mock(
        return_value=httpx.Response(
            200,
            json=_snapshot(
                last={"p": 688.57, "t": "2026-12-18T21:00:00Z"},
                prev={"c": 690.0, "t": "2026-12-17T05:00:00Z"},
            ),
        )
    )
    api.get(_BARS_URL).mock(
        return_value=httpx.Response(
            200,
            json={
                "bars": [
                    {"t": "2026-12-17T05:00:00Z", "c": 690.0},
                    {"t": "2026-12-18T05:00:00Z", "c": 688.57},
                ],
            },
        )
    )
    _trade_route(
        api,
        [{"p": 692.0, "t": "2026-12-18T09:10:00Z"}],
        [{"p": 687.0, "t": "2026-12-18T22:30:00Z"}],
    )
    await extended_hours.extended_hours(_source(_SAT_10, _KEYS_SIP), "SPY")
    assert (
        _calls(api, "/v2/stocks/snapshots")[0].request.url.params["feed"]
        == "sip"
    )
    assert (
        _calls(api, "/v2/stocks/SPY/bars")[0].request.url.params["feed"]
        == "sip"
    )


def test_change_pct_edges() -> None:
    """Missing prices and a zero reference yield no percentage."""
    assert extended_hours._change_pct(None, _D("5")) is None
    assert extended_hours._change_pct(_D("5"), None) is None
    assert extended_hours._change_pct(_D("5"), _D("0")) is None
    assert extended_hours._change_pct(_D("105"), _D("100")) == 5.0


def test_trading_day_picks_the_right_session() -> None:
    """The described day is today from 04:00, else the newest session."""
    monday = datetime.date(2026, 12, 14)
    friday = datetime.date(2026, 12, 18)
    tuesday = datetime.date(2026, 12, 15)
    saturday = datetime.date(2026, 12, 19)
    assert extended_hours._trading_day(_TUE_02, tuesday) == (
        monday,
        sessions.XNYS.session(monday),
    )
    assert extended_hours._trading_day(_TUE_05, tuesday)[0] == tuesday
    assert extended_hours._trading_day(_SAT_10, saturday)[0] == friday


def test_fmt_time_matches_tradingmcp() -> None:
    """Timestamps format the way the Yahoo port published them."""
    stamp = alpaca.rfc3339_ms("2026-12-15T21:19:54.854Z")
    assert extended_hours._fmt_time(stamp) == "2026-12-15 21:19 UTC"
