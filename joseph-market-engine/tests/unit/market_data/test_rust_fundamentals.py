# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Rust fundamentals proxy adapter and router tests (mocked helper)."""

from __future__ import annotations

import copy
from typing import Any

import fastapi
import httpx
import pytest
from fastapi import testclient

from joseph.api import errors as api_errors
from joseph.api.routers import fundamentals as fundamentals_router
from joseph.domain import errors
from joseph.domain import instruments
from joseph.market_data.adapters import http
from joseph.market_data.adapters import rust_fundamentals

_ORIGIN = "http://127.0.0.1:8040"
_NOW = 1_795_277_530_000
_AAPL = "nasdaq:stock:AAPL"
_BRK = "nyse:stock:BRK.B"
_ROW_KEYS = (
    "instrument",
    "currency",
    "financial_currency",
    "price",
    "market_cap",
    "shares_outstanding",
    "float_shares",
    "trailing_pe",
    "enterprise_value",
    "ev_ebitda",
    "ebitda",
    "revenue",
    "revenue_growth",
    "gross_margin",
    "ebitda_margin",
    "operating_margin",
    "profit_margin",
    "net_income",
    "as_of_ms",
    "error",
)


def _client(
    status: int,
    body: object,
    *,
    origin: str = _ORIGIN,
    seen: list[httpx.Request] | None = None,
) -> http.VenueHttp:
    """Builds a helper client whose every request gets one fixed answer.

    Args:
        status: HTTP status of the answer.
        body: JSON body of the answer.
        origin: Base URL of the client.
        seen: Optional list collecting the requests it receives.

    Returns:
        Client backed by an in-memory transport.
    """

    def answer(request: httpx.Request) -> httpx.Response:
        """Records the request when asked for and returns the answer.

        Args:
            request: Incoming request.

        Returns:
            The response.
        """
        if seen is not None:
            seen.append(request)
        return httpx.Response(status, json=body)

    return http.VenueHttp(
        instruments.Venue.NASDAQ,
        origin,
        client=httpx.AsyncClient(transport=httpx.MockTransport(answer)),
    )


def _row(instrument: str = _AAPL, **fields: object) -> dict[str, Any]:
    """Builds a valid fundamentals row with every contract key present.

    Args:
        instrument: Canonical instrument id of the row.
        **fields: Replacement values.

    Returns:
        The row.
    """
    row: dict[str, Any] = {
        "instrument": instrument,
        "currency": "USD",
        "financial_currency": "USD",
        "price": 230.35,
        "market_cap": 3_500_000_000_000,
        "shares_outstanding": 15_000_000_000,
        "float_shares": 14_900_000_000,
        "trailing_pe": 33.4,
        "enterprise_value": 3_600_000_000_000,
        "ev_ebitda": 28.9,
        "ebitda": 125_000_000_000,
        "revenue": 390_000_000_000,
        "revenue_growth": 0.06,
        "gross_margin": 0.46,
        "ebitda_margin": 0.32,
        "operating_margin": 0.31,
        "profit_margin": 0.26,
        "net_income": 100_000_000_000,
        "as_of_ms": _NOW,
        "error": None,
    }
    row.update(fields)
    return row


def _board(rows: list[dict[str, Any]], **fields: object) -> dict[str, Any]:
    """Builds a fundamentals board around its rows.

    Args:
        rows: Board rows.
        **fields: Replacement board values.

    Returns:
        The board.
    """
    board: dict[str, Any] = {
        "fundamentals": rows,
        "as_of_ms": _NOW,
        "delayed": True,
        "source": "yahoo.rest.delayed",
    }
    board.update(fields)
    return board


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


def _app(
    client: rust_fundamentals.RustFundamentals,
) -> fastapi.FastAPI:
    """Builds a minimal app with the fundamentals routes and rendering.

    Args:
        client: The helper client behind the routes.

    Returns:
        An app mounting the fundamentals router.
    """
    app = fastapi.FastAPI()
    api_errors.install(app)
    app.include_router(fundamentals_router.build_router(client))
    return app


async def test_fundamentals_decodes_a_delayed_board() -> None:
    """A consistent delayed board decodes with numbers and provenance."""
    seen: list[httpx.Request] = []
    board = await rust_fundamentals.RustFundamentals(
        _client(200, _board([_row(), _row(_BRK)]), seen=seen)
    ).fundamentals([_AAPL, _BRK])
    assert board.delayed
    assert board.source == "yahoo.rest.delayed"
    assert board.as_of_ms == _NOW
    assert board.fundamentals[0].price == 230.35
    assert board.fundamentals[0].market_cap == 3_500_000_000_000
    assert board.fundamentals[1].instrument == _BRK
    # The symbols travel as one repeated query parameter.
    assert seen[0].url.params.get_list("symbol") == [_AAPL, _BRK]


async def test_fundamentals_keep_missing_numbers_and_error_rows() -> None:
    """Absent numbers stay null and a failed symbol stays an error row."""
    error_row = {
        "instrument": "nasdaq:stock:ZZZZ",
        "currency": "USD",
        "as_of_ms": _NOW,
        "error": "yahoo: quote not found",
    }
    board = await rust_fundamentals.RustFundamentals(
        _client(200, _board([error_row, _row()]))
    ).fundamentals(["nasdaq:stock:ZZZZ", _AAPL])
    failed = board.fundamentals[0]
    assert failed.error == "yahoo: quote not found"
    assert failed.price is None
    assert failed.market_cap is None
    assert failed.revenue_growth is None
    assert board.fundamentals[1].price == 230.35


async def test_unconfigured_fundamentals_are_unavailable() -> None:
    """Without the Rust Yahoo helper every fetch is a clean 503."""
    source = rust_fundamentals.RustFundamentals(None)
    with pytest.raises(errors.VenueUnavailableError) as raised:
        await source.fundamentals([_AAPL])
    assert raised.value.code == "VENUE_UNAVAILABLE"
    assert not raised.value.retryable
    assert "JOSEPH_YAHOO_ENABLED" in str(raised.value)


@pytest.mark.parametrize("status", [418, 429])
async def test_fundamentals_map_throttling_to_rate_limited(
    status: int,
) -> None:
    """Throttling by the helper surfaces as the retryable 429 error.

    Args:
        status: Throttling status code.
    """
    source = rust_fundamentals.RustFundamentals(_client(status, {}))
    with pytest.raises(errors.RateLimitedError) as raised:
        await source.fundamentals([_AAPL])
    assert raised.value.code == "RATE_LIMITED"
    assert raised.value.retryable


@pytest.mark.parametrize("status", [404, 503])
async def test_fundamentals_map_helper_failures_to_unavailable(
    status: int,
) -> None:
    """A helper error status is unavailable data.

    Args:
        status: Error status code.
    """
    source = rust_fundamentals.RustFundamentals(_client(status, {}))
    with pytest.raises(errors.VenueUnavailableError):
        await source.fundamentals([_AAPL])


@pytest.mark.parametrize(
    ("body", "symbols"),
    [
        pytest.param({"fundamentals": "nope"}, [_AAPL], id="schema"),
        pytest.param(
            _board([{"currency": "USD", "as_of_ms": _NOW}]),
            [_AAPL],
            id="row-without-instrument",
        ),
        pytest.param(
            _board([_changed(_row(), price="abc")]),
            [_AAPL],
            id="bad-price-type",
        ),
        pytest.param(
            _board([_row()], delayed=False), [_AAPL], id="not-delayed"
        ),
        pytest.param(
            _board([_row()], source="yahoo"), [_AAPL], id="foreign-source"
        ),
        pytest.param(
            _board([_row(f"nasdaq:stock:S{i}") for i in range(51)]),
            [_AAPL] + [f"nasdaq:stock:S{i}" for i in range(50)],
            id="over-50-rows",
        ),
        pytest.param(
            _board([_row(), _row()]), [_AAPL], id="duplicate-instrument"
        ),
        pytest.param(
            _board([_row("nasdaq:stock:MSFT")]),
            [_AAPL],
            id="unrequested-instrument",
        ),
        pytest.param(
            _board([_row(as_of_ms=-1)]), [_AAPL], id="negative-row-time"
        ),
        pytest.param(
            _board([_row()], as_of_ms=-1), [_AAPL], id="negative-board-time"
        ),
    ],
)
async def test_fundamentals_reject_invalid_boards(
    body: object, symbols: list[str]
) -> None:
    """A malformed, undelayed or inconsistent board is unavailable.

    Args:
        body: Invalid helper response.
        symbols: Requested symbols matching the valid parts of the body.
    """
    source = rust_fundamentals.RustFundamentals(_client(200, body))
    with pytest.raises(errors.VenueUnavailableError):
        await source.fundamentals(symbols)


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
def test_fundamentals_reject_a_non_origin_helper_url(origin: str) -> None:
    """Credentials, paths and other schemes never reach the helper.

    Args:
        origin: Invalid ``JOSEPH_RUST_MARKET_URL``.
    """
    with pytest.raises(ValueError, match="JOSEPH_RUST_MARKET_URL"):
        rust_fundamentals.RustFundamentals(_client(200, {}, origin=origin))


def test_router_serves_the_delayed_board() -> None:
    """The route answers the frozen 200 body from the mocked helper."""
    seen: list[httpx.Request] = []
    app = _app(
        rust_fundamentals.RustFundamentals(
            _client(200, _board([_row(), _row(_BRK)]), seen=seen)
        )
    )
    with testclient.TestClient(app) as conn:
        board = conn.get("/v1/fundamentals", params={"symbol": [_AAPL, _BRK]})
        assert board.status_code == 200
        body = board.json()
        assert set(body) == {"fundamentals", "as_of_ms", "delayed", "source"}
        assert body["as_of_ms"] == _NOW
        assert body["delayed"] is True
        assert body["source"] == "yahoo.rest.delayed"
        row = body["fundamentals"][0]
        assert set(row) == set(_ROW_KEYS)
        assert row["instrument"] == _AAPL
        assert row["price"] == 230.35
        assert row["revenue_growth"] == 0.06
        assert row["error"] is None
    assert seen[0].url.params.get_list("symbol") == [_AAPL, _BRK]


def test_router_passes_per_symbol_error_rows() -> None:
    """A failed symbol is a 200 row carrying its error, not a failure."""
    failed = _changed(
        _row("nasdaq:stock:ZZZZ"),
        error="yahoo: quote not found",
        price=None,
        market_cap=None,
    )
    app = _app(
        rust_fundamentals.RustFundamentals(
            _client(200, _board([_row(), failed]))
        )
    )
    with testclient.TestClient(app) as conn:
        board = conn.get(
            "/v1/fundamentals",
            params={"symbol": [_AAPL, "nasdaq:stock:ZZZZ"]},
        )
        assert board.status_code == 200
        rows = board.json()["fundamentals"]
        assert rows[1]["error"] == "yahoo: quote not found"
        assert rows[1]["price"] is None
        assert rows[0]["error"] is None


def test_router_answers_503_without_the_helper() -> None:
    """The unconfigured helper answers a clean 503."""
    app = _app(rust_fundamentals.RustFundamentals(None))
    with testclient.TestClient(app, raise_server_exceptions=False) as conn:
        board = conn.get("/v1/fundamentals", params={"symbol": _AAPL})
        assert board.status_code == 503
        body = board.json()
        assert body["code"] == "VENUE_UNAVAILABLE"
        assert body["retryable"] is False
        assert "JOSEPH_YAHOO_ENABLED" in body["message"]


def test_router_answers_429_when_throttled() -> None:
    """Helper throttling answers the retryable 429."""
    app = _app(rust_fundamentals.RustFundamentals(_client(429, {})))
    with testclient.TestClient(app, raise_server_exceptions=False) as conn:
        board = conn.get("/v1/fundamentals", params={"symbol": _AAPL})
        assert board.status_code == 429
        body = board.json()
        assert body["code"] == "RATE_LIMITED"
        assert body["retryable"] is True


@pytest.mark.parametrize(
    ("params", "field_errors"),
    [
        pytest.param([], True, id="missing"),
        pytest.param({"symbol": []}, True, id="empty"),
        pytest.param({"symbol": ["a"] * 51}, True, id="over-50"),
        pytest.param({"symbol": "AAPL"}, False, id="bare-ticker"),
        pytest.param({"symbol": "not an id!"}, False, id="free-text"),
        pytest.param({"symbol": "nasdaq:perp:"}, False, id="empty-market-id"),
    ],
)
def test_router_rejects_bad_queries(params: Any, field_errors: bool) -> None:
    """Malformed batches are rejected before the helper is called.

    The count bound answers in the FastAPI validation shape (field
    errors naming ``query.symbol``); a malformed instrument id answers
    the domain error naming the id.

    Args:
        params: Query parameters to send.
        field_errors: Whether the body must carry field errors.
    """
    seen: list[httpx.Request] = []
    app = _app(
        rust_fundamentals.RustFundamentals(
            _client(200, _board([_row()]), seen=seen)
        )
    )
    with testclient.TestClient(app) as conn:
        board = conn.get("/v1/fundamentals", params=params)
        assert board.status_code == 422
        body = board.json()
        assert body["code"] == "VALIDATION_FAILED"
        assert bool(body["field_errors"]) is field_errors
        if not field_errors:
            assert "instrument id" in body["message"]
    assert seen == []


async def test_fundamentals_decodes_history_points() -> None:
    """A history request decodes period points and forwards its params."""
    seen: list[httpx.Request] = []
    row = _row(
        history=[
            {"effective_ms": 1_700_000_000_000, "value": 100.0},
            {"effective_ms": 1_800_000_000_000, "value": 120.0},
        ]
    )
    board = await rust_fundamentals.RustFundamentals(
        _client(200, _board([row]), seen=seen)
    ).fundamentals([_AAPL], financial_id="TOTAL_REVENUE", period="FQ")
    assert board.fundamentals[0].history is not None
    assert board.fundamentals[0].history[1].value == 120.0
    assert seen[0].url.params["financial_id"] == "TOTAL_REVENUE"
    assert seen[0].url.params["period"] == "FQ"


def test_router_rejects_history_params_without_each_other() -> None:
    """financial_id and period must go together."""
    app = _app(
        rust_fundamentals.RustFundamentals(_client(200, _board([_row()])))
    )
    with testclient.TestClient(app) as conn:
        response = conn.get(
            "/v1/fundamentals",
            params={"symbol": _AAPL, "financial_id": "TOTAL_REVENUE"},
        )
        assert response.status_code == 422
        response = conn.get(
            "/v1/fundamentals",
            params={"symbol": _AAPL, "financial_id": "X", "period": "FH"},
        )
        assert response.status_code == 422
