# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for the Rust Market helper's private overview adapters."""

from __future__ import annotations

import copy
from typing import Any

import httpx
import pytest

from joseph.domain import errors
from joseph.domain import instruments
from joseph.market_data.adapters import http
from joseph.market_data.adapters import rust_nifty_overview
from joseph.market_data.adapters import rust_sp500_overview
from joseph.market_data.adapters import rust_spot_overview

_ORIGIN = "http://127.0.0.1:8040"
_NOW = 1_795_277_530_000


def _client(status: int, body: object, origin: str = _ORIGIN) -> http.VenueHttp:
    """Builds a helper client whose every request gets one fixed answer.

    Args:
        status: HTTP status of the answer.
        body: JSON body of the answer.
        origin: Base URL of the client.

    Returns:
        Client backed by an in-memory transport.
    """

    def answer(request: httpx.Request) -> httpx.Response:
        """Returns the fixed answer.

        Args:
            request: Request (ignored).

        Returns:
            The response.
        """
        del request
        return httpx.Response(status, json=body)

    return http.VenueHttp(
        instruments.Venue.BINANCE,
        origin,
        client=httpx.AsyncClient(transport=httpx.MockTransport(answer)),
    )


def _spot_row(symbol: str = "BTCUSDT", base: str = "BTC") -> dict[str, Any]:
    """Builds a valid spot board row.

    Args:
        symbol: Venue symbol.
        base: Base asset.

    Returns:
        The row.
    """
    return {
        "symbol": symbol,
        "base_asset": base,
        "price": "300.5",
        "quote_volume_24h": "123456.78",
        "as_of_ms": _NOW,
        "returns": {"change_1d": "2.4"},
        "spark": ["290", "300.5"],
        "history_error": None,
    }


def _spot_board(rows: list[dict[str, Any]], universe: int) -> dict[str, Any]:
    """Builds a spot board.

    Args:
        rows: Board rows.
        universe: Eligible markets before the row limit.

    Returns:
        The board.
    """
    return {"universe_count": universe, "as_of_ms": _NOW, "rows": rows}


def _nifty_row(symbol: str = "AAA") -> dict[str, Any]:
    """Builds a valid NIFTY board row.

    Args:
        symbol: NSE symbol.

    Returns:
        The row.
    """
    return {
        "symbol": symbol,
        "name": symbol,
        "industry": "Financial Services",
        "price": "100.5",
        "market_cap": "1000",
        "as_of_ms": _NOW,
        "returns": {"change_1d": "0.5"},
        "spark": ["99", "100.5"],
        "source_error": None,
    }


def _nifty_board(rows: list[dict[str, Any]], universe: int) -> dict[str, Any]:
    """Builds a NIFTY board.

    Args:
        rows: Board rows.
        universe: Members in the configured source.

    Returns:
        The board.
    """
    return {
        "as_of_ms": _NOW,
        "universe_count": universe,
        "pending": False,
        "rows": rows,
    }


def _changed(row: dict[str, Any], **fields: object) -> dict[str, Any]:
    """Copies a row with some fields replaced.

    Args:
        row: Valid row.
        **fields: Replacement values.

    Returns:
        The changed copy.
    """
    changed = copy.deepcopy(row)
    changed.update(fields)
    return changed


async def test_spot_overview_decodes_a_valid_board() -> None:
    """A consistent board decodes with exact decimals."""
    board = await rust_spot_overview.RustSpotOverview(
        _client(200, _spot_board([_spot_row()], 160))
    ).snapshot()
    assert board.universe_count == 160
    assert str(board.rows[0].price) == "300.5"


@pytest.mark.parametrize(
    "body",
    [
        pytest.param({"rows": []}, id="schema"),
        pytest.param(_spot_board([], 0), id="no-rows"),
        pytest.param(
            _spot_board(
                [_spot_row(f"A{i}USDT", f"A{i}") for i in range(151)], 151
            ),
            id="over-150-rows",
        ),
        pytest.param(_spot_board([_spot_row()], 0), id="rows-over-universe"),
        pytest.param(
            _spot_board([_spot_row(), _spot_row()], 2), id="duplicate-symbol"
        ),
        pytest.param(
            _spot_board([_changed(_spot_row(), price="0")], 1), id="zero-price"
        ),
        pytest.param(
            _spot_board([_changed(_spot_row(), price="NaN")], 1),
            id="nan-price",
        ),
        pytest.param(
            _spot_board([_changed(_spot_row(), quote_volume_24h="-1")], 1),
            id="negative-turnover",
        ),
        pytest.param(
            _spot_board([_changed(_spot_row(), as_of_ms=-1)], 1),
            id="negative-time",
        ),
        pytest.param(
            _spot_board([_spot_row("BTC-USDT", "BTC-")], 1), id="base-not-alnum"
        ),
        pytest.param(
            _spot_board([_spot_row("ETHUSDT", "BTC")], 1),
            id="symbol-not-base-usdt",
        ),
        pytest.param(
            {**_spot_board([_spot_row()], 1), "as_of_ms": -1},
            id="negative-board-time",
        ),
    ],
)
async def test_spot_overview_rejects_invalid_boards(body: object) -> None:
    """A malformed or inconsistent board is unavailable, never partial.

    Args:
        body: Invalid helper response.
    """
    source = rust_spot_overview.RustSpotOverview(_client(200, body))
    with pytest.raises(errors.VenueUnavailableError):
        await source.snapshot()


async def test_nifty_overview_decodes_a_valid_board() -> None:
    """A consistent board decodes with exact decimals."""
    board = await rust_nifty_overview.RustNiftyOverview(
        _client(200, _nifty_board([_nifty_row()], 1))
    ).snapshot()
    assert board.universe_count == 1
    assert str(board.rows[0].market_cap) == "1000"


@pytest.mark.parametrize(
    "body",
    [
        pytest.param({"rows": []}, id="schema"),
        pytest.param(_nifty_board([], 0), id="no-rows"),
        pytest.param(
            _nifty_board([_nifty_row(f"S{i}") for i in range(551)], 551),
            id="over-550-rows",
        ),
        pytest.param(_nifty_board([_nifty_row()], 2), id="universe-mismatch"),
        pytest.param(
            _nifty_board([_nifty_row(), _nifty_row()], 2),
            id="duplicate-symbol",
        ),
        pytest.param(
            _nifty_board([_changed(_nifty_row(), price="0")], 1),
            id="zero-price",
        ),
        pytest.param(
            _nifty_board([_changed(_nifty_row(), market_cap="-1")], 1),
            id="negative-cap",
        ),
        pytest.param(
            _nifty_board([_changed(_nifty_row(), as_of_ms=-1)], 1),
            id="negative-time",
        ),
        pytest.param(
            {**_nifty_board([_nifty_row()], 1), "as_of_ms": -1},
            id="negative-board-time",
        ),
    ],
)
async def test_nifty_overview_rejects_invalid_boards(body: object) -> None:
    """A malformed or inconsistent board is unavailable, never partial.

    Args:
        body: Invalid helper response.
    """
    source = rust_nifty_overview.RustNiftyOverview(_client(200, body))
    with pytest.raises(errors.VenueUnavailableError):
        await source.snapshot()


@pytest.mark.parametrize("status", [418, 429])
async def test_overviews_map_throttling_to_rate_limited(status: int) -> None:
    """Both boards report throttling the same way through ``VenueHttp``.

    Args:
        status: Throttling status code.
    """
    spot = rust_spot_overview.RustSpotOverview(_client(status, {}))
    nifty = rust_nifty_overview.RustNiftyOverview(_client(status, {}))
    with pytest.raises(errors.RateLimitedError):
        await spot.snapshot()
    with pytest.raises(errors.RateLimitedError):
        await nifty.snapshot()


async def test_overviews_map_helper_failures_to_unavailable() -> None:
    """A helper error status is unavailable data on both boards."""
    spot = rust_spot_overview.RustSpotOverview(_client(503, {}))
    nifty = rust_nifty_overview.RustNiftyOverview(_client(404, {}))
    with pytest.raises(errors.VenueUnavailableError):
        await spot.snapshot()
    with pytest.raises(errors.VenueUnavailableError):
        await nifty.snapshot()


@pytest.mark.parametrize(
    "origin",
    [
        "http://user:pw@127.0.0.1:8040",
        "http://user@127.0.0.1:8040",
        "ftp://127.0.0.1:8040",
        "http://127.0.0.1:8040/internal",
        "http://127.0.0.1:8040?x=1",
        "http://127.0.0.1:8040#frag",
        "http://",
    ],
)
def test_overviews_reject_a_non_origin_helper_url(origin: str) -> None:
    """Credentials, paths and other schemes never reach the helper.

    Args:
        origin: Invalid ``JOSEPH_RUST_MARKET_URL``.
    """
    with pytest.raises(ValueError, match="JOSEPH_RUST_MARKET_URL"):
        rust_spot_overview.RustSpotOverview(_client(200, {}, origin))
    with pytest.raises(ValueError, match="JOSEPH_RUST_MARKET_URL"):
        rust_nifty_overview.RustNiftyOverview(_client(200, {}, origin))


def _sp500_row(symbol: str = "AAPL") -> dict[str, Any]:
    """Builds a valid keyless S&P 500 board row.

    Args:
        symbol: Ticker in exchange form.

    Returns:
        The row.
    """
    return {
        "symbol": symbol,
        "name": f"{symbol} Inc.",
        "sector": "Information Technology",
        "industry": "Technology Hardware",
        "exchange": "Nasdaq",
        "instrument_id": f"nasdaq:stock:{symbol}",
        "price": "230.35",
        "market_cap": "3500000000000",
        "as_of_ms": _NOW,
        "returns": {"change_1d": "0.5", "perf_1y": "12.5"},
        "spark": ["229", "230.35"],
        "source_error": None,
    }


def _sp500_board(
    rows: list[dict[str, Any]], universe: int, *, delayed: bool = True
) -> dict[str, Any]:
    """Builds a keyless S&P 500 board.

    Args:
        rows: Board rows.
        universe: Members in the constituent list.
        delayed: Delay flag of the board.

    Returns:
        The board.
    """
    return {
        "as_of_ms": _NOW,
        "universe_count": universe,
        "rows": rows,
        "pending": False,
        "source": "yahoo",
        "delayed": delayed,
        "membership": (
            "S&P 500 constituents from datasets/s-and-p-500-companies"
        ),
    }


async def test_sp500_overview_decodes_a_delayed_board() -> None:
    """A consistent delayed board decodes with exact decimals and IDs."""
    board = await rust_sp500_overview.RustSp500Overview(
        _client(200, _sp500_board([_sp500_row(), _sp500_row("BRK.B")], 2))
    ).snapshot()
    assert board.delayed
    assert board.source == "yahoo"
    assert str(board.rows[0].market_cap) == "3500000000000"
    assert board.rows[1].instrument_id == "nasdaq:stock:BRK.B"


@pytest.mark.parametrize(
    "body",
    [
        pytest.param({"rows": []}, id="schema"),
        pytest.param(_sp500_board([], 0), id="no-rows"),
        pytest.param(
            _sp500_board([_sp500_row()], 1, delayed=False), id="not-delayed"
        ),
        pytest.param(
            _sp500_board([_sp500_row(), _sp500_row()], 2), id="duplicate"
        ),
        pytest.param(
            _sp500_board([_changed(_sp500_row(), price="-1")], 1),
            id="negative-price",
        ),
        pytest.param(
            _sp500_board(
                [_changed(_sp500_row(), instrument_id="binance:spot:AAPL")], 1
            ),
            id="foreign-instrument",
        ),
    ],
)
async def test_sp500_overview_rejects_invalid_boards(body: object) -> None:
    """A malformed, undelayed or inconsistent board is unavailable.

    Args:
        body: Invalid helper response.
    """
    source = rust_sp500_overview.RustSp500Overview(_client(200, body))
    with pytest.raises(errors.VenueUnavailableError):
        await source.snapshot()


async def test_nifty_overview_reads_the_yahoo_source() -> None:
    """A Yahoo NIFTY board carries its delay, membership and NSE IDs."""
    row = _changed(_nifty_row("M&M"), instrument_id="nse:stock:M_M")
    board = await rust_nifty_overview.RustNiftyOverview(
        _client(
            200,
            {
                **_nifty_board([row], 1),
                "source": "yahoo",
                "delayed": True,
                "membership": "NIFTY 500 constituents from niftyindices.com",
            },
        )
    ).snapshot()
    assert board.source == "yahoo"
    assert board.delayed
    assert board.rows[0].instrument_id == "nse:stock:M_M"
    upstox = await rust_nifty_overview.RustNiftyOverview(
        _client(200, _nifty_board([_nifty_row()], 1))
    ).snapshot()
    assert upstox.source == "upstox"
    assert not upstox.delayed


@pytest.mark.parametrize(
    "changes",
    [
        pytest.param({"source": "yahoo", "delayed": False}, id="yahoo-live"),
        pytest.param({"source": "other"}, id="unknown-source"),
    ],
)
async def test_nifty_overview_rejects_unlabelled_sources(
    changes: dict[str, object],
) -> None:
    """Yahoo data must be labelled delayed and the source must be known.

    Args:
        changes: Board fields replaced in a valid board.
    """
    body = {**_nifty_board([_nifty_row()], 1), **changes}
    source = rust_nifty_overview.RustNiftyOverview(_client(200, body))
    with pytest.raises(errors.VenueUnavailableError):
        await source.snapshot()
