# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Response contracts of the licensed news and sentiment routes.

Shapes follow the ported TradingMCP service, including its legacy
``posts_analyzed`` and ``top_posts`` names for news articles. Sentiment
scores stay ``float``: Marketaux publishes ratios in ``[-1, 1]``, not
prices or quantities, so the engine's ``Decimal`` rule for money and
sizes adds nothing here; counts are ``int``.
"""

from __future__ import annotations

from typing import Literal
from typing import TypeAlias

import pydantic

NewsCategory: TypeAlias = Literal["crypto", "stocks", "all"]
"""News category: crypto coverage, equities, or everything."""


class NewsItem(pydantic.BaseModel):
    """One licensed news article.

    Attributes:
        title: Headline as published.
        url: Canonical article link.
        published: Publication timestamp text from the provider.
        summary: Cleaned description, at most 300 characters.
        source: Publisher name.
    """

    title: str
    url: str
    published: str
    summary: str
    source: str


class NewsSummary(pydantic.BaseModel):
    """The news feed for one symbol or category.

    Attributes:
        symbol: Requested ticker, or ``None`` for a category feed.
        category: Requested category.
        count: Articles returned.
        items: Articles in the provider's order.
        provider: Always ``"marketaux"``.
        timestamp: Response time, ISO 8601 UTC.
        note: Why the feed is stale or unavailable, else ``None``.
    """

    symbol: str | None
    category: NewsCategory
    count: int
    items: list[NewsItem]
    provider: str
    timestamp: str
    note: str | None = None


class SentimentArticle(pydantic.BaseModel):
    """One article behind the sentiment verdict.

    Attributes:
        title: Headline, at most 120 characters.
        url: Canonical article link.
        sentiment: ``bullish``, ``bearish`` or ``neutral``.
        source: Publisher name.
        published: Publication timestamp text from the provider.
    """

    title: str
    url: str
    sentiment: str
    source: str
    published: str


class SentimentReport(pydantic.BaseModel):
    """The news-driven sentiment verdict for one symbol.

    Attributes:
        symbol: Upper-case ticker that was analyzed.
        sentiment_score: Mean article score in ``[-1, 1]``, rounded to
            three decimals; ``0.0`` when nothing carried a score.
        sentiment_label: Verdict for the score (``client.label``).
        posts_analyzed: Articles scored (news; the ported name).
        bullish_count: Articles scoring above ``0.05``.
        bearish_count: Articles scoring below ``-0.05``.
        neutral_count: Articles within ``[-0.05, 0.05]``.
        top_posts: First five articles with their own sentiment.
        sources: Provider attribution labels.
        provider: Always ``"marketaux"``.
        timestamp: Response time, ISO 8601 UTC.
        note: Why the feed is stale or unavailable, else ``None``.
    """

    symbol: str
    sentiment_score: float
    sentiment_label: str
    posts_analyzed: int
    bullish_count: int
    bearish_count: int
    neutral_count: int
    top_posts: list[SentimentArticle]
    sources: list[str]
    provider: str
    timestamp: str
    note: str | None = None
