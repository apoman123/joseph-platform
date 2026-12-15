# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""SinoPac Shioaji market data for TWSE and TPEx (optional, credential-gated).

``JOSEPH_TW_DATA_SOURCE=sinopac`` with a SinoPac Shioaji API key
(``JOSEPH_SINOPAC_API_KEY[_FILE]``, ``JOSEPH_SINOPAC_SECRET_KEY[_FILE]``;
market data needs no CA certificate) lets the TWSE and TPEx adapters
(``twse.TaiwanExchangeAdapter``) take bars, trades and books from Shioaji.
The SDK is the optional extra ``sinopac`` (``shioaji``, SinoPac's
proprietary binary wheels). Verified against the Shioaji 1.7.11 type stubs
(``shioaji/_core.pyi``) and https://sinotrade.github.io/ (2026-11-23):

* ``sj.Shioaji(simulation=False)``; ``api.login(api_key, secret_key,
  subscribe_trade=...)``; ``api.usage()`` -> ``UsageOut(connections,
  bytes, limit_bytes, remaining_bytes)``; ``api.contracts.stocks.TSE[code]``
  and ``.OTC[code]`` (TWSE and TPEx contract groups).
* ``api.kbars(contract, start="YYYY-MM-DD", end=...)`` -> ``KBars`` columns
  ``ts, Open, High, Low, Close, Volume, Amount``; at most 30 days per query;
  stock history from 2020-03-02 (tutor/market_data/historical). The
  documented 2330 example has 270 bars per day labeled 09:01 to 13:30, so a
  kbar is labeled by the *end* of its minute; its ``Amount`` is about
  ``Close * Volume * 1000``, so ``Volume`` is in board lots.
* ``api.ticks(contract, date="YYYY-MM-DD")`` (``query_type`` defaults to
  ``AllDay``) -> ``Ticks`` columns ``ts, close, volume, bid_price,
  bid_volume, ask_price, ask_volume, tick_type``.
* ``ts`` values are epoch nanoseconds of *Taipei wall-clock* time: the
  documented ``1779094808306075000`` is printed as 2026-05-18 09:00:08.306
  (inferred from the examples; the page states no time zone).
* ``api.subscribe(contract, quote_type="tick"|"bid_ask", intraday_odd=False,
  version=sj.QuoteVersion.v1)`` (``api.quote.subscribe`` is a deprecated
  proxy in 1.7.11); callbacks ``set_on_tick_stk_v1_callback`` and
  ``set_on_bidask_stk_v1_callback`` (the stubs pass the quote alone, the
  docs ``(exchange, quote)``: the last argument is used) and
  ``set_event_callback(cb(resp_code, event_code, info, event))``.
  ``TickSTKv1``: ``datetime``, ``close`` (str), ``volume`` and
  ``total_volume`` (board lots for common stock), ``tick_type``,
  ``price_chg``, ``open``/``high``/``low``, ``simtrade`` (試撮, trial
  matching, not a trade), ``intraday_odd``; ``BidAskSTKv1``: five-level
  ``bid_price``/``ask_price`` (str) and ``bid_volume``/``ask_volume``
  (lots).
* ``tick_type``: Python docs "內外盤別{1: 外盤, 2: 內盤, 0: 無法判定}"
  (English "{1: ask, 2: bid, 0: unknown}"); the C# docs print 1 and 2 the
  other way round. Neither says the exchange reports it, and code 0
  ("cannot be determined") marks it as a classification, so buy volume is
  labeled ``classified``, never ``taker``. The documented samples fit the
  Python mapping when their bid/ask is the book after the trade.
* Limits (tutor/limit): 50 market-data queries (``ticks``, ``kbars``,
  ``snapshots``, ...) per 10 s; during trading hours at most 10 ``ticks``
  and 270 ``kbars`` queries; 200 subscriptions; 5 connections per person
  and 1,000 logins a day; a daily data allowance of 500 MB (no API trading
  in 30 days), 2 GB or 10 GB by the 30-day API trading value, reset at
  08:00 Taipei. Over the allowance ``ticks``/``kbars``/``snapshots`` return
  empty values (1.7.11 also has ``MarketDataQueryUsageLimitError``); over a
  rate limit the service is suspended for a minute.

``SinopacSource`` owns the one Shioaji login shared by the TWSE and TPEx
adapters: pacing, the trading-hours query budgets, failure states (quota
until the 08:00 reset, login retries, outages) and the live tick and
bid/ask streams (``Feed`` per code). Shioaji calls block, so they run in a
worker thread one at a time; SDK callbacks hop onto the event loop.
"""

from __future__ import annotations

import importlib  # noqa: F401 - the SDK import seam the tests patch.
from typing import TypeAlias

from joseph.market_data.adapters.sinopac import constants
from joseph.market_data.adapters.sinopac import credentials
from joseph.market_data.adapters.sinopac import feeds
from joseph.market_data.adapters.sinopac import parsing
from joseph.market_data.adapters.sinopac import sdk
from joseph.market_data.adapters.sinopac import source
from joseph.market_data.adapters.sinopac import times

# Public surface: consumers import the package, so every former
# module-level name is re-exported here.
BOOK_SOURCE = constants.BOOK_SOURCE
DAY_SETTLE_MS = constants.DAY_SETTLE_MS
DOCS_URL = constants.DOCS_URL
HISTORY_FLOOR = constants.HISTORY_FLOOR
INTRADAY_KBARS_LIMIT = constants.INTRADAY_KBARS_LIMIT
INTRADAY_TICKS_LIMIT = constants.INTRADAY_TICKS_LIMIT
KBAR_SETTLE_MS = constants.KBAR_SETTLE_MS
KBARS_MAX_DAYS = constants.KBARS_MAX_DAYS
KBAR_SOURCE = constants.KBAR_SOURCE
LOT = constants.LOT
MAX_SUBSCRIPTIONS = constants.MAX_SUBSCRIPTIONS
SOURCE = constants.SOURCE
TICK_SOURCE = constants.TICK_SOURCE
WATCH_TTL_MS = constants.WATCH_TTL_MS
SinopacConfig = credentials.SinopacConfig
DayTicks = parsing.DayTicks
error_kind = sdk.error_kind
in_trading_hours = times.in_trading_hours
local_ms = times.local_ms
minute_bars = parsing.minute_bars
parse_book = parsing.parse_book
parse_kbars = parsing.parse_kbars
parse_ticks = parsing.parse_ticks
quota_reset_ms = times.quota_reset_ms
settled_ms = times.settled_ms
taipei_day = times.taipei_day
tick_side = parsing.tick_side
trade_id = parsing.trade_id
wall_ms = times.wall_ms
whole_minutes = parsing.whole_minutes
Event = feeds.Event
Feed = feeds.Feed
LiveQuote = feeds.LiveQuote
Segment = feeds.Segment
Runner: TypeAlias = sdk.Runner
SjDataClient = sdk.SjDataClient
SjDataFactory = sdk.SjDataFactory
ShioajiDataFactory = sdk.ShioajiDataFactory
SinopacSource = source.SinopacSource

# Private seams the tests reach through the package.
_trade = parsing._trade
_thread_runner = sdk._thread_runner
_session_of = times._session_of
_optional_decimal = feeds._optional_decimal
_decimal_or = feeds._decimal_or
