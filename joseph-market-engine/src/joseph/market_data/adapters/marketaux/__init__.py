# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Licensed news and entity sentiment from the Marketaux API.

One upstream fetch per symbol serves both use cases ported from the
TradingMCP Marketaux service: the news summary (``GET /v1/news``) and
the news-driven sentiment verdict (``GET /v1/news/sentiment``). The
articles are the news; their entity sentiment scores are the sentiment.

The free tier allows about 100 requests per day
(https://www.marketaux.com), so the client keeps a hard daily budget
(default 90, ``JOSEPH_MARKETAUX_DAILY_BUDGET``), caches each fetch for
four hours and serves stale headlines instead of empty ones once the
budget is spent. ``JOSEPH_MARKETAUX_API_KEY`` gates the adapter:
without a token both routes raise ``MarketauxNotConfiguredError``,
which the API layer renders as a 503 "not configured" ErrorResponse.
Enable the key at marketaux.com (free tier) to serve live news.
"""

from joseph.market_data.adapters.marketaux import client
from joseph.market_data.adapters.marketaux import config
from joseph.market_data.adapters.marketaux import errors
from joseph.market_data.adapters.marketaux import models
from joseph.market_data.adapters.marketaux import router

# Public surface: consumers import the package, so every name the
# adapter and its router expose is re-exported here (the ``alpaca``
# pattern).
API_URL = client.API_URL
ARTICLES_PER_REQUEST = client.ARTICLES_PER_REQUEST
article_score = client.article_score
build_router = router.build_router
clean_symbol = client.clean_symbol
clean_text = client.clean_text
DEFAULT_DAILY_BUDGET = config.DEFAULT_DAILY_BUDGET
DOCS_URL = client.DOCS_URL
Freshness = client.Freshness
keyword_score = client.keyword_score
label = client.label
MarketauxClient = client.MarketauxClient
MarketauxConfig = config.MarketauxConfig
MarketauxNotConfiguredError = errors.MarketauxNotConfiguredError
NEWS_PATH = client.NEWS_PATH
NewsCategory = models.NewsCategory
NewsItem = models.NewsItem
NewsSummary = models.NewsSummary
SentimentArticle = models.SentimentArticle
SentimentReport = models.SentimentReport
SOURCE = client.SOURCE
tone = client.tone
