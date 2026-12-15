# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""US stocks and ETFs listed on Nasdaq, NYSE and Cboe BZX, via Alpaca.

Instruments come from the official Nasdaq Trader symbol directory (free, no
key; ``nasdaqlisted.txt`` and ``otherlisted.txt``, verified 2026-11-23):
pipe-separated with a ``File Creation Time`` footer, a ``Test Issue`` flag
and an ``ETF`` flag. ``otherlisted`` exchange codes: ``N`` NYSE, ``P`` NYSE
Arca, ``A`` NYSE American (all venue ``nyse``) and ``Z`` Cboe BZX (venue
``cboe``, e.g. GOVT and many other ETFs). ``V`` IEX, ``M`` NYSE Texas and
``F`` TXSE listings are skipped (on 2026-11-23 IEX and NYSE Texas listed
only test issues).
Class shares are ``BRK.B`` in both files and in Alpaca; preferreds
(``ABR$D``), units (``.U``), warrants (``.W``) and rights (``.R``) of
``otherlisted`` are skipped because their Alpaca symbol form is unverified.

Market data needs an Alpaca key (the free plan suffices; without a key the
fixtures follow the documented shapes):

* REST ``https://data.alpaca.markets/v2/stocks/{symbol}/bars|trades|quotes``
  and ``/v2/stocks/snapshots``, headers ``APCA-API-KEY-ID`` and
  ``APCA-API-SECRET-KEY``, ``limit`` up to 10000 with ``next_page_token``.
  ``end`` is inclusive, so an exclusive end is sent 1 ms earlier.
  The free plan allows 200 requests per minute and SIP history except the
  latest 15 minutes; historical ``feed`` is ``iex`` or ``sip`` (the latest
  and snapshot endpoints also accept ``delayed_sip``).
* WebSocket ``wss://stream.data.alpaca.markets/v2/{iex|sip|delayed_sip}``:
  ``[{"T":"success","msg":"connected"}]``, then ``{"action":"auth",...}``
  within 10 s, then ``subscribe`` messages. The free plan allows one
  connection per endpoint (error 406 otherwise) and 30 symbols, so one
  multiplexed connection (``AlpacaStream``) serves every subscription.
* Minute bars (``b``) arrive right after each minute with the previous
  minute's trades (extended hours included); ``updatedBars`` (``u``) revise
  them after late trades; daily bars (``d``) carry the whole New York day.
  Alpaca's ``1Hour`` bars are clock aligned, so 1h and other intraday bars
  are aggregated from session minute bars on the XNYS grid; daily bars are
  re-stamped from New York midnight to the XNYS session.
* Quote sizes are in shares (round lots before 2025-11-03, per the REST
  reference).

Closing prints. The closing cross is stamped just after the close, so
Alpaca puts it in the minute after the session (16:00, or 13:00 on an
early close), together with post-market trades. On the consolidated feeds
(``sip``, ``delayed_sip``) each session's closing window ``[close,
close + 60 s)`` is read once per symbol from the historical trades endpoint
(one request of up to 10,000 trades, ``sort=asc``; the cross prints at the
start of the window) and its condition-``6`` prints fold into the session's
last minute bar (``us_trade_bars.with_closing_prints``), for history, polls
and the live stream alike; 1h/4h bars aggregate the folded minute. The
prints are cached per symbol and session (``AlpacaSource.closing_prints``).
A history fetch sends at most ``CLOSING_REQUESTS_PER_FETCH`` such requests
(newest sessions first) and all fetches and streams together at most
``CLOSING_REQUESTS_PER_MINUTE`` per rolling minute, inside Alpaca's 200
requests per minute. A session whose prints are not known yet (its window
has not passed, or the budget is spent) keeps its last minute bar open and
that minute out of coverage, so a later fetch completes it. The ``iex``
feed carries no closing cross for these listings and reads nothing.
"""

from joseph.market_data.adapters.alpaca import adapter
from joseph.market_data.adapters.alpaca import bars
from joseph.market_data.adapters.alpaca import constants
from joseph.market_data.adapters.alpaca import credentials
from joseph.market_data.adapters.alpaca import directory
from joseph.market_data.adapters.alpaca import rest
from joseph.market_data.adapters.alpaca import stamps
from joseph.market_data.adapters.alpaca import stream
from joseph.market_data.adapters.alpaca import tape

# Public surface: consumers import the package, so every former
# module-level name is re-exported here.
AlpacaAdapter = adapter.AlpacaAdapter
AlpacaConfig = credentials.AlpacaConfig
AlpacaSource = rest.AlpacaSource
AlpacaStream = stream.AlpacaStream
BOND_ETFS = directory.BOND_ETFS
CLOSING_REQUESTS_PER_FETCH = constants.CLOSING_REQUESTS_PER_FETCH
CLOSING_REQUESTS_PER_MINUTE = constants.CLOSING_REQUESTS_PER_MINUTE
DATA_URL = constants.DATA_URL
DOCS_URL = constants.DOCS_URL
Feed = credentials.Feed
HEATMAP_REQUESTS_PER_MINUTE = constants.HEATMAP_REQUESTS_PER_MINUTE
HEATMAP_SYMBOLS_PER_REQUEST = constants.HEATMAP_SYMBOLS_PER_REQUEST
MAX_PAGES = constants.MAX_PAGES
NASDAQ_LISTED = directory.NASDAQ_LISTED
OTHER_LISTED = directory.OTHER_LISTED
QuoteBook = tape.QuoteBook
RequestBudget = rest.RequestBudget
SOURCE = constants.SOURCE
STREAM_URL = constants.STREAM_URL
SYMDIR_URL = directory.SYMDIR_URL
Sleep = stream.Sleep
TICK_LADDER = directory.TICK_LADDER
VENUES = directory.VENUES
alpaca_symbol = directory.alpaca_symbol
bond_class = directory.bond_class
changed_candle = tape.changed_candle
classify = tape.classify
daily_bar = bars.daily_bar
heatmap_bar = bars.heatmap_bar
minute_bar = bars.minute_bar
ny_date = stamps.ny_date
parse_directory = directory.parse_directory
parse_trade = tape.parse_trade
rfc3339 = stamps.rfc3339
rfc3339_ms = stamps.rfc3339_ms
to_market_trade = tape.to_market_trade
trade_preview = tape.trade_preview
unsettled = bars.unsettled
_NY = stamps._NY
