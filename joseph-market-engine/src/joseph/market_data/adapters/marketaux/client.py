# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Licensed news and entity sentiment from the Marketaux API.

Ported from the TradingMCP ``marketaux_service``: one ``GET
/v1/news/all`` request per symbol (or category) serves both use cases,
because the articles are the news and their ``entities[]`` sentiment
scores are the sentiment.

Free-tier budget design (ported): a hard daily budget (default 90,
``JOSEPH_MARKETAUX_DAILY_BUDGET``) is reserved before each live request;
once spent, cached articles serve as ``stale`` and unknown symbols
answer ``unavailable`` with a note, so provider or budget trouble
degrades to a note instead of raising into the route. Missing
configuration is the one exception: it raises
``MarketauxNotConfiguredError`` (a 503), because no amount of caching
helps until an operator sets ``JOSEPH_MARKETAUX_API_KEY``. The free
tier allows about 100 requests per day (marketaux.com).

Sentiment verdict (ported): per article, the mean of the entity scores
whose symbol matches the queried ticker (any scored entity when the
ticker has none); articles without entity scores fall back to
whole-word keyword scoring of the headline and description. The verdict
is the mean of the article scores rounded to three decimals, labelled
by threshold (``> 0.2`` Strongly Bullish, ``> 0.05`` Bullish,
``< -0.2`` Strongly Bearish, ``< -0.05`` Bearish, else Neutral).
Scores stay ``float``: the provider publishes ratios, not money or
sizes, so the engine's ``Decimal`` rule does not apply.
"""

from __future__ import annotations

import datetime
import re
from typing import Any
from typing import Literal
from typing import TypeAlias

from joseph.domain import clock as clock_lib
from joseph.domain import errors
from joseph.market_data.adapters import http
from joseph.market_data.adapters.marketaux import config
from joseph.market_data.adapters.marketaux import errors as marketaux_errors
from joseph.market_data.adapters.marketaux import models

API_URL = "https://api.marketaux.com"
"""Provider origin (no trailing slash)."""
NEWS_PATH = "/v1/news/all"
"""The licensed news endpoint (query parameters carry the filters)."""
DOCS_URL = "https://www.marketaux.com/documentation"
"""Provider API documentation."""
SOURCE = "marketaux"
"""Provenance label carried by every response."""
ARTICLES_PER_REQUEST = 3
"""Articles per live fetch (the ported service's free-plan shape)."""

_TTL_MS = 4 * 3_600 * 1_000
"""How long fetched articles stay fresh (four hours, ported)."""
_CACHE_MAX_ENTRIES = 500
"""Cached article lists kept in memory (the oldest is evicted beyond)."""
_SUMMARY_CHARS = 300
"""Character cap of a news item summary (ported)."""
_TITLE_CHARS = 120
"""Character cap of a top-post title (ported)."""
_TOP_POSTS = 5
"""Articles carried in the sentiment report's top list (ported)."""
_STRONG_EDGE = 0.2
"""Score edge of a ``Strongly`` verdict (ported)."""
_DIRECTIONAL_EDGE = 0.05
"""Score edge of a directional (non-neutral) verdict (ported)."""
_CRYPTO_SEARCH = "cryptocurrency OR bitcoin"
"""Text search behind the no-symbol crypto category feed (ported)."""
_QUOTE_SUFFIXES = ("USDT", "USDC", "BUSD", "PERP", "USD")
"""Suffixes of exchange-style crypto tickers (``BTCUSDT`` -> ``BTC``)."""
_KNOWN_CRYPTO_BASES = frozenset(
    {
        "BTC",
        "ETH",
        "SOL",
        "XRP",
        "BNB",
        "ADA",
        "DOGE",
        "AVAX",
        "DOT",
        "LINK",
        "TRX",
        "TON",
        "PEPE",
        "AAVE",
        "HYPE",
        "TAO",
        "WLD",
        "SUI",
        "NEAR",
        "LTC",
    }
)
"""Bare tickers known to be crypto even without a quote suffix (ported)."""
_KEYWORDS_BULLISH = (
    "buy",
    "bull",
    "moon",
    "pump",
    "long",
    "call",
    "up",
    "gain",
    "strong",
    "breakout",
    "bullish",
    "rally",
    "surge",
    "upside",
    "accumulate",
    "undervalued",
    "support",
    "bottom",
    "recovery",
)
"""Words marking bullish headline text (ported keyword fallback)."""
_KEYWORDS_BEARISH = (
    "sell",
    "bear",
    "dump",
    "short",
    "put",
    "down",
    "loss",
    "weak",
    "crash",
    "drop",
    "bearish",
    "tank",
    "decline",
    "downside",
    "overvalued",
    "resistance",
    "top",
    "overbought",
    "bubble",
)
"""Words marking bearish headline text (ported keyword fallback)."""
_TAG_PATTERN = re.compile(r"<[^>]+>")
_WORD_PATTERN = re.compile(r"[a-z]+")

Freshness: TypeAlias = Literal["live", "cached", "stale", "unavailable"]
"""How an article list was produced (``live``/``cached`` are usable)."""


def clean_symbol(symbol: str) -> tuple[str, bool]:
    """Reduces a raw ticker to its Marketaux query base.

    ``BTCUSDT`` becomes ``("BTC", True)`` and ``AAPL`` stays
    ``("AAPL", False)``; bare tickers of known coins are crypto even
    without a quote suffix (ported).

    Args:
        symbol: Raw ticker text.

    Returns:
        ``(base, is_crypto)``.
    """
    base = (symbol or "").upper().strip()
    is_crypto = False
    for suffix in _QUOTE_SUFFIXES:
        if base.endswith(suffix) and len(base) > len(suffix) + 1:
            base = base[: -len(suffix)]
            is_crypto = True
            break
    if base in _KNOWN_CRYPTO_BASES:
        is_crypto = True
    return base, is_crypto


def clean_text(text: str) -> str:
    """Strips HTML markup and the common entities from provider text.

    Args:
        text: Raw description or snippet.

    Returns:
        Cleaned text without tags or ``&amp;``-style entities (ported).
    """
    stripped = _TAG_PATTERN.sub("", text or "")
    for entity, char in (
        ("&amp;", "&"),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&nbsp;", " "),
    ):
        stripped = stripped.replace(entity, char)
    return stripped.strip()


def keyword_score(text: str) -> float:
    """Scores headline text by whole-word keyword hits.

    Whole words only: substring checks scored ``up`` inside ``supply``
    and ``call`` inside ``recall``, which corrupted the verdict (the
    ported service fixed the same bug).

    Args:
        text: Headline and description text.

    Returns:
        ``(bullish - bearish) / hits`` in ``[-1, 1]``; ``0.0`` without
        any keyword hit.
    """
    words = set(_WORD_PATTERN.findall((text or "").lower()))
    bullish = sum(1 for word in _KEYWORDS_BULLISH if word in words)
    bearish = sum(1 for word in _KEYWORDS_BEARISH if word in words)
    total = bullish + bearish
    if total == 0:
        return 0.0
    return (bullish - bearish) / total


def label(score: float) -> str:
    """Maps a mean sentiment score to its verdict label.

    Args:
        score: Mean article score in ``[-1, 1]``.

    Returns:
        One of ``Strongly Bullish``, ``Bullish``, ``Neutral``,
        ``Bearish``, ``Strongly Bearish`` (thresholds ported).
    """
    if score > _STRONG_EDGE:
        return "Strongly Bullish"
    if score > _DIRECTIONAL_EDGE:
        return "Bullish"
    if score < -_STRONG_EDGE:
        return "Strongly Bearish"
    if score < -_DIRECTIONAL_EDGE:
        return "Bearish"
    return "Neutral"


def tone(score: float) -> str:
    """Labels one article's sentiment for the report's top list.

    Args:
        score: Article score in ``[-1, 1]``.

    Returns:
        ``bullish``, ``bearish`` or ``neutral`` (edges ported).
    """
    if score > _DIRECTIONAL_EDGE:
        return "bullish"
    if score < -_DIRECTIONAL_EDGE:
        return "bearish"
    return "neutral"


def article_score(row: dict[str, Any], base: str) -> float:
    """Scores one article from its entity sentiment or its text.

    Args:
        row: One provider article row.
        base: Upper-case base ticker of the query (``""`` for none).

    Returns:
        Mean entity score whose symbol matches ``base`` (any scored
        entity when ``base`` matches none), else the keyword score of
        the headline and description (ported).
    """
    entities = row.get("entities")
    if not isinstance(entities, list):
        entities = []
    exact: list[float] = []
    scored: list[float] = []
    for entity in entities:
        if not isinstance(entity, dict):
            continue
        score = entity.get("sentiment_score")
        if not isinstance(score, int | float):
            continue
        scored.append(float(score))
        if not base or str(entity.get("symbol", "")).upper() == base:
            exact.append(float(score))
    chosen = exact if exact else scored
    if chosen:
        return sum(chosen) / len(chosen)
    text = f"{row.get('title', '')} {row.get('description', '')}"
    return keyword_score(text)


def _query(
    base: str, is_crypto: bool, category: models.NewsCategory
) -> dict[str, str]:
    """Builds the search parameters for one article fetch.

    Crypto tickers are not reliably in the provider's symbol index, so
    they go through ``search``; equities go through ``symbols``
    (ported).

    Args:
        base: Upper-case base ticker (``""`` for a category feed).
        is_crypto: Whether the base ticker is crypto.
        category: News category of the feed.

    Returns:
        Query parameters; the client adds the fixed defaults.
    """
    if base:
        return {"search": base} if is_crypto else {"symbols": base}
    if category == "crypto":
        return {"search": _CRYPTO_SEARCH}
    return {}


def _iso_timestamp(now_ms: int) -> str:
    """Formats epoch milliseconds as an ISO 8601 UTC timestamp.

    Args:
        now_ms: UTC epoch milliseconds.

    Returns:
        Timestamp text such as ``2026-12-16T12:00:00+00:00``.
    """
    moment = datetime.datetime.fromtimestamp(now_ms / 1000, datetime.UTC)
    return moment.isoformat()


def _iso_date(now_ms: int) -> str:
    """Returns the UTC calendar day of a timestamp.

    Args:
        now_ms: UTC epoch milliseconds.

    Returns:
        Day key (``YYYY-MM-DD``) of the budget counter (ported).
    """
    day = datetime.datetime.fromtimestamp(now_ms / 1000, datetime.UTC).date()
    return day.isoformat()


class MarketauxClient:
    """Fetches licensed news and aggregates entity sentiment.

    Attributes:
        config: Credentials and daily budget.
        client: Rate-limited HTTP client for ``API_URL``.
        clock: Time source for TTL, budget days and timestamps.
    """

    def __init__(
        self,
        cfg: config.MarketauxConfig,
        client: http.VenueHttp,
        clock: clock_lib.Clock,
    ) -> None:
        """Binds configuration, transport and clock without fetching.

        Args:
            cfg: Credentials and daily budget.
            client: Rate-limited client for ``API_URL``.
            clock: Time source.
        """
        self.config = cfg
        self.client = client
        self.clock = clock
        self._cache: dict[str, tuple[int, list[dict[str, Any]]]] = {}
        self._budget_day = ""
        self._budget_used = 0

    async def news(
        self,
        *,
        symbol: str | None = None,
        category: models.NewsCategory = "stocks",
        limit: int = 10,
    ) -> models.NewsSummary:
        """Loads the licensed news feed for a symbol or category.

        Args:
            symbol: Ticker filter, or ``None`` for the category feed.
            category: ``crypto``, ``stocks`` or ``all``.
            limit: Articles to return (the route clamps 1..50).

        Returns:
            News items in the provider's order, with ``count``,
            provenance and a note when the feed is stale or
            unavailable.

        Raises:
            marketaux_errors.MarketauxNotConfiguredError: Without an
                API token (rendered as a 503 by the API layer).
        """
        self._require_configured()
        articles, freshness = await self._articles(symbol, category)
        items = [
            models.NewsItem(
                title=str(row.get("title") or ""),
                url=str(row.get("url") or ""),
                published=str(row.get("published_at") or ""),
                summary=clean_text(
                    str(row.get("description") or row.get("snippet") or "")
                )[:_SUMMARY_CHARS],
                source=str(row.get("source") or "Marketaux"),
            )
            for row in articles[:limit]
        ]
        note = None
        if freshness in ("stale", "unavailable"):
            note = (
                f"news {freshness}: daily news budget exhausted or "
                "provider unreachable"
            )
        return models.NewsSummary(
            symbol=symbol,
            category=category,
            count=len(items),
            items=items,
            provider=SOURCE,
            timestamp=_iso_timestamp(self.clock.now_ms()),
            note=note,
        )

    async def sentiment(
        self,
        *,
        symbol: str,
        category: models.NewsCategory = "all",
    ) -> models.SentimentReport:
        """Builds the news-driven sentiment verdict for one symbol.

        Args:
            symbol: Ticker to analyze.
            category: ``crypto``, ``stocks`` or ``all``.

        Returns:
            Mean score, label, counts, top articles and a note when
            the feed is stale or unavailable.

        Raises:
            marketaux_errors.MarketauxNotConfiguredError: Without an
                API token.
        """
        self._require_configured()
        base, _ = clean_symbol(symbol)
        articles, freshness = await self._articles(symbol, category)
        scores: list[float] = []
        top: list[models.SentimentArticle] = []
        for row in articles:
            score = article_score(row, base)
            scores.append(score)
            top.append(
                models.SentimentArticle(
                    title=str(row.get("title") or "")[:_TITLE_CHARS],
                    url=str(row.get("url") or ""),
                    sentiment=tone(score),
                    source=str(row.get("source") or "Marketaux"),
                    published=str(row.get("published_at") or ""),
                )
            )
        average = round(sum(scores) / len(scores), 3) if scores else 0.0
        note = None
        if freshness in ("stale", "unavailable"):
            note = (
                f"sentiment {freshness}: daily news budget exhausted or "
                "provider unreachable"
            )
        return models.SentimentReport(
            symbol=(symbol or "").upper(),
            sentiment_score=average,
            sentiment_label=label(average),
            posts_analyzed=len(scores),
            bullish_count=sum(1 for s in scores if s > _DIRECTIONAL_EDGE),
            bearish_count=sum(1 for s in scores if s < -_DIRECTIONAL_EDGE),
            neutral_count=sum(
                1
                for s in scores
                if -_DIRECTIONAL_EDGE <= s <= _DIRECTIONAL_EDGE
            ),
            top_posts=top[:_TOP_POSTS],
            sources=["Marketaux news"],
            provider=SOURCE,
            timestamp=_iso_timestamp(self.clock.now_ms()),
            note=note,
        )

    async def close(self) -> None:
        """Closes the underlying HTTP client when owned."""
        await self.client.close()

    def _require_configured(self) -> None:
        """Rejects the call when the API token is missing.

        Raises:
            marketaux_errors.MarketauxNotConfiguredError: Always
                without a token, naming the variable and the free tier.
        """
        if not self.config.configured:
            raise marketaux_errors.MarketauxNotConfiguredError(
                "Marketaux news is not configured: set "
                "JOSEPH_MARKETAUX_API_KEY (a free-tier token, about 100 "
                "requests per day, is available at marketaux.com)"
            )

    def _budget_left(self, now_ms: int) -> int:
        """Returns the requests left in the current UTC day.

        The counter resets when the UTC date changes (ported).

        Args:
            now_ms: Current time, epoch milliseconds.

        Returns:
            Budget minus the requests already spent today.
        """
        day = _iso_date(now_ms)
        if day != self._budget_day:
            self._budget_day = day
            self._budget_used = 0
        return self.config.daily_budget - self._budget_used

    def _reserve(self) -> None:
        """Spends one unit of the daily budget.

        Callers check ``_budget_left`` and reserve synchronously (no
        ``await`` between the two), which keeps the pair atomic on the
        event loop.
        """
        self._budget_used += 1

    async def _articles(
        self, symbol: str | None, category: models.NewsCategory
    ) -> tuple[list[dict[str, Any]], Freshness]:
        """Returns the cached or freshly fetched article rows.

        The daily budget is reserved before the live request; a spent
        budget serves the stale entry or nothing. A live request that
        fails (transport, HTTP status or malformed body) falls back to
        the stale entry and only then to an empty list, so provider
        trouble degrades to a note instead of an exception (ported).

        Args:
            symbol: Ticker filter, or ``None`` for the category feed.
            category: News category of the feed.

        Returns:
            Article rows and their freshness.
        """
        if symbol:
            base, is_crypto = clean_symbol(symbol)
            key = f"sym:{base}"
        else:
            base, is_crypto = "", category == "crypto"
            key = f"cat:{category}"
        now = self.clock.now_ms()
        hit = self._cache.get(key)
        if hit is not None and now - hit[0] < _TTL_MS:
            return hit[1], "cached"
        if self._budget_left(now) <= 0:
            if hit is not None:
                return hit[1], "stale"
            return [], "unavailable"
        self._reserve()
        try:
            rows = await self._fetch(_query(base, is_crypto, category))
        except errors.VenueUnavailableError:
            rows = None
        if (
            rows is not None
            and base
            and not is_crypto
            and not rows
            and self._budget_left(now) > 0
        ):
            # An equity lookup that came back empty may still be a coin
            # the symbol index misses: one text-search retry, budget
            # permitting (ported).
            self._reserve()
            try:
                rows = await self._fetch({"search": base})
            except errors.VenueUnavailableError:
                rows = None
        if rows is None:
            hit = self._cache.get(key)
            if hit is not None:
                return hit[1], "stale"
            return [], "unavailable"
        self._cache_put(key, now, rows)
        return rows, "live"

    async def _fetch(
        self, params: dict[str, str]
    ) -> list[dict[str, Any]] | None:
        """Performs one live request and parses its article rows.

        Args:
            params: Query parameters beyond the fixed defaults.

        Returns:
            Article rows, or ``None`` when the provider failed.

        Raises:
            errors.VenueUnavailableError: On a malformed reply body.
        """
        query: dict[str, str] = {
            "api_token": self.config.api_key or "",
            "language": "en",
            "filter_entities": "true",
            "limit": str(ARTICLES_PER_REQUEST),
            **params,
        }
        payload = await self.client.get(NEWS_PATH, query)
        rows = payload.get("data") if isinstance(payload, dict) else None
        if not isinstance(rows, list):
            raise errors.VenueUnavailableError(
                "marketaux returned a malformed news reply"
            )
        return rows

    def _cache_put(
        self, key: str, now_ms: int, rows: list[dict[str, Any]]
    ) -> None:
        """Stores a fetch result, evicting the oldest entry past the cap.

        Args:
            key: Cache key of the symbol or category.
            now_ms: Fetch time, epoch milliseconds.
            rows: Article rows to cache.
        """
        self._cache[key] = (now_ms, rows)
        if len(self._cache) > _CACHE_MAX_ENTRIES:
            oldest = min(self._cache, key=lambda entry: self._cache[entry][0])
            del self._cache[oldest]
