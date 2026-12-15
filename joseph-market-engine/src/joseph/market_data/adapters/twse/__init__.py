# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Taiwan Stock Exchange (TWSE) market-data adapter (official, free, no key).

Sources (all public, verified live 2026-11-23):

* Instruments: OpenAPI ``openapi.twse.com.tw/v1`` ``exchangeReport/
  STOCK_DAY_ALL`` (every listed security with the last session's values),
  ``opendata/t187ap03_L`` (listed companies), ``opendata/t187ap47_L``
  (listed funds, with the fund type and whether constituents are foreign),
  ``exchangeReport/TWT88U`` (first five trading days, no price limit) and
  ``exchangeReport/TWTAWU`` (trading suspensions). Common stocks and ETFs
  are listed; preferred shares, REITs, ETNs and the foreign-currency ETF
  counters (sixth code character K, M, S or C) are not.
* Daily history: ``www.twse.com.tw/rwd/zh/afterTrading/STOCK_DAY`` gives one
  month per request with ROC dates (``115/11/02``), comma-grouped numbers,
  volume in shares and raw (unadjusted) prices. Its own notes state that a
  day's statistics include regular, odd-lot, after-hours fixed-price and
  block trades (not auctions or tenders).
* Live data: MIS ``mis.twse.com.tw/stock/api/getStockInfo.jsp`` snapshots,
  batched (``ex_ch=tse_2330.tw|tse_0050.tw``). Cumulative volume ``v``, the
  latest tick volume ``tv`` and book sizes ``f``/``g`` are in board lots
  (1,000 shares) of the regular session; odd lots trade in a separate book
  (``getOddInfo.jsp``, sizes in shares) that is not used. ``z`` is a price
  only when a trade printed at the data time (``tlong``), otherwise ``-``;
  the ``trade`` object holds a recent trade (the MIS web page falls back to
  it) but was observed to lag behind the cumulative volume.
* MIS serves identical queries from a server cache: responses then carry
  ``exKey`` and ``cachedAlive`` (ms in cache). Polling one query every 5 s,
  109 of 120 responses were cached and per-symbol data times advanced every
  4-120 s. TWSE blocks clients above roughly 3 requests per 5 s (not
  published by TWSE; the figure reported by the twstock project), so each
  host (MIS, ``www`` and ``openapi``, which publishes no limit) is paced at
  one request per 2 s without bursts, at most 3 in any 5 s (token buckets
  set up in ``adapters/factory.py``). MIS also serves TPEx listings
  (``otc_6488.tw``, ``adapters/tpex.py``); both venues share the MIS
  bucket.
* Holidays: ``openapi.../holidaySchedule/holidaySchedule`` (the latest
  published year) and ``www.../rwd/zh/holidaySchedule/holidaySchedule``
  (per year). Entries named ...開始交易 or ...最後交易 are trading days;
  every other weekday entry is a closure added to the XTAI calendar.

``TaiwanExchangeAdapter`` holds what TWSE and TPEx share (MIS snapshots,
recording, monthly daily-report caching, XTAI alignment, the optional
SinoPac Shioaji source); ``TwseAdapter`` adds the TWSE listings, reports
and holiday schedule.

Intraday bars are reconstructed from MIS snapshots recorded while the
engine runs (``snapshot_bars``); there is no intraday history beyond what
was recorded. Recorded final minutes and their coverage are kept in a
``BarArchive`` (the trade recorder's database) so they survive restarts.
Bars are sparse (a minute or day without trades has no bar), so fetches
state their coverage: the recording's segments for intraday bars, the
STOCK_DAY months read for daily bars. Missing bars there are not gaps;
minutes the recorder did not see (before recording started, across a
polling gap) still are.

With ``JOSEPH_TW_DATA_SOURCE=sinopac`` (``adapters/sinopac/``) intraday
bars come from Shioaji kbars and ticks, seconds bars and trades from its
tick history and stream, books and snapshots from its bid/ask and tick
stream. Listings, tick ladders, limits and daily, weekly and monthly bars
stay official. Whenever Shioaji cannot serve a request (no login, used-up
data allowance, outage, spent query budget) the official sources serve it;
each one-minute bar comes from one source, and an aggregate whose minutes
come from different sources is not emitted (its slot is reported missing).
"""

from __future__ import annotations

from typing import TypeAlias

from joseph.market_data.adapters.twse import adapter
from joseph.market_data.adapters.twse import candle_bars
from joseph.market_data.adapters.twse import dates
from joseph.market_data.adapters.twse import instruments
from joseph.market_data.adapters.twse import mis_feed
from joseph.market_data.adapters.twse import venue_notes

# The cache and stream knobs below are read by ``adapter`` through this
# package, so replacing a name here changes what the adapter sees.
_KBAR_CACHE_DAYS = 300
"""``(code, day)`` kbar sessions kept in memory (least recent out)."""

_TICK_CACHE_DAYS = 20
"""``(code, day)`` tick histories kept in memory (least recent out)."""

_STREAM_IDLE_S = 1.0
"""Seconds without a feed event after which a stream sees ``idle``."""

OPENAPI_URL = adapter.OPENAPI_URL
WWW_URL = adapter.WWW_URL
MIS_URL = adapter.MIS_URL
DOCS_URL = adapter.DOCS_URL
MIS_SOURCE = adapter.MIS_SOURCE
MAX_MONTHS_PER_CALL = adapter.MAX_MONTHS_PER_CALL
COLD_MONTHS_PER_DAILY_CALL = adapter.COLD_MONTHS_PER_DAILY_CALL
COLD_MONTHS_PER_PERIODIC_CALL = adapter.COLD_MONTHS_PER_PERIODIC_CALL
POLL_INTERVAL_S = adapter.POLL_INTERVAL_S
Sleep: TypeAlias = adapter.Sleep
ARCHIVE_RETENTION_MS = adapter.ARCHIVE_RETENTION_MS
MAX_INTRADAY_SESSIONS = adapter.MAX_INTRADAY_SESSIONS
TaiwanExchangeAdapter = adapter.TaiwanExchangeAdapter
TwseAdapter = adapter.TwseAdapter
month_complete = candle_bars.month_complete
provider = candle_bars.provider
Layer: TypeAlias = candle_bars.Layer
combine_layers = candle_bars.combine_layers
aggregate_minutes = candle_bars.aggregate_minutes
roc_date = dates.roc_date
listing_date = dates.listing_date
number = dates.number
taipei_ms = dates.taipei_ms
taipei_date = dates.taipei_date
REST_SOURCE = instruments.REST_SOURCE
BOARD_LOT = instruments.BOARD_LOT
STOCK_TICKS = instruments.STOCK_TICKS
ETF_TICKS = instruments.ETF_TICKS
ListingMeta = instruments.ListingMeta
etf_asset_class = instruments.etf_asset_class
etf_price_limit = instruments.etf_price_limit
parse_instruments = instruments.parse_instruments
schedule_closures = instruments.schedule_closures
parse_holidays_openapi = instruments.parse_holidays_openapi
parse_holidays_rwd = instruments.parse_holidays_rwd
parse_stock_day = instruments.parse_stock_day
MIS_MARKET = mis_feed.MIS_MARKET
MisQuote = mis_feed.MisQuote
parse_mis_record = mis_feed.parse_mis_record
mis_key = mis_feed.mis_key
MisClient = mis_feed.MisClient
MIS_NOTES = venue_notes.MIS_NOTES
MIS_SECONDS_NOTE = venue_notes.MIS_SECONDS_NOTE
sinopac_notes = venue_notes.sinopac_notes
