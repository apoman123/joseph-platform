# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Marketaux news and sentiment adapter tests (mocked HTTP, no live key)."""

from __future__ import annotations

import datetime
from collections.abc import Callable
from typing import Any
from typing import TypeAlias

import fastapi
import httpx
import pytest
from fastapi import testclient

from joseph.api import errors as api_errors
from joseph.domain import clock as clock_lib
from joseph.domain import errors
from joseph.domain import instruments
from joseph.market_data.adapters import http
from joseph.market_data.adapters.marketaux import client
from joseph.market_data.adapters.marketaux import config
from joseph.market_data.adapters.marketaux import errors as marketaux_errors
from joseph.market_data.adapters.marketaux import models
from joseph.market_data.adapters.marketaux import router

_NOW_MS = int(
    datetime.datetime(2026, 12, 16, 12, tzinfo=datetime.UTC).timestamp() * 1000
)
"""Fixed "now" for the deterministic clock."""

_TTL_MS = 4 * 3_600 * 1_000
"""The client's cache TTL, mirrored here to age entries past it."""

_Rig: TypeAlias = tuple[
    client.MarketauxClient, clock_lib.ManualClock, list[httpx.Request]
]
"""A client, its clock and the requests it has sent."""


def _article(
    *,
    title: str = "AAPL beats estimates on iPhone demand",
    url: str = "https://example.test/aapl-beats",
    published: str = "2026-12-16T09:00:00Z",
    description: str | None = "Apple shares rose after the report.",
    source: str | None = "Reuters",
    entities: list[dict[str, Any]] | None = None,
) -> dict[str, Any]:
    """Build one Marketaux article row.

    Args:
        title: Headline text.
        url: Article link.
        published: ``published_at`` text.
        description: Description text; ``None`` omits the field.
        source: Publisher name; ``None`` omits the field.
        entities: Entity rows; ``None`` omits the field.

    Returns:
        One provider-shaped article mapping.
    """
    row: dict[str, Any] = {
        "title": title,
        "url": url,
        "published_at": published,
    }
    if description is not None:
        row["description"] = description
    if source is not None:
        row["source"] = source
    if entities is not None:
        row["entities"] = entities
    return row


def _payload(*articles: dict[str, Any]) -> dict[str, Any]:
    """Wrap article rows in the provider's reply envelope.

    Args:
        *articles: Article rows of the reply.

    Returns:
        A ``{"data": [...]}`` body.
    """
    return {"data": list(articles)}


def _reply(
    payload: dict[str, Any], status: int = 200
) -> Callable[[httpx.Request], httpx.Response]:
    """Return a handler answering every request with one body.

    Args:
        payload: Reply body.
        status: HTTP status.

    Returns:
        A MockTransport handler.
    """

    def handler(request: httpx.Request) -> httpx.Response:
        """Answer with the fixed reply.

        Args:
            request: Incoming HTTP request.

        Returns:
            The mocked response.
        """
        return httpx.Response(status, json=payload)

    return handler


def _fail(status: int = 500) -> Callable[[httpx.Request], httpx.Response]:
    """Return a handler failing every request with one status.

    Args:
        status: HTTP failure status.

    Returns:
        A MockTransport handler.
    """

    def handler(request: httpx.Request) -> httpx.Response:
        """Answer with the failure status.

        Args:
            request: Incoming HTTP request.

        Returns:
            The mocked response.
        """
        return httpx.Response(status)

    return handler


def _sequence(
    *handlers: Callable[[httpx.Request], httpx.Response],
) -> Callable[[httpx.Request], httpx.Response]:
    """Return a handler delegating to the handlers in order.

    The last handler repeats once the sequence is exhausted.

    Args:
        *handlers: Per-request reply handlers.

    Returns:
        A MockTransport handler.
    """
    seen: list[int] = []

    def handler(request: httpx.Request) -> httpx.Response:
        """Answer with the next handler's reply.

        Args:
            request: Incoming HTTP request.

        Returns:
            The mocked response.
        """
        seen.append(1)
        index = min(len(seen) - 1, len(handlers) - 1)
        return handlers[index](request)

    return handler


def _marketaux(
    handler: Callable[[httpx.Request], httpx.Response],
    *,
    api_key: str | None = "test-key",
    budget: int = config.DEFAULT_DAILY_BUDGET,
) -> _Rig:
    """Build a client on a mocked transport with a fixed clock.

    Args:
        handler: Replies to serve.
        api_key: Token; ``None`` leaves the client unconfigured.
        budget: Daily live-request budget.

    Returns:
        The client, its clock and the requests it has sent.
    """
    requests: list[httpx.Request] = []

    def record(request: httpx.Request) -> httpx.Response:
        """Record the request and delegate to the test handler.

        Args:
            request: Incoming HTTP request.

        Returns:
            The mocked response.
        """
        requests.append(request)
        return handler(request)

    transport = httpx.AsyncClient(transport=httpx.MockTransport(record))
    clock = clock_lib.ManualClock(_NOW_MS)
    # The venue only tags the client; error messages name marketaux.
    http_client = http.VenueHttp(
        instruments.Venue.NASDAQ, client.API_URL, client=transport
    )
    marketaux = client.MarketauxClient(
        config.MarketauxConfig(api_key=api_key, daily_budget=budget),
        http_client,
        clock,
    )
    return marketaux, clock, requests


def _app(marketaux: client.MarketauxClient) -> fastapi.FastAPI:
    """Build a minimal app with the news routes and error rendering.

    Args:
        marketaux: The client behind the routes.

    Returns:
        An app mounting the news router.
    """
    app = fastapi.FastAPI()
    api_errors.install(app)
    app.include_router(router.build_router(marketaux))
    return app


def test_config_reads_token_and_budget() -> None:
    """Read the token and budget override from the environment."""
    loaded = config.MarketauxConfig.from_env(
        {
            "JOSEPH_MARKETAUX_API_KEY": "mkx-token",
            "JOSEPH_MARKETAUX_DAILY_BUDGET": "42",
        }
    )
    assert loaded.api_key == "mkx-token"
    assert loaded.daily_budget == 42
    assert loaded.configured
    assert "mkx-token" not in repr(loaded)
    empty = config.MarketauxConfig.from_env({"JOSEPH_MARKETAUX_API_KEY": ""})
    assert empty.api_key is None
    assert not empty.configured
    assert empty.daily_budget == config.DEFAULT_DAILY_BUDGET
    missing = config.MarketauxConfig.from_env({})
    assert missing.api_key is None


def test_config_rejects_a_non_integer_budget() -> None:
    """Reject a malformed daily budget when loading the environment."""
    with pytest.raises(ValueError, match="invalid literal"):
        config.MarketauxConfig.from_env(
            {"JOSEPH_MARKETAUX_DAILY_BUDGET": "many"}
        )


async def test_missing_token_raises_the_naming_error() -> None:
    """Raise the not-configured domain error before any HTTP request."""
    marketaux, _, requests = _marketaux(_reply(_payload()), api_key=None)
    with pytest.raises(marketaux_errors.MarketauxNotConfiguredError) as raised:
        await marketaux.news(symbol="AAPL")
    assert "JOSEPH_MARKETAUX_API_KEY" in str(raised.value)
    assert raised.value.code == "VENUE_UNAVAILABLE"
    assert isinstance(raised.value, errors.VenueUnavailableError)
    assert not raised.value.retryable
    with pytest.raises(marketaux_errors.MarketauxNotConfiguredError):
        await marketaux.sentiment(symbol="AAPL")
    assert requests == []


def test_router_answers_503_without_a_token() -> None:
    """Render the missing-token error as a 503 on both routes."""
    marketaux, _, requests = _marketaux(_reply(_payload()), api_key=None)
    app = _app(marketaux)
    with testclient.TestClient(app, raise_server_exceptions=False) as conn:
        feed = conn.get("/v1/news")
        assert feed.status_code == 503
        body = feed.json()
        assert body["code"] == "VENUE_UNAVAILABLE"
        assert "JOSEPH_MARKETAUX_API_KEY" in body["message"]
        verdict = conn.get("/v1/news/sentiment", params={"symbol": "AAPL"})
        assert verdict.status_code == 503
    assert requests == []


def test_router_serves_news_and_sentiment() -> None:
    """Serve both routes from mocked provider replies over one fetch."""
    marketaux, _, requests = _marketaux(
        _reply(
            _payload(
                _article(entities=[{"symbol": "AAPL", "sentiment_score": 0.1}])
            )
        )
    )
    app = _app(marketaux)
    with testclient.TestClient(app) as conn:
        feed = conn.get("/v1/news", params={"symbol": "AAPL", "limit": 5})
        assert feed.status_code == 200
        body = feed.json()
        assert body["count"] == 1
        assert body["provider"] == "marketaux"
        assert body["items"][0]["title"]
        assert body["note"] is None
        verdict = conn.get("/v1/news/sentiment", params={"symbol": "AAPL"})
        assert verdict.status_code == 200
        report = verdict.json()
        assert report["posts_analyzed"] == 1
        assert report["sentiment_label"] == "Bullish"
        assert report["sources"] == ["Marketaux news"]
    # Both routes share one cached fetch per symbol.
    assert len(requests) == 1


def test_router_rejects_bad_queries() -> None:
    """Reject invalid categories, limits and symbols before the provider."""
    marketaux, _, requests = _marketaux(_reply(_payload()))
    app = _app(marketaux)
    with testclient.TestClient(app) as conn:
        category = conn.get("/v1/news", params={"category": "sports"})
        assert category.status_code == 422
        limit = conn.get("/v1/news", params={"limit": 0})
        assert limit.status_code == 422
        symbol = conn.get(
            "/v1/news/sentiment", params={"symbol": "not a ticker!"}
        )
        assert symbol.status_code == 422
    assert requests == []


async def test_news_sends_the_symbol_filter_and_cleans_items() -> None:
    """Query by symbols and clean the item markup and provenance."""
    dirty = _article(
        description="<p>Apple shares rose &amp; gained.</p>", source=None
    )
    marketaux, clock, requests = _marketaux(_reply(_payload(dirty)))
    summary = await marketaux.news(symbol="aapl", limit=5)
    params = requests[0].url.params
    assert params["symbols"] == "AAPL"
    assert params["api_token"] == "test-key"
    assert params["language"] == "en"
    assert params["filter_entities"] == "true"
    assert params["limit"] == "3"
    assert summary.count == 1
    assert summary.items[0].summary == "Apple shares rose & gained."
    assert summary.items[0].source == "Marketaux"
    assert summary.provider == "marketaux"
    assert summary.symbol == "aapl"
    assert summary.timestamp == "2026-12-16T12:00:00+00:00"
    assert summary.note is None
    assert isinstance(summary, models.NewsSummary)
    assert clock.current_ms == _NOW_MS


async def test_crypto_symbols_search_by_base() -> None:
    """Query coin coverage by base ticker with the suffix stripped."""
    marketaux, _, requests = _marketaux(_reply(_payload(_article())))
    await marketaux.news(symbol="BTCUSDT", category="crypto")
    assert requests[0].url.params["search"] == "BTC"
    await marketaux.news(symbol="MSFT")
    assert requests[1].url.params["symbols"] == "MSFT"
    await marketaux.news(category="crypto")
    assert requests[2].url.params["search"] == "cryptocurrency OR bitcoin"
    await marketaux.news(category="stocks")
    assert "search" not in requests[3].url.params
    assert "symbols" not in requests[3].url.params


async def test_empty_equity_lookup_retries_as_text_search() -> None:
    """Retry an empty symbols answer once through the search text."""
    marketaux, _, requests = _marketaux(
        _sequence(_reply(_payload()), _reply(_payload(_article())))
    )
    summary = await marketaux.news(symbol="NEWCOIN")
    assert len(requests) == 2
    assert requests[0].url.params["symbols"] == "NEWCOIN"
    assert requests[1].url.params["search"] == "NEWCOIN"
    assert summary.count == 1
    assert summary.note is None


async def test_sentiment_prefers_exact_entity_matches() -> None:
    """Score the queried ticker's entities, then fall back to keywords."""
    rows = [
        _article(
            entities=[
                {"symbol": "MSFT", "sentiment_score": -0.3},
                {"symbol": "AAPL", "sentiment_score": 0.6},
            ]
        ),
        _article(title="AAPL supply recall drags", description="", entities=[]),
        _article(title="AAPL surge rally strong breakout", description=""),
    ]
    marketaux, _, _ = _marketaux(_reply(_payload(*rows)))
    report = await marketaux.sentiment(symbol="aapl")
    assert report.symbol == "AAPL"
    assert report.posts_analyzed == 3
    # Article 1: the exact AAPL entity (0.6), MSFT ignored. Article 2:
    # whole words reject "up" in "supply" and "call" in "recall".
    # Article 3: surge+rally+strong+breakout all bullish -> 1.0.
    assert report.sentiment_score == pytest.approx(0.533)
    assert report.sentiment_label == "Strongly Bullish"
    assert report.bullish_count == 2
    assert report.neutral_count == 1
    assert report.bearish_count == 0
    assert report.top_posts[0].sentiment == "bullish"
    assert report.sources == ["Marketaux news"]


async def test_sentiment_caps_the_top_list_at_five() -> None:
    """Keep the report's top list at five articles (ported cap)."""
    rows = [
        _article(title=f"Story {i} rally", description="") for i in range(6)
    ]
    marketaux, _, _ = _marketaux(_reply(_payload(*rows)))
    report = await marketaux.sentiment(symbol="AAPL")
    assert len(report.top_posts) == 5
    assert report.posts_analyzed == 6


async def test_cache_and_budget_serve_stale_and_unavailable_notes() -> None:
    """Serve cached rows past the TTL and notes once the budget is spent."""
    marketaux, clock, requests = _marketaux(
        _reply(_payload(_article())), budget=1
    )
    first = await marketaux.news(symbol="AAPL")
    assert first.note is None
    assert len(requests) == 1
    clock.advance(_TTL_MS + 1)
    second = await marketaux.news(symbol="AAPL")
    assert len(requests) == 1
    assert second.count == 1
    assert second.note is not None
    assert "stale" in second.note
    third = await marketaux.news(symbol="MSFT")
    assert third.count == 0
    assert third.items == []
    assert third.note is not None
    assert "unavailable" in third.note
    clock.advance(24 * 3_600 * 1_000)
    fourth = await marketaux.news(symbol="MSFT")
    assert len(requests) == 2
    assert fourth.count == 1
    assert fourth.note is None


async def test_provider_failure_without_cache_is_unavailable() -> None:
    """Answer empty with a note when a failing provider has no cache."""
    marketaux, _, requests = _marketaux(_fail())
    summary = await marketaux.news(symbol="AAPL")
    assert summary.count == 0
    assert summary.note is not None
    assert "unavailable" in summary.note
    assert len(requests) == 1


async def test_provider_failure_serves_stale_rows() -> None:
    """Fall back to cached rows when the later fetch fails."""
    marketaux, clock, requests = _marketaux(
        _sequence(_reply(_payload(_article())), _fail())
    )
    first = await marketaux.news(symbol="AAPL")
    assert first.note is None
    clock.advance(_TTL_MS + 1)
    second = await marketaux.news(symbol="AAPL")
    assert len(requests) == 2
    assert second.count == 1
    assert second.note is not None
    assert "stale" in second.note


async def test_malformed_provider_reply_degrades_to_a_note() -> None:
    """Degrade to a note instead of raising on a malformed reply body."""
    marketaux, _, requests = _marketaux(_reply({"data": "not-a-list"}))
    summary = await marketaux.news(symbol="AAPL")
    assert summary.count == 0
    assert summary.note is not None
    assert "unavailable" in summary.note
    assert len(requests) == 1


def test_symbol_cleaning_strips_quote_suffixes() -> None:
    """Reduce exchange-style tickers to their crypto base."""
    assert client.clean_symbol("BTCUSDT") == ("BTC", True)
    assert client.clean_symbol("eth") == ("ETH", True)
    assert client.clean_symbol("AAPL") == ("AAPL", False)
    assert client.clean_symbol("USD") == ("USD", False)
    assert client.clean_symbol("") == ("", False)


def test_keyword_score_matches_whole_words_only() -> None:
    """Score by whole words, never substrings of longer words."""
    assert client.keyword_score("supply chain recall") == 0.0
    assert client.keyword_score("strong breakout rally") == 1.0
    assert client.keyword_score("crash and bubble") == -1.0


def test_label_and_tone_thresholds_match_the_ported_edges() -> None:
    """Map scores to the verdict labels and per-article tones."""
    assert client.label(0.3) == "Strongly Bullish"
    assert client.label(0.1) == "Bullish"
    assert client.label(0.0) == "Neutral"
    assert client.label(-0.1) == "Bearish"
    assert client.label(-0.3) == "Strongly Bearish"
    assert client.tone(0.1) == "bullish"
    assert client.tone(-0.1) == "bearish"
    assert client.tone(0.0) == "neutral"
