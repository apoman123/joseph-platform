# Rust workspace: run the OpenTern migration slice

The Rust market service provides read-only v1 history and streaming for
crypto spot and perpetual markets on Binance, Bybit, OKX, Coinbase, Kraken,
Hyperliquid, Bitget, MEXC and Lighter, for Deriv reference quotes, and for
Taiwan and US stocks and ETFs and US Treasury rates on their exchange session
calendars, plus live L2 order books for every crypto venue but Deriv. It
serves the Market service's instrument search, candle, snapshot, order-book
and market stream contracts, and can cache candle history in SQLite or
PostgreSQL. It preserves price and volume as decimal strings and shares one
upstream subscription per series. The standalone browser page uses synthetic US, India and crypto overview boards
and Rust/Wasm for treemap, candlestick and Heikin-Ashi geometry.

The existing Terminal can use the Rust treemap and existing Market can route
BTCUSDT perpetual candles through the same Rust service. Market can also
serve configured Binance USDT and NIFTY 500 boards to entitled tenants.
[Migration acceptance record](OPENTERN_RUST_BASELINE.md#first-slice-acceptance)

## Run locally

From the repository root, use Rust 1.94 or later and wasm-bindgen CLI 0.2.108.

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.108 --locked
tools/build-terminal-web.sh
cargo run --locked -p joseph-market-engine
```

Open [the local overview](http://127.0.0.1:8040). Select a market and a return
period, focus or hover a tile for details, or select a sector to zoom.
Press Escape twice to exit a zoomed overview. Alt+M toggles the overview.
Select a tile to open its chart. BTCUSDT shows the v1 candle stream. The first
fixture connection to each contract drops once to demonstrate REST backfill.

| Setting | Default | Purpose |
| --- | --- | --- |
| `JOSEPH_RUST_BIND` | `127.0.0.1:8040` | Listen address for the validation server. |
| `JOSEPH_RUST_SOURCE` | `fixture` | Synthetic Binance candles report `DEMO`. Set `mock` for the Market service's deterministic DEMO venue (see [DEMO venue](#demo-venue)), or `live` to read the public venue feeds without credentials. `binance` is an alias of `live`. |
| `JOSEPH_RUST_VENUES` | `binance,bybit,okx,coinbase,kraken,hyperliquid` | Comma-separated venues served in `live` mode, in search-rank order. `bitget`, `mexc`, `lighter` and `deriv` are also available; add `twse`, `tpex`, `nasdaq`, `nyse`, `cboe` or `treasury` to serve equities and rates, and `nse` (needs `JOSEPH_YAHOO_ENABLED`) for NSE India. Other venues return `NOT_FOUND`. The fixture source serves `binance`. Listed crypto markets of every venue but Deriv also serve order books. The six-venue default is deliberate, not a gap: the Rust Compose stack defaults to these crypto venues while the Python Compose stack defaults to twelve (`JOSEPH_ENABLED_VENUES`); each compose file is self-consistent with its service. The exchange venues' instrument listings are catalog-fed behind their provider gates — the three US venues list from the shared Nasdaq-Trader directory only with their Alpaca keys, and TWSE/TPEx only with Fugle as the configured data source and a Fugle key configured, as Python's `active_venues` gating does (`live_sources` in `catalog.rs`). |
| `JOSEPH_TW_DATA_SOURCE` | `twse` | `twse` reads the official TWSE and TPEx daily reports. `fugle` reads Fugle for every Taiwan timeframe. |
| `JOSEPH_FUGLE_API_KEY` | Unset | Fugle market-data key, or `JOSEPH_FUGLE_API_KEY_FILE` naming a file that holds it. |
| `JOSEPH_FUGLE_ADJUSTED_DAILY` | `true` | `1`, `true`, `yes` or `on` serves Fugle history on its confirmed corporate-action basis (`ALL`) at every timeframe. Any other value serves raw prices (`RAW`). Live quotes and volume stay native. |
| `JOSEPH_ALPACA_KEY_ID`, `JOSEPH_ALPACA_SECRET_KEY` | Unset | Alpaca market-data credentials, or the `_FILE` variants naming files that hold them. |
| `JOSEPH_ALPACA_FEED` | `iex` | `iex`, `sip` or `delayed_sip`. Only `sip` and `delayed_sip` carry the closing cross. |
| `JOSEPH_FRED_API_KEY` | Unset | FRED key for the `treasury:rate:FRED_*` series, or `JOSEPH_FRED_API_KEY_FILE`. |
| `JOSEPH_YAHOO_ENABLED` | `false` | Opt in to Yahoo Finance: keyless, delayed and, by Yahoo's API terms, for personal, non-commercial use only. Serves the US routes when no Alpaca keys are set, the `nse` venue, the private S&P 500 board, without the Upstox files the NIFTY 500 board, and the delayed fundamentals board (`/v1/fundamentals`). Needs `live` mode on loopback. `1`, `true`, `yes` or `on` enable it. See [Yahoo](#yahoo-opt-in-delayed). |
| `JOSEPH_RUST_DATABASE_URL` | Unset | Market store for the candle cache and the instrument catalog. Unset keeps history in memory. See [Storage](#storage). |
| `JOSEPH_RUST_CANDLE_MEMORY_BARS` | `250000` | With a store: most closed bars of recent windows kept in process memory across all series (least recently used series are evicted first); `0` reads every closed window from the store. See [Storage](#storage). |
| `JOSEPH_RUST_INSTRUMENTS_FILE` | Unset | Absolute path to a contract `InstrumentList`, such as a saved Market `/v1/instruments?limit=5000` response. It replaces the cached catalog of each venue it lists. Rows that are not contract instruments (Binance lists perpetuals named in Chinese characters, outside the ID alphabet) are skipped and named on stderr. In live mode it is only the seed: the refresh below replaces each venue's rows once the venue answers. The fixture source embeds a Binance catalog. |
| `JOSEPH_RUST_INSTRUMENT_REFRESH_S` | `60` | Live mode only: seconds between instrument refresh rounds, as the Python registry's maintenance loop. Each round lists, with a 20-second limit, every enabled venue with a Rust listing (Binance USDⓈ-M, Bybit, OKX, Coinbase, Kraken, Hyperliquid with its HIP-3 dexes) that was listed more than five minutes ago (Python's `INSTRUMENT_TTL_MS`) or whose last listing failed, and replaces that venue's catalog rows (in the store when one is configured). A failing venue keeps its rows; IDs outside the contract alphabet are skipped and named on stderr. `0` turns the refresh off, for offline runs. |
| `JOSEPH_RUST_DEV_TOKENS` | Unset | Comma-separated `token:tenant:user` bearer tokens, in the format of the Market service's `JOSEPH_DEV_TOKENS`. |
| `JOSEPH_RUST_REQUIRE_AUTH` | Off | Set to `true` to require a bearer token on every `/v1/` and `/internal/` route and the market stream. Requires `JOSEPH_RUST_DEV_TOKENS`. |
| `JOSEPH_RUST_PYTHON_WORKER` | Unset | JSON array: the command that starts the Market service's Python interpreter, such as `["joseph-market-engine/.venv/bin/python"]` or `["uv", "run", "--frozen", "--project", "joseph-market-engine", "python"]`. Enables the [scripts API](#scripts-api). |
| `JOSEPH_SCRIPT_PROCESSES` | 2–4 by CPU count | Python worker processes (1–32). |
| `JOSEPH_RUST_SCRIPT_TIMEOUT_S`, `JOSEPH_RUST_SCRIPT_STARTUP_S` | `60`, `120` | Longest script run; longest worker start (imports and catalog). |
| `JOSEPH_SCRIPT_RUNTIME`, `JOSEPH_SCRIPT_RUNNER_IMAGE`, `JOSEPH_SCRIPT_TIMEOUT_S`, `JOSEPH_SCRIPT_WORKERS` | `disabled`, `joseph-python-runner:1`, `10`, `2` | The Market service's isolated runtime of tenant source: `docker` runs it in single-use containers of the runner image (`make script-runner`), 1 to 30 seconds per job, 1 to 16 parallel containers. The daemon socket comes from `DOCKER_HOST` (`unix://…`, default `/var/run/docker.sock`); `deploy/docker-compose.scripts.yml` mounts it. |
| `JOSEPH_SCRIPT_WASM_DIR` | Unset | Directory of Rust script modules (`*.wasm`) installed as `plugin:wasm:<id>` catalog scripts. |
| `JOSEPH_SCRIPT_PLUGINS_DISABLED`, `JOSEPH_SCRIPT_PLUGINS_REQUIRED` | Unset | Catalog ids listed but not runnable, and ids that must load or the service does not start; both cover Python and Wasm catalog scripts. |
| `JOSEPH_STRATEGY_INTERVAL_S`, `JOSEPH_STRATEGY_ACTIVATIONS_ENABLED` | `10`, `true` | Seconds between strategy activation passes (at least 1); `false` stops the loop. |
| `JOSEPH_ALERT_INTERVAL_S` | `2` | Seconds between alert outbox passes (at least 0.5). The notification channels read the Market service's variables; see [Alerts and notifications](#alerts-and-notifications). |
| `JOSEPH_ALERT_LIVE_INTERVAL_S`, `JOSEPH_ALERT_LIVE_CONCURRENCY` | `1`, `2` | Live alert jobs: shortest time between two script rounds of one series (at least 0.1 s), and script runs at once (1 to 32); see [live evaluation](../scripting/ALERTS.md#live-evaluation-and-its-cost). |
| `JOSEPH_EXECUTION_URL`, `JOSEPH_SERVICE_TOKEN`, `JOSEPH_FORWARD_SIGNALS` | `http://localhost:8100`, unset, `true` | Where PAPER and SHADOW entry signals are forwarded; forwarding needs the service token. |
| `JOSEPH_RUST_SNAPSHOT_STALE_AFTER_MS` | `30000` | Age at which `/v1/market/snapshot` reports `stale`. |
| `JOSEPH_RUST_ORDERBOOK_IDLE_S` | `60` | Seconds a live order book opened by `/v1/market/orderbook` stays open after the last request; `0` serves those requests from running streams or a paced REST snapshot. See [order books](#order-books). |
| `JOSEPH_RUST_WASM_DIR` | `target/terminal-web` | Directory containing the generated browser binaries and loader. |
| `JOSEPH_RUST_TERMINAL_DIR` | unset | Output of `tools/build-terminal-app.sh`; when set, the Rust/Wasm Terminal shell is served at `/terminal/`. See [the Rust Terminal](RUST_TERMINAL.md). |
| `JOSEPH_RUST_SPOT_OVERVIEW` | Off | Set to `true` in `live` mode on a loopback listener to enable the private Binance spot board. |
| `JOSEPH_NIFTY500_MEMBERS` | Unset | Absolute path to the entitled constituent CSV. Set with `JOSEPH_UPSTOX_TOKEN_FILE` in `live` mode on loopback. |
| `JOSEPH_UPSTOX_TOKEN_FILE` | Unset | Absolute path to a file containing the current Upstox market-data access token. |

## Live venues

A router sends each series to the adapter for its venue and market type.
Instrument IDs use Joseph's `{venue}:{market_type}:{venue_market_id}` form and
match the IDs of the Market service. An unrouted venue or a malformed native
ID returns `VALIDATION_FAILED`.

A timeframe of one minute or longer that a crypto venue does not publish is
folded from the longest native timeframe that tiles it, as the Market service
does (`DerivedBarsAdapter`): Coinbase `4h` from `1h`; Binance `10m`, `45m` and
`8h` from `5m`, `15m` and `4h`; Kraken `1w` from `1d`; and so on. A folded bar
opens with its first child and closes with its last, takes the extreme high
and low, sums the volumes (quote turnover, trade count and taker buy volume
only when every child has them) and is final once its span has ended and
every child is final. A period missing a closed child bar is a gap, not a
guess. Folded bars are labelled with the child timeframe, such as
`coinbase.rest.agg1h`; the batch keeps the venue's label. The live stream
seeds the current period's children over REST and folds the child stream.
`/v1/venues` lists the folded timeframes under `aggregated_timeframes`. Any
other timeframe the venue does not publish returns `VALIDATION_FAILED`.

Coinbase and Kraken REST candles lag the bar's end (a Coinbase bar finalized
at the minute boundary was revised six seconds later in the cutover
rehearsal), so their REST bars are final only 15 seconds after their end, as
in the Market service. Until then a bar is live: history batches do not
report it as a gap, the cache serves it with the open bar, and stream
recovery repairs only settled bars.

| Venue | Instrument IDs | Timeframes | History page | Live updates |
| --- | --- | --- | --- | --- |
| Binance | `binance:spot:BTCUSDT`, `binance:perp:BTCUSDT` | All v1 timeframes from `1m` to `1M` | 1,000 spot, 1,500 perpetual | Native WebSocket, `binance.ws` |
| Bybit | `bybit:spot:S_BTCUSDT`, `bybit:perp:BTCUSDT` (USDT linear) | All except `8h` | 1,000 | Native WebSocket, `bybit.ws` |
| OKX | `okx:spot:BTC-USDT`, `okx:perp:BTC-USDT-SWAP` | All except `8h`; `6h` and longer use OKX's UTC bars | 100 | Native WebSocket, `okx.ws` |
| Coinbase | `coinbase:spot:BTC-USD` | `1m`, `5m`, `15m`, `1h`, `6h`, `1d` | 300 | REST polling every 5 seconds, `POLL` and `coinbase.rest` |
| Kraken | `kraken:spot:XBTUSD` (REST alternate name) | `1m`, `5m`, `15m`, `30m`, `1h`, `4h`, `1d` | 720 | Native WebSocket v2, `kraken.ws` |
| Hyperliquid | `hyperliquid:perp:BTC`, `hyperliquid:perp:kPEPE` (main perp dex coin) | `1m`, `3m`, `5m`, `15m`, `30m`, `1h`, `2h`, `4h`, `12h`, `1d` | 5,000 | Native WebSocket, `hyperliquid.ws`; each bar is confirmed over REST when the next starts |
| Bitget | `bitget:spot:BTCUSDT`, `bitget:perp:BTCUSDT` (USDT-M perpetual) | Perpetual: all except `8h`. Spot: `1m`, `5m`, `15m`, `30m`, `1h`, `4h`, `6h`, `12h`, `1d`, `1w`, `1M`. `6h` and longer use Bitget's UTC bars | 1,000; 199 from `history-candles` beyond 90 days (30 days for spot) | Native WebSocket, `bitget.ws` |
| MEXC | `mexc:perp:BTC_USDT` (USDT perpetual contracts) | `1m`, `5m`, `15m`, `30m`, `1h`, `4h`, `1d`, `1w`, `1M` | 2,000 | Native Protobuf WebSocket, `mexc.ws`; closed bars confirmed over `mexc.rest` |
| Lighter | `lighter:perp:BTC` (order-book symbol) | `1m`, `5m`, `15m`, `30m`, `1h`, `4h`, `12h`, `1d` | 500 | REST polling every 5 seconds, `POLL` and `lighter.rest` |
| Deriv | `deriv:spot:frxEURGBP`, `deriv:spot:R_100` (underlying symbol) | `1m`, `3m`, `5m`, `15m`, `30m`, `1h`, `2h`, `4h`, `8h`, `1d` | 5,000 | Native WebSocket `ohlc` subscription, `deriv.ws`; history over pooled sockets as `deriv.rest` |
| TWSE, TPEx official | `twse:stock:2330`, `twse:etf:0050`, `tpex:stock:6488`, `tpex:etf:00679B` | `1d`, `1w`, `1M` | Monthly reports | REST polling of the current month every 60 seconds, `twse.rest`, `tpex.rest` |
| Fugle | Same Taiwan IDs | All v1 timeframes from `1m` to `1M` | 12 requests per batch, newest first | REST polling of today's minutes every 10 seconds, `fugle.rest` |
| Alpaca | `nasdaq:stock:AAPL`, `nyse:stock:BRK.B`, `cboe:etf:GOVT` | All v1 timeframes from `1m` to `1M` | 20 pages of 10,000 | REST polling of recent minutes every 5 seconds, `alpaca.rest` |
| Yahoo (opt-in) | The Alpaca IDs above when no Alpaca keys are set; `nse:stock:RELIANCE`, `nse:stock:M_M` (`M&M`) | All v1 timeframes from `1m` to `1M`, within Yahoo's depth (below) | One request per window | REST polling every 15 seconds while open, 5 minutes while closed; `DELAYED` and `yahoo.rest.delayed` |
| US Treasury, FRED | `treasury:rate:UST10Y`, `treasury:rate:FRED_DGS10` | `1d`, `1w`, `1M` | Yearly CSV, FRED observations | REST polling every 15 minutes, `treasury.csv`, `fred.rest` |

History reports `LIVE` with the venue's `.rest` source. Adapters page
backwards from the requested end and parse every price and volume exactly.
MEXC counts volume in contracts and Joseph converts it to base units with
each contract's `contractSize`. Lighter publishes floating-point candles, so
the adapter rounds them to the market's published price and size decimals.
Kraken keeps only its newest 720 bars per interval, so an older window
reports gaps. Kraken weekly bars open on Thursdays and are not offered.
Bybit and OKX send a closed-bar flag. Kraken, Bitget and Deriv have none, so
their adapters close a bar when the first update of a later bar arrives.
Hyperliquid and MEXC have none either; when a later bar starts, their
adapters fetch the closed bar over REST and emit it as final, as the Python
adapters do. Hyperliquid's `1w` opens on Thursday and its `1M` is a 30-day
epoch bucket, so neither is offered. Builder-deployed (HIP-3) dex coins,
which include the stock, index, FX and commodity perpetuals, use the Market
service ID `hyperliquid:perp:{dex}/{COIN}` (`hyperliquid:perp:xyz/TSLA`).
The adapter translates the ID to the native `{dex}:{COIN}` name for
`candleSnapshot`, `l2Book` and the WebSocket `candle` and `l2Book`
subscriptions, with the same capabilities as main-dex coins; main-dex IDs
such as `hyperliquid:perp:BTC` are unchanged. The Hyperliquid adapter also
parses the hourly predicted funding from `metaAndAssetCtxs`, sending the
`dex` parameter for a HIP-3 coin. The v1 instrument search resolves the
OpenTern-style alias `HYPERLIQUID:{dex}:{COIN}` to that ID, as the Python
catalog does. MEXC pushes are Protobuf binary
frames since MEXC retired its JSON stream on 2026-12-01. The adapter decodes
them using the official `.proto` definitions vendored with their license in
[`crates/market-feeds/proto/mexc`](../../crates/market-feeds/proto/mexc/NOTICE).

Deriv publishes indicative reference quotes for FX, commodities and indices,
not exchange trades. Each Deriv symbol is its own instrument and never stands
in for another venue's price. Deriv reports no traded volume: candles carry a
zero `base_volume`, and the port's volume capability reports it as missing.
Closed or quiet Deriv intervals have no candle and appear as gaps in history
batches. History requests share a pool of at most three reusable sockets.

Stream recovery on the UTC grid needs every closed bar of the repair window,
except bars whose whole slot lies in a span the provider declares closed
(`MarketDataPort::closed_spans`). Deriv declares the hours outside each
symbol's `trading_times`, read per UTC day for the newest eight days of the
window and cached, so a repair across an FX weekend succeeds without
synthesized bars while a bar missing during trading hours is still reported
and retried. A Deriv subscription rejected with `MarketIsClosed` yields
nothing: it waits for the next opening in the trading times, or 15 minutes
when they name none, and subscribes again. A stream opened or reconnected
while the market is closed therefore repairs, waits quietly and forwards
live bars when trading resumes. The crypto venues, polling ones included,
trade around the clock and declare no closed spans.

HTTP 429, HTTP 418, a `Retry-After` header or a venue throttle code returns
`RATE_LIMITED`. This includes Lighter's HTTP 405, MEXC code 510 and Deriv's
`RateLimit` error.

### Equities, rates and K-line continuity

Exchange-listed series follow the exchange session calendar instead of the
UTC grid: XNYS for Nasdaq, NYSE and Cboe BZX with US holidays, early 13:00
closes and daylight saving; XTAI for TWSE and TPEx from the TWSE trading-day
table plus closures published at runtime; USBOND for Treasury publication
days. Intraday bars start at the open and the last one ends at the close. A
daily bar is one session, and weekly and monthly bars span the sessions of
one ISO week or calendar month. Nights, weekends and holidays are never gaps.
The calendar tables in `crates/market-core/calendar_data` are copies of the
Python service's tables, and a test fails if the copies drift.

These sources publish no bar for an interval without trades. Each fetch
reports the spans it delivered completely, so a missing bar there means no
trades and is not a gap. A missing bar outside those spans stays in `gaps`.
The service never synthesizes or interpolates OHLC. History is fetched in at
most 64 rounds while each round makes progress. A reconnect repairs only the
closed session bars since the last bar it streamed.

Adjusted history comes only from source evidence. Fugle daily bars use its
confirmed adjusted values. Fugle minute OHLC is multiplied by the same
session's adjusted close divided by its raw close before aggregation, and
volume and turnover stay raw. Alpaca bars use Alpaca's split adjustment. Raw
closing prints and restarted raw bars are rebased with the ratio of Alpaca's
split and raw daily bars, with share volume divided by the same factor. The
current exchange date keeps native prices. Missing, mismatched or
unconfirmed evidence returns `VENUE_UNAVAILABLE` with a data-error message
instead of mixing raw and adjusted prices.

An adjusted batch reports `price_adjustment` (`SPLIT` for Alpaca, `ALL` for
Fugle), `price_adjustment_epoch_ms` and `price_adjustment_refresh_after_ms`.
Once per 15-minute epoch, the service compares the source's factors for the
last 30 days with the previous reading. The epoch moves only when a factor
changed or could not be read, so a chart refetches its loaded range on the
new basis. A load that crosses an epoch boundary is retried in the new epoch.

On SIP and delayed SIP, Alpaca prints its official close after 16:00, or
after 13:00 on an early close. The service reads the closing window
`[close, close + 60 s)` of each session once. The condition-6 prints fold
into the session's last minute and every aggregate of it. Each fetch reads at
most 20 windows and all fetches together read at most 60 a minute. Until a
window is read, the last minute stays open and is not covered. The IEX feed
has no closing cross and reads none.

Without credentials a venue is still routed. It reports `UNAVAILABLE`
provenance, and its requests return `VENUE_UNAVAILABLE` naming the missing
setting. Secret files are read again on every use.

### Yahoo (opt-in, delayed)

`JOSEPH_YAHOO_ENABLED=true` adds Yahoo Finance as a keyless source. It is
off by default: Yahoo's API terms allow personal, non-commercial use only,
so it suits a personal or self-hosted deployment. Everything it serves is
labelled delayed, with the `DELAYED` feed state and the `yahoo.rest.delayed`
source, and is never presented as real time. A credentialed or licensed
source wins when it is configured: Alpaca keys keep the US routes on Alpaca,
the Upstox files keep the NIFTY 500 board on Upstox, and the licensed S&P 500
file keeps its membership in Market.

| Timeframe | Yahoo basis | Depth |
| --- | --- | --- |
| `1m`, `3m` | Yahoo `1m`, aggregated on the session grid | 7 days |
| `5m`, `15m`, `30m` | Yahoo's own bars | 59 days |
| `1h` to `12h` | Yahoo `60m` (session-aligned), aggregated | 729 days |
| `1d` | Yahoo `1d` on the exchange calendar | Full history |
| `1w`, `1M` | `1d` aggregated on the exchange calendar | Full history |

US listings use XNYS and NSE listings XNSE (09:15-15:30 Asia/Kolkata, a
table of observed sessions written by `tools/generate_xnse_calendar.py`;
Muhurat evening sessions are not modeled). Bars off the session grid,
Yahoo's closing print and its "now" point are dropped. A window before
Yahoo's depth is not covered, so it stays a gap instead of being filled. A
bar is final 17 minutes after it ends (a daily bar 75 minutes after the
close). Requests go to `query1` and `query2` in turn; the first HTTP 429
pauses every request for two minutes, doubling to at most fifteen, then
spaces requests half a second apart for a minute, with at most four in
flight. Batch quotes (`/v7/finance/quote`) use the session cookie and crumb
and renew a refused session once. The same client serves the delayed
fundamentals board: `YahooFundamentals` batches `quoteSummary` per symbol
behind a six-hour serve-then-refresh cache and feeds `/v1/fundamentals`
(`66512ef7`).

Prices are on Yahoo's split-adjusted basis (`SPLIT`). Daily history is
checked against the listed splits on the instrument's whole daily history:
a split Yahoo has not applied (a gap on the date matching the listed ratio),
a split plus bonus listed as the split alone (a clean gap of a whole or half
ratio), and Yahoo's partial adjustments that stop at 1 January of the
split's year (the TRENT, CONCOR, GPIL and MOTILALOFS seams) are corrected by
dividing the earlier prices and multiplying their volume. A ratio-sized seam
beside a jump back (Yahoo's one-day bad prints) or a large gap that is
neither ratio is left as it is and reported as an anomaly range by
`Yahoo::corporate_report`. Intraday bars are checked per fetch. The split
factors also feed the 15-minute price-basis epochs.

The private loopback routes `/internal/v1/overview/sp500` (Yahoo) and
`/internal/v1/overview/nifty500` (Upstox, else Yahoo) serve the boards that
Market shows; their membership comes from the public S&P 500
(`datasets/s-and-p-500-companies`) and NIFTY 500 (niftyindices.com) lists,
refreshed weekly, with copies shipped in `crates/market-feeds/data/yahoo/`
(`tools/refresh_overview_fallbacks.py`) as the fallback. Prices and every
board period come from Yahoo's spark endpoint, and market caps from Yahoo's
shares times the delayed price. [Yahoo API terms](https://legal.yahoo.com/us/en/yahoo/terms/product-atos/apitnc/index.html)

A channel's `feed_mode` may be `AUTO`, `NATIVE_WS` for a pushing venue or
`REST_POLL` for Coinbase and Lighter. The migration server can run independently as a
local process or as the private Market helper.

## v1 endpoints

The routes take the Market service's parameters and return its JSON shapes,
status codes, error codes and messages. Every error uses the contract
`ErrorResponse`, including unknown routes, with its trace ID repeated in
`x-trace-id`. The [contracts](../../joseph-terminal/packages/contracts/schemas)
and the [Market OpenAPI](../../joseph-terminal/packages/contracts/openapi/market-engine.openapi.json)
define the shapes.

| Route | Behavior |
| --- | --- |
| `GET /v1/instruments` | Searches the catalog by `venue`, `market_type`, `q` and `limit` (1–5,000, default 500). Exact base or native ID matches rank first, then base prefixes, status and venue order. The catalog comes from the market store or `JOSEPH_RUST_INSTRUMENTS_FILE` and, in live mode, is refreshed from the venues (`JOSEPH_RUST_INSTRUMENT_REFRESH_S`) with the Python adapters' parsing, checked against `tools/market_listing_goldens.py`. |
| `GET /v1/candles` | Returns a `CandleBatch` with gaps and the price basis. `REPLAY` returns `MISSING_DATA`. A venue that is not enabled returns `NOT_FOUND`. |
| `GET /v1/market/snapshot` | Returns a `MarketSnapshot`, cached for one second. On Binance, Bybit, OKX, Coinbase, Kraken, Hyperliquid, Bitget, MEXC, Lighter and Deriv it is the Python adapter's snapshot, built from the same venue ticker endpoints with the same fields (last, mark, index, best bid and ask, 24-hour statistics, funding, open interest, feed state and source); `tools/market_snapshot_goldens.py` records Python's output for the fixtures in `joseph-market-engine/fixtures/snapshots/`, which the Rust tests replay. While the instrument's live order book is open (see [order books](#order-books)), its best bid and ask replace the ticker's, in both services. An instrument the venue's refreshed catalog does not list answers `NOT_FOUND` without a venue request, as in Python; a ticker without data answers `MISSING_DATA` and a malformed venue reply `VENUE_UNAVAILABLE` in both services. Other venues derive the last price and rolling 24-hour change, volume and turnover from the newest 288 five-minute bars and leave the rest `null`. The DEMO venue builds complete snapshots. |
| `GET /v1/stream/market` | Serves the resumable market stream described below. |
| `GET /v1/venues` | Returns a `VenueStatusList`: the DEMO venue, or every enabled live venue — the keyless crypto venues (Binance, Bybit, OKX, Coinbase, Kraken, Hyperliquid, Bitget, Deriv, MEXC, Lighter) plus the enabled exchange and rate venues (TWSE, TPEx, Nasdaq, NYSE, Cboe, Treasury), listed since `a36d1d42` completed the capabilities fixture to all sixteen venues, recorded from the Python service. Each lists the Market service's description of the venue (`crates/market-engine/fixtures/v1/venue-capabilities.json`, recorded by `tools/market_v1_goldens.py`) with the market types, native, folded and seconds timeframes this service routes and serves, its live order book (`native_ws_book` and `book_snapshot` where the book router serves the venue; the Market service reports the same), and feed health derived like the Market service's: the worst open stream session, else the venue's REST calls (`DEGRADED` within a minute of an error or while polling, `STALE` after 30 seconds of silence on a stream). The exchange venues keep Python's declared timeframes through a venue-scoped aggregated rebuild and the book-flag override the Python merge performs; the recorded-trade venues additionally carry the `trade_delta` capability and the recording notes, as Python's `DerivedBarsAdapter` adds them. |
| `GET /v1/fundamentals` | The delayed Yahoo fundamentals board (`66512ef7`), served when `JOSEPH_YAHOO_ENABLED` is on and a Yahoo provider is configured: one row per requested symbol (at most 50) in request order, with the frozen contract's optional figures. A symbol the feed cannot serve is a row carrying `error` on HTTP 200, a wholly throttled batch answers `RATE_LIMITED` (429) and an unconfigured board answers `VENUE_UNAVAILABLE` (503) naming the switch. The Python Market service proxies the same route through its Rust helper client (`9b01240d`); a keyed or licensed provider wins when configured. |
| `GET /health` | Public liveness: `status`, `service`, `version`, `demo_only` and the feed state of each reporting venue under `venues`. |
| `GET /metrics` | Public Prometheus text with the Market service's metric names and help texts; `joseph_http_requests_total` counts requests by route template (`unmatched` for unknown paths) and status. The feed lag, reconnect and revision series are registered but not yet fed by the Rust feeds. |

A socket can hold several channels. Each unusable channel spec gets its own
`error` envelope and the rest are subscribed; `subscribed` then lists every
channel of the socket. Candle updates carry one sequence that increases
across all channels and sockets of the server, and the server retains the
newest 2,000 updates. A client resumes with `last_sequence` and receives the
retained updates of its channels. It receives `snapshot_required` instead
when the gap is older than the retained updates, when `last_sequence` is
newer than the newest sequence because the server restarted, or when the
client falls 1,000 updates behind. After `snapshot_required`, the client
refetches REST history and subscribes again. Control envelopes
(`subscribed`, `heartbeat`, `error`, `snapshot_required`) carry sequence 0,
and `heartbeat` reports the newest sequence. The `signals` channel requires a
`?token=` and delivers only the token's tenant. An invalid token receives an
`UNAUTHENTICATED` error, and the server closes the socket with code 1008.
The Rust service publishes `feed_health`: subscribers receive the current
per-venue health snapshot right after the `subscribed` ack, and every
transition of the shown state pushes a sequenced `feed.health` update —
retained and replayed on resume, like candle updates.

### Seconds bars

No crypto venue publishes sub-minute klines, so `1s`, `5s`, `15s` and `30s`
bars are built from public trades, as the Python service builds them
(`joseph_market_core::trade_bars`, a rule-for-rule port checked against the
Python builder's output by `tools/trade_bar_vectors.py`). OHLC come from the
trade prices, volume and quote turnover are sums, `trade_count` counts trade
records (`null` where the venue aggregates fills), and taker buy volume sums
the buyer-aggressed quantity (`null` when a trade's side is unknown). Bars
exist only where the trades are known to be complete: quiet seconds between
two trades become flat, zero-volume bars at the previous close, nothing is
filled across an outage, before the first trade or after the last one, and
the first bar of a stream without a backfill is partial and dropped.

| Venue | History | Live | Labels |
| --- | --- | --- | --- |
| Binance USDⓈ-M perpetuals | `aggTrades` over REST, at most 5 requests a call, spaced 250 ms apart, reaching back 48 hours; only the fully covered part, at most the newest 10,000 bars, and the bar at the live edge stays open | `<symbol>@aggTrade`, primed from the previous bar over REST and backfilled after a reconnect | `binance.trades.rest`, `binance.trades` |
| Hyperliquid | None: bars exist only from a live session; the rest of a window is a gap | `trades` subscription; its replay of recent trades proves continuity after a short reconnect | `hyperliquid.trades` |
| Bitget USDⓈ-M perpetuals | `fills-history` over REST: windows of at most 7 days within the 90-day reach, at most 5 requests a call (`idLessThan` paging, 1,000 rows a page); only the fully covered part, at most the newest 10,000 bars, and the bar at the live edge stays open | `trade` channel, which sends no snapshot on subscribe, so a reconnect starts a new coverage segment | `bitget.trades.rest`, `bitget.trades` |
| Lighter perpetuals | `trades` over REST: 100 rows a page with cursor paging, at most 5 requests a call; the venue keeps only about 53 minutes, so an older range stays a gap | `trade/<market_id>` on the public read-only stream; its replay of the latest trades proves continuity after a reconnect | `lighter.trades.rest`, `lighter.trades` |
| MEXC USDT perpetuals | None: the deals endpoint has no time range and no public archive exists; bars exist only from a live session and outages are gaps | `sub.deal` Protobuf stream with `reduce=false`, one record per trade, contract sizes converted to base units | `mexc.trades` |
| DEMO | Synthetic trades | Synthetic trades on the clock | `mock.trades` |

Binance and Bitget spot symbols have no seconds bars, as in Python. A batch's `source`
is `{venue}.trades` while a live session runs (or without a trade history)
and `{venue}.trades.rest` otherwise. A live bar becomes final when a later
trade arrives or when a frame (the venue's heartbeat reply counts) arrives
1.5 seconds after its end; a late trade re-emits it as a revision.

### DEMO venue

`JOSEPH_RUST_SOURCE=mock` serves the Market service's deterministic DEMO
venue (`mock`, the Python `market_data/adapters/mock.py`) on the real
clock: `mock:perp:BTCUSD`, `mock:perp:ETHUSD`, `mock:perp:SOLUSD` and the
DEMO stock `mock:stock:ACME` on the XNYS calendar. Prices are a pure
function of the instrument and time, computed with the Python venue's
noise layers, float arithmetic and decimal rounding, so both services
return the same values for the same request and clock. Candles of every
timeframe from `1m` to `1M` carry taker buy volume (`classified` for the
stock), snapshots carry funding and open interest for the perpetuals and
the latest completed session for the stock, order books are built around
the snapshot, and the candle stream updates every second and closes bars on
the clock. Every value is labeled `DEMO` with the source `mock`; the venue is
never tradable live. `10m` and `45m` bars are generated natively, and the
venue synthesizes public trades per minute that add up exactly to the
minute's bar, from which its `1s`, `5s`, `15s` and `30s` bars are folded
(source `mock.trades`), all value for value as in Python. The
cross-service system tests run the Rust Market service on this venue.

## Scripts API

With `JOSEPH_RUST_PYTHON_WORKER` set, the service ports the Market service's
scripts API with its routes, models, status codes and messages. Every route
needs a bearer token (checked before the body), and activations, signals,
scans and the backtest history need `JOSEPH_RUST_DATABASE_URL`.

| Route | Behavior |
| --- | --- |
| `GET /v1/scripts`, `POST /v1/scripts`, `GET /v1/scripts/{script_id}`, `DELETE /v1/scripts/{script_id}` | The tenant's scripts (`ScriptList`, `ScriptVersion`): create at version one, read the latest visible version, archive (pinned versions stay importable). Rows live in the Python service's `python_script_versions` and `python_script_heads` tables. |
| `GET /v1/scripts/{script_id}/versions`, `POST /v1/scripts/{script_id}/versions`, `GET /v1/scripts/{script_id}/versions/{version}` | Immutable version history; a new version needs the current `expected_version` (409 otherwise). |
| `POST /v1/scripts/validate`, `POST /v1/scripts/import` | Checks source structure and library pins without running anything; saves the scripts among selected files (declared from their classes in the runner). |
| `GET /v1/scripts/catalog`, `GET /v1/scripts/catalog/{script_id}` | The built-in, plugin and Wasm scripts in catalog order (`CatalogList`, `CatalogScript` with public source). |
| `POST /v1/scripts/{script_id}/run`, `POST /v1/scripts/run-batch`, `POST /v1/scripts/run-batch/stream` | Runs an indicator, filter or alert, or backtests a strategy (`ScriptResult`, `ScriptBatchResult`, or an NDJSON stream of `ScriptBatchFrame` lines in completion order). Live indicator windows, declared extra series, calendar periods, result checks and the host-side fill reconciliation follow the Python service. A batch with `include_open` refuses each strategy study in its own entry; the indicators still run. |
| `/v1/strategy-activations` (list, create, get, pause, resume, delete) | `StrategyActivation` rows in the Python service's `strategy_activations` table. AUTO_LIVE is refused with `TRADE_MODE_DISABLED` and rate series with `VALIDATION_FAILED`. A loop evaluates ACTIVE activations on closed bars every `JOSEPH_STRATEGY_INTERVAL_S` and records the signals of orders queued on the newest closed bar. |
| `GET /v1/signals` | The tenant's signals, newest bar close first (`SignalList`). |
| `POST /v1/script-scans`, `POST /v1/scripts/{script_id}/scan`, `GET /v1/script-scans/{job_id}`, `POST …/cancel` | Filter scans of a venue's instruments in batches of 25 (`ScanJob` in `python_script_jobs`). |
| `/v1/backtests` (list, get, delete) | The tenant's persisted strategy backtest runs (`BacktestRunList`, `BacktestRun`) in `backtest_runs`: a strategy run whose request carries `persist: true` is kept, and its `run_id` answers in the result; the list reads newest first. Persisting runs and all three routes need `JOSEPH_RUST_DATABASE_URL` (422 `UNSUPPORTED` without); anything but a strategy refuses persistence (422 `VALIDATION_FAILED`). |

A script runs in one of three ways:

- **Built-in and plugin scripts** stay Python `joseph_script` classes. A
  pool of Python worker processes runs
  `crates/market-engine/python/joseph_worker_driver.py`, which builds the
  Python service's catalog (built-ins, then `joseph.scripts` entry-point
  plugins) and runs each bundle the Rust service built with
  `joseph.scripts.worker.run_class`; it never executes source text. A
  plugin's `source_hash` covers every Python file of its distribution, so
  a code change without a version bump is a new version.
- **Wasm catalog scripts** are Rust scripts built with `joseph-script-sdk`
  (see [Rust scripts](../scripting/RUST_SCRIPTS.md)). Every `*.wasm` file of
  `JOSEPH_SCRIPT_WASM_DIR` is listed as `plugin:wasm:<declaration id>`
  (`origin` `plugin`, the file as `package`, the SDK version as
  `package_version`, protected source, the module's SHA-256 as
  `source_hash`) and runs in `joseph-script-runner` on a blocking thread. A
  module that fails to load is skipped and listed in `failures` with entry
  point `wasm`. The Python service does not load them.
- **Tenant scripts** run only in the Market service's isolated runtime:
  single-use containers of the runner image, created ahead of use through
  the Docker Engine API with no network, a read-only root, an unprivileged
  user, no capabilities, 256 MiB of memory, one CPU, 32 processes and a
  private 16 MB `/tmp`, and removed after one job. The worker pool checks
  tenant source and bodies with the Python service's own models (it parses,
  never runs, the source), so validation messages are the Python service's.
  Library pins resolve to the tenant's immutable versions (sixty-four
  versions, one MB of source and sixteen levels at most, no cycles).

The Rust service owns everything else: market data, bundles, checks,
accounting, storage, scheduling and delivery. An activation pass commits
each activation in one transaction (its new signals, their deliveries and
its checkpoints, only while the row is unchanged), stops before the next
instrument once the activation was deleted or changed, reports a skipped
stale bar in the instrument's `last_error`, isolates each activation and
starts on a fixed cadence. New signals go to the tenant's `signals` stream
channel, to the tenant's subscriptions on the activation's channels and,
for PAPER and SHADOW entries with forwarding on, to the Execution service's
`/internal/v1/signals`, through the `alert_outbox` (see
[Alerts and notifications](#alerts-and-notifications)). Execution answers a
redelivered signal with 202, so a 409 is a real conflict and is retried.
At most four scans run at once per process; a restart fails every scan
that was still running, so the cap needs no storage.

`tools/market_v1_goldens.py` records the Python service's scripts API on
the DEMO venue (`fixtures/v1/scripts-cases.json`), and
`tests/scripts_goldens.rs` replays it on SQLite and PostgreSQL.
`tests/scripts_wasm.rs` builds the SDK guests and runs them through the
API; `tests/scripts_docker.rs` runs tenant scripts in the runner image
with `JOSEPH_SCRIPT_TESTS=1`.

Batch patches and the result cache are the Python service's
(`scripts/delta.rs` and `scripts/cache.rs`):

- A batch study that names the etag of the result its client holds
  (`base_etag`) gets `patch` instead of `result`: `{}` when unchanged,
  else the same structural patch Python sends, when it is under half the
  result's size as Python measures both. The results sent are remembered
  per tenant and etag (128 MB, 2,048 results); another tenant's or an
  unknown etag gets the whole result.
- Runs go through the same in-process cache: exact results keyed by owner
  (the tenant, or `catalog:<id>:<source_hash>`), every bundle field except
  market data and the instrument's `as_of_ms`, and a fingerprint of the
  bars, auxiliary series and periods (512 results; 64 MB for tenant source,
  128 MB for catalog scripts). Identical runs in flight share one run.
  INCREMENTAL indicators keep a snapshot taken before the last bar (32
  snapshots in 32 MB for tenant source, 256 in 192 MB for catalog scripts,
  4 MB each) and resume only while the bars it evaluated, the auxiliary
  bars closed by then and their period bounds are unchanged; a revised
  closed bar, a revised auxiliary bar or a moved window runs every bar
  again. Python catalog classes pass their raw pickle snapshot to the host
  and back as base64 (the worker never takes a tenant's snapshot); tenant
  source keeps the runner's own text snapshot; Wasm modules take none.
  Scans bypass the cache, as in Python. When the request running a shared
  run goes away, a remaining waiter runs it again; Python lets the first
  run finish in the background.

The cache stays in process memory, as Python's does: one Rust process
serves a deployment, and keys include market data that changes every few
seconds, so Redis would add a round trip without sharing anything useful.

Not ported yet: loading a derivative's open interest or funding for a scan
when its snapshot lacks them.

## Alerts and notifications

With `JOSEPH_RUST_DATABASE_URL` set, the service ports the Market service's
alerts: subscriptions, signal routing, the outbox dispatcher with every
notification channel, and (with the [scripts API](#scripts-api)) Python
alert jobs. Routes, models, status codes and messages are the Python
service's; `tools/market_alerts_goldens.py` records them for
`tests/alerts_api.rs`.

| Route | Behavior |
| --- | --- |
| `GET /v1/alerts/subscriptions` | The tenant's subscriptions on user channels, the configured channels and the public VAPID key (`AlertSubscriptionList`). |
| `PUT`, `DELETE /v1/alerts/subscriptions/{subscription_id}` | Creates or replaces (`AlertSubscription`), or deletes, a Telegram, WhatsApp, Web Push, LINE, e-mail or webhook destination with kind, severity, strategy and quiet-hour filters. Browser push registrations are validated, stored and never returned. |
| `POST /v1/alerts/subscriptions/{subscription_id}/test`, `GET /v1/alerts/deliveries/{delivery_id}` | Queues a notification-only test to an enabled, configured destination (202), and reports a delivery's status (`AlertDelivery`). |
| `GET`, `POST /v1/script-alerts`, `PUT`, `DELETE /v1/script-alerts/{job_id}` | Alert jobs (`AlertJob` in `python_script_jobs`): a pinned alert, indicator or strategy, or a quick price alert, with a frequency, expiry and message ([Developing alerts](../scripting/ALERTS.md)). Once-per-bar-close jobs are evaluated every 10 s on new closed bars; only-once, once-per-bar and every-time jobs by the live engine (`src/alerts/live.rs`) on the market stream. Each fire becomes an `ALERT_ONLY` `CUSTOM_ALERT` signal for the UI and the selected subscriptions. Jobs list newest first, then by id, in both services; `tests/live_alerts.rs` drives the live engine on a pushed stream. |

The dispatcher claims due deliveries every `JOSEPH_ALERT_INTERVAL_S`, 50 at a
time with a 30-second lease, and retries a failure after the channel's
`Retry-After` or a backoff of 2 s doubling to 5 minutes; a permanent
failure, or the sixth, dead-letters it. It claims only deliveries on
channels it has a sender for, so a delivery on a channel without
credentials stays pending, untouched, until a service (Python or Rust)
configured for it delivers it. Either service delivers or resumes what the
other queued (`tests/alert_handover.rs`, SQLite and PostgreSQL).

| Channel | Enabled by | Sends |
| --- | --- | --- |
| UI | Always | The tenant's `signals` stream channel. |
| Telegram | `JOSEPH_TELEGRAM_BOT_TOKEN` | Bot API `sendMessage` with the formatted signal. |
| LINE | `JOSEPH_LINE_CHANNEL_TOKEN` | Messaging API push with a retry key derived from the idempotency key. |
| Webhook | `JOSEPH_WEBHOOK_SECRET` | HTTPS POST of `{"delivery_id", "signal"}` (compact, sorted JSON) signed with `X-Joseph-Signature: sha256=` HMAC of `"{timestamp}.{body}"`. |
| E-mail | `JOSEPH_SMTP_HOST` and `JOSEPH_SMTP_FROM`; `JOSEPH_SMTP_PORT` (587), `JOSEPH_SMTP_USERNAME`, `JOSEPH_SMTP_PASSWORD` | SMTP with STARTTLS (certificate verified against the WebPKI roots and `SSL_CERT_FILE`), AUTH PLAIN or LOGIN, and the Python service's `text/plain` message. |
| WhatsApp | `JOSEPH_WHATSAPP_ACCESS_TOKEN`, `JOSEPH_WHATSAPP_PHONE_NUMBER_ID`, `JOSEPH_WHATSAPP_TEMPLATE`; `JOSEPH_WHATSAPP_LANGUAGE` (`en_US`), `JOSEPH_WHATSAPP_API_VERSION` (`v27.0`) | Cloud API template message with the signal as its one parameter. |
| Web Push | `JOSEPH_WEB_PUSH_PRIVATE_KEY` (raw base64url P-256 key or PKCS#8), `JOSEPH_WEB_PUSH_PUBLIC_KEY`, `JOSEPH_WEB_PUSH_CONTACT` | RFC 8291 `aes128gcm` notification with a VAPID ES256 token; a 404 or 410 disables the device. |
| Execution | `JOSEPH_SERVICE_TOKEN`; `JOSEPH_EXECUTION_URL`, `JOSEPH_FORWARD_SIGNALS` | PAPER and SHADOW entries to `/internal/v1/signals`; a 409 is retried, never counted as delivered. |

The variables are the Market service's, so one deployment configures both
services. Every secret (`JOSEPH_TELEGRAM_BOT_TOKEN`,
`JOSEPH_LINE_CHANNEL_TOKEN`, `JOSEPH_WEBHOOK_SECRET`, `JOSEPH_SMTP_PASSWORD`,
`JOSEPH_WHATSAPP_ACCESS_TOKEN`, `JOSEPH_WEB_PUSH_PRIVATE_KEY`) may instead
name a file in `NAME_FILE`, and `JOSEPH_MARKET_ENV_FILE` may name a dotenv
file whose alert variables fill in what the environment leaves unset.
Credentials stay in the environment and never reach the database, errors,
logs or responses: every channel error is redacted. Subscriptions store
their target and, for Web Push, the browser's registration, in the Python
JSON format. Invalid WhatsApp settings or a mismatched VAPID key pair stop
the service at startup, as in Python.

## Terminal workspaces

With `JOSEPH_RUST_DATABASE_URL` set, the service stores each user's
Terminal workspace set (the row of workspace tabs) as the Market service
does, in `terminal_workspace_sets` (Market migration 2). Without a database
both routes answer 422 `UNSUPPORTED`. Routes, validation order, field
errors and status codes are the Python service's;
`tools/market_workspaces_goldens.py` records them for
`tests/workspaces_api.rs`, which also compares the text of every success,
so member order and number spelling match.

| Route | Behavior |
| --- | --- |
| `GET /v1/terminal/workspaces` | The caller's set: `{"workspace_set": {...}, "revision": n, "updated_at_ms": t}`, or `{"workspace_set": null, "revision": 0, "updated_at_ms": null}` before the first save. |
| `PUT /v1/terminal/workspaces` | Body `{"workspace_set": {...}}`. Stores the set as sent (insignificant whitespace removed, member order kept) and answers the same envelope with `revision` one more than before and `updated_at_ms` from the server clock. |

Both routes need a bearer token (401 without) and act on the caller's own
`(tenant_id, user_id)`: no other user or tenant reads or replaces the set.
The Terminal migrates the set's format itself, so the services check only
its outline, in this order, and answer the first failure with 422
`VALIDATION_FAILED`, the message `The request is invalid.` and one field
error:

| Check | `field` | `message` |
| --- | --- | --- |
| The body is at most 4 MiB (4,194,304 bytes) | `body` | `must be at most 4194304 bytes` |
| Arrays and objects nest at most 64 levels | `body` | `must nest arrays and objects at most 64 levels deep` |
| The body is a JSON object in UTF-8, numbers fit a double, no unpaired surrogate escapes | `body` | `must be a JSON object` |
| `workspace_set` is an object | `body.workspace_set` | `must be an object` |
| `workspace_set.schema_version` is an integer from 1 to 2^63−1 | `body.workspace_set.schema_version` | `must be an integer of at least 1` |
| `workspace_set.workspaces` is an array of 1 to 50 objects | `body.workspace_set.workspaces` | `must be an array of 1 to 50 objects` |

Saves are counted by one upsert statement, so concurrent saves of one user
each get their own revision and the last one wins.

## Storage

Set `JOSEPH_RUST_DATABASE_URL` to cache candle history; in Compose it is
the Market service's PostgreSQL database, the default of the deployment.
The service applies the
Market database's versioned migrations at startup, the same files as the
Python Market service ([database migrations](../OPERATIONS.md#database-migrations)),
and refuses a database a newer release migrated. It accepts SQLx URLs such
as `sqlite://var/rust-market.db` and `postgres://user@host/db`. It also
accepts the Market service's SQLAlchemy forms, such as
`sqlite:///./var/market.db` and `postgresql+psycopg://user@host/db`. SQLite
files use write-ahead logging and a 10-second busy timeout, like the Market
service.

History is read from the cache first. Closed bars of a recent window are
served from process memory when it holds the whole closed part
(`JOSEPH_RUST_CANDLE_MEMORY_BARS`), else from the store wherever its coverage
proves them complete; the bars read are remembered. The service asks the
venue, in one request like the Market service, for everything from the first
uncovered bar on (through the open bar when that is stale too) and writes the
final bars it receives behind the read. The
open bar (and a bar whose venue data is still settling) comes from the live
edge: the live stream keeps it current, and otherwise it is fetched again
only once it is older than a twelfth of a bar, between one and ten seconds,
or a bar has closed since, like the Market service's `edge_ttl_ms`.
Concurrent requests for the same venue window share one venue request.
Equities and rates split closed from open bars on their exchange session
calendar, so the bar in progress of a session that opens at 09:30 New York
reaches the client and nights and weekends are never fetched. The spans a
sparse source (Alpaca, Fugle, the Taiwan reports) proves complete are saved
and remembered with its bars, so a quiet minute stays a quiet minute, not a
gap, and is not fetched again. A bar that is not final yet is returned but
neither saved nor counted as covered.
Final bars from the live stream are remembered at once and queued for
saving, so a slow database never delays updates. A store failure falls back
to the venue. The cached service reports the same `price_adjustment`, epoch
and coverage as the venue alone.
Cached series are separated by venue, timeframe, price adjustment and
adjustment epoch; the epoch is the one the service's basis check last
established. When a series moves to a new adjustment epoch (a corporate
action, or the first check after a start), the service deletes its cached
bars from earlier epochs before reading. Synthetic fixture bars are stored
under the `mock` provider and never mix with venue bars.

| Table | Owner | Contents |
| --- | --- | --- |
| `candle_cache`, `candle_cache_coverage` | Rust | Candles with revisions and the spans they prove, by provider, timeframe and price basis. |
| `instrument_catalog` | Rust | Contract `Instrument` objects with search columns. |
| `sparse_bars`, `sparse_bar_coverage` | Shared | The Market service's recorded one-minute bars and their coverage. |
| `alert_outbox`, `alert_subscriptions`, `signals` | Shared | Alert deliveries with deduplication and retry state, subscriptions, and deduplicated signals. |
| `strategy_activations`, `python_script_jobs` | Shared | Strategy activations, filter scans and alert jobs as the Python service's JSON bodies, updated by compare-and-swap. |
| `terminal_workspace_sets` | Shared | Each user's Terminal workspace set as JSON text, with its save count (`revision`) and last save time. |
| `backtest_runs` | Shared | The tenant's persisted strategy backtest runs: the request's shape, the resolved settings and inputs, the Summary and the Strategy Report as JSON, keyed `(tenant_id, run_id)`. |

Shared tables use the names, columns, constraints and indexes that the Market
service creates, so each service can read a database that the other wrote.
The [store fixtures](../../crates/market-store/fixtures/README.md) describe
the compatibility tests.

## Connect the existing services

Use the opt-in overlay with the base Compose file and the same project name
and environment as your existing stack.

```sh
docker compose -f deploy/docker-compose.yml \
  -f deploy/docker-compose.rust-market.yml up -d --build
```

The helper shares Market's network namespace and listens on loopback port
8040. Market connects using `JOSEPH_RUST_MARKET_URL`, a bare HTTP(S) origin
without credentials or a path. Keep the helper on loopback, because it serves
the private boards without access checks and Market enforces the tenant
entitlements. Market refuses to start when a tenant list is set without
its source. The candle route serves
BTCUSDT perpetual at 1m and 5m through the existing authenticated Market API.
The Terminal build obtains its generated Wasm assets from the helper's build
context when the Wasm flag is enabled. [Compose additional build contexts](https://docs.docker.com/reference/compose-file/build/#additional_contexts)

| Overlay setting | Purpose |
| --- | --- |
| `JOSEPH_TERMINAL_RUST_HEATMAP=1` | Builds the Terminal with the Rust treemap for the existing heatmap and market overview. |
| `JOSEPH_BINANCE_OVERVIEW_TENANTS` | Comma-separated tenant IDs granted access to `crypto_binance_usdt`. Enables the private Binance board. |
| `JOSEPH_NIFTY_OVERVIEW_TENANTS` | Comma-separated tenant IDs granted access to `in_nifty500`. Configure both NIFTY source files to serve this dataset. |
| `JOSEPH_OVERVIEW_DATA_DIR` | Read-only directory mounted at `/run/joseph-overview` in the helper. Defaults to `deploy/overview-data`. |
| `JOSEPH_NIFTY500_MEMBERS`, `JOSEPH_UPSTOX_TOKEN_FILE` | Set to paths within `/run/joseph-overview`. Both files must be readable by the helper's user. |
| `JOSEPH_YAHOO_ENABLED` | `false`. Set `true` in both Market and the helper for the keyless, delayed S&P 500 and NIFTY 500 boards (personal, non-commercial use only). The NIFTY board still needs `JOSEPH_NIFTY_OVERVIEW_TENANTS`. |
| `JOSEPH_RUST_VENUES` | The helper's venues; add `nasdaq,nyse,cboe,nse` for delayed Yahoo charts. |

Supply membership and market data that your deployment is authorized to
display to the configured tenants. The NIFTY CSV takes `Company Name`,
`Industry`, `Symbol`, and `ISIN Code`. Include `Shares Outstanding` when
authorized to use that data for INR market-cap sizing. The provider rereads
the token file when it refreshes quotes. Price and history requests use the
Upstox market-data endpoints. [NIFTY 500 index](https://www.niftyindices.com/indices/equity/broad-based-indices/NIFTY-500)
· [Upstox quotes](https://upstox.com/developer/api-documentation/get-full-market-quote/)
· [Upstox historical candles](https://upstox.com/developer/api-documentation/v3/get-historical-candle-data/)

The helper serves its routes without authentication by default. Set
`JOSEPH_RUST_DEV_TOKENS` and `JOSEPH_RUST_REQUIRE_AUTH=true` before you expose
it beyond loopback.

Return to the base deployment by stopping the `binance-rust-feed` service
with the overlay, then running `up -d --build market web` using only the base
Compose file and the same project environment.

## Full Rust stack in Compose

[`deploy/docker-compose.rust-market-service.yml`](../../deploy/docker-compose.rust-market-service.yml)
runs this service as the Market service itself, in place of the Python
one, and with
[`docker-compose.rust-execution.yml`](../../deploy/docker-compose.rust-execution.yml)
the whole stack is Rust: Rust Market, Rust Execution, the Terminal and
PostgreSQL. One command builds and starts it from `deploy/.env`:

```sh
make compose-up-rust
# the same, by hand:
docker compose -f deploy/docker-compose.yml \
  -f deploy/docker-compose.rust-market-service.yml \
  -f deploy/docker-compose.rust-execution.yml --env-file deploy/.env up -d --build --wait
# exit path back to the Python services (same database):
make compose-up
```

The image ([`crates/market-engine/Dockerfile.service`](../../crates/market-engine/Dockerfile.service))
holds the binary and the Python Market environment its script workers
run (built-ins and the plugin packages of `MARKET_PLUGIN_REQUIREMENTS`,
with the same build arguments and secret as the Python image), as user
10001 on port 8000 with a `/health` healthcheck. The overlay keeps the
`market` service's name, port, volume, secrets mount and every setting of
the Python service: the execution URL and service token for signal
forwarding, the script plugin settings, the strategy and alert loop
intervals, and every notification channel setting (Telegram, LINE,
WhatsApp, web push, webhook, SMTP with `JOSEPH_SMTP_PORT`, and the
`*_FILE` variants of their secrets under `/run/joseph-secrets`), so the
Rust [alerts module](#alerts-and-notifications), which starts because the
database URL is set, sees the same configuration as Python's. It adds:

| Setting | Compose value |
| --- | --- |
| `JOSEPH_RUST_BIND` | `0.0.0.0:8000` |
| `JOSEPH_RUST_SOURCE` | `live` (`JOSEPH_RUST_SOURCE`; `mock` for the DEMO venue) |
| `JOSEPH_RUST_VENUES` | `binance,bybit,okx,coinbase,kraken,hyperliquid` unless set |
| `JOSEPH_RUST_DATABASE_URL` | the Market database (`JOSEPH_MARKET_DATABASE_URL` or the `postgres` service's `joseph_market`) |
| `JOSEPH_RUST_DEV_TOKENS`, `JOSEPH_RUST_REQUIRE_AUTH` | `JOSEPH_DEV_TOKENS`; `false` unless set |
| `JOSEPH_RUST_PYTHON_WORKER` | the image's Python (scripts API on: built-in and plugin scripts) |
| `JOSEPH_SCRIPT_RUNTIME`, `JOSEPH_SCRIPT_RUNNER_IMAGE`, `JOSEPH_SCRIPT_TIMEOUT_S`, `JOSEPH_SCRIPT_WORKERS` | from [`docker-compose.scripts.yml`](../../deploy/docker-compose.scripts.yml), which `make compose-up-rust` adds for `JOSEPH_SCRIPT_RUNTIME=docker` exactly as for the Python service (runner image, socket mount at the default `DOCKER_HOST` path, socket group) |
| `JOSEPH_SCRIPT_WASM_DIR` | unset; a directory of `*.wasm` catalog scripts, e.g. on the `market-data` volume |
| `JOSEPH_RUST_INSTRUMENTS_FILE` | unset; a path under `/app/var` seeds the catalog of a fresh database |
| `JOSEPH_CORS_ORIGINS` | as for the Python service: the Terminal's origin. The service applies the Python CORS policy, and its market stream accepts these origins besides its own pages (Python accepts any origin) |
| `SSL_CERT_FILE` | `JOSEPH_SMTP_CA_FILE`: a PEM bundle of an internal SMTP CA, added to the e-mail sender's roots |
| `JOSEPH_TRADE_RECORDING`, `JOSEPH_TRADE_BAR_RETENTION_DAYS`, `JOSEPH_TRADE_RECORD_INSTRUMENTS`, `JOSEPH_TRADE_RECORD_MAX_INSTRUMENTS`, `JOSEPH_TRADE_BACKFILL_MAX_CALLS`, `JOSEPH_TRADE_ARCHIVE_URL` | the trade recorder's settings from `deploy/.env`, with the Python service's defaults (`7e88534f`) |
| `JOSEPH_BINANCE_ARCHIVE`, `JOSEPH_BINANCE_ARCHIVE_DIR`, `JOSEPH_BITGET_ARCHIVE`, `JOSEPH_BITGET_ARCHIVE_DIR`, `JOSEPH_LIGHTER_ARCHIVE` | the Binance Vision, Bitget and Lighter day-file trade archives under the market-data volume (`true`, `./var/binance-vision`, `true`, `./var/bitget-archive`, `true`); the Lighter parquet switch is forwarded by the compose file (`a33d18fc`), matching the engine's default |

Both Market services read and write the same shared tables in the same
format, so the database moves between them in either direction; run one
of them at a time (recreating `market` stops the old container first).
Python's own tables stay as they are while Rust runs, and Rust's candle
cache stays while Python runs.

What the Rust stack serves now, compared with the Python Market service:
recorded-trade persistence and the true deltas served from it, the TWSE/TPEx
recorded intraday minutes from the Market Information System with the MIS
recorder, the Alpaca daily and multiplexed streams and the US seconds bars,
the venue instrument listings — TWSE/TPEx parsers, the Nasdaq-Trader
directory and Treasury — behind the same provider gates as Python
(`53e69981`, `9aca6aad`, `7e017b1f`, `c19a45cd`, `44f316bd`, `81791370`),
and the delayed Yahoo fundamentals board with its Python proxy
(`66512ef7`, `9b01240d`).
The heatmaps, the MCP server, `feed_health` and the timeframes a venue does
not natively publish (folded from shorter native bars) are served. The
mission's record — the slice log and the resumption disciplines — lives in
[RUST_PARITY_MISSION.md](RUST_PARITY_MISSION.md).

## Read candle history from Rust

Use `joseph-candles-client` as a workspace dependency for typed v1 history.
`CandlesClient::candles` reads one series. `CandlesClient::batch` keeps results
in request order and reports errors per series. The client pages backwards over
the engine's 5,000-bar limit, preserves exact decimals and reports a basis
change if the provider or corporate-action normalization changes during paging.

Run the CLI from the repository root against your Market service. For an
authenticated deployment, supply its bearer token in `JOSEPH_MARKET_TOKEN`.

```sh
cargo run --locked -p joseph-candles-client -- --count 1000 \
  binance:perp:BTCUSDT@1h nasdaq:stock:AAPL@1d
cargo run --locked -p joseph-candles-client -- --format csv \
  binance:perp:BTCUSDT@5m
```

JSON includes provenance, gaps and the adjustment basis for each series.

## Order books

`GET /v1/market/orderbook?instrument_id=...&depth=50` returns the v1
`OrderBook` with 1 to 1,000 levels per side; other depths return
`VALIDATION_FAILED`. The Python Market service serves the same venues with
the same rules and returns the same JSON for the same venue messages: both
suites replay the synthetic venue fixtures in
[`joseph-market-engine/fixtures/books/`](../../joseph-market-engine/fixtures/books).

A request opens the instrument's live book on demand and keeps it open for
`JOSEPH_RUST_ORDERBOOK_IDLE_S` (Python: `JOSEPH_ORDERBOOK_IDLE_S`, both 60 s)
after the last request, so a polling client such as the paper simulator
reads the live book rather than the venue's REST endpoint. The request waits
up to 3 seconds for a synced, fresh view. When the book is not synced in
time, has aged out, or the request asks for more levels than the live feed
keeps (and the REST endpoint returns more), a REST snapshot capped at the
venue's limit serves it instead: at most one per instrument a second, shared
by concurrent requests. A REST book is stale only when crossed. An
instrument the venue rejects is answered with `VALIDATION_FAILED` from
memory for a minute.

A stream client subscribes with
`{"channel": "orderbook", "instrument_id": "bybit:perp:BTCUSDT"}` and no
timeframe (Rust only). It receives `orderbook.updated` envelopes on the
channel `orderbook:{instrument_id}`, whose payload is the same `OrderBook`
with 50 levels per side, at most ten a second.

| Venue | Markets | Live source | Live levels | REST levels | Sequence and checksum |
| --- | --- | --- | --- | --- | --- |
| Binance | spot, USDⓈ-M perpetual | `{symbol}@depth@100ms`, seeded by `/api/v3/depth` or `/fapi/v1/depth` | 1,000 | 1,000 | Spot: `U` bridges the book ID. Perpetual: first event straddles the snapshot, then `pu` equals the previous `u`. |
| Bybit | spot, USDT linear | `orderbook.200.{symbol}` | 200 | 200 spot, 500 linear | Snapshot, then deltas with `u` one higher each time. |
| OKX | spot, USDT swap | public `books` | 400 | 400 (`/api/v5/market/books`) | Each update's `prevSeqId` equals the previous `seqId`. A nonzero `checksum` (CRC-32 of the best 25 levels interleaved) is verified; OKX currently sends 0. |
| Coinbase | spot | Advanced Trade `level2` and `heartbeats` | 1,000 | 1,000 (Exchange `/products/{id}/book?level=2`) | `sequence_num` must rise by one on every message of the connection; a gap reconnects. Views carry no sequence. |
| Kraken | spot | WebSocket v2 `book`, depth 100 | 100 | 500 (`/0/public/Depth`) | Every message's CRC-32 of the best 10 asks and bids, in Kraken's own decimal text, is verified; `checksum_verified` reports it. |
| Hyperliquid | main-dex and HIP-3 perpetual | `l2Book` | 20 | 20 | Every message is a full snapshot without a sequence number. |
| Bitget | spot, USDT futures | public `books` | 1,000 | 150 spot, 100 futures | Each update's `pseq` equals the previous `seq` (Bitget removed its checksum in 2026). |
| MEXC | USDT perpetual | JSON `sub.depth`, seeded by `/api/v1/contract/depth/{symbol}` | 1,000 | 1,000 | Pushes bridge the snapshot `version` like Binance spot; contracts are converted to base units with the contract size. |
| Lighter | perpetual | `order_book/{market_id}` | 1,000 | 250 orders, aggregated by price | Each update's `begin_nonce` equals the previous `nonce`. |

Deriv publishes no order book; its instruments answer `VALIDATION_FAILED`
here and `UNSUPPORTED` in the Python service. One upstream subscription
serves every client of an instrument. A sequence gap, a checksum mismatch, a
crossed book or a disconnect publishes the last levels with `stale: true`,
then the feed reconnects with backoff and resyncs from a fresh snapshot. A
book whose last applied message is more than 5 seconds old is also stale.
`venue_sequence` is the last applied update ID, or null where the venue has
none (Hyperliquid, Kraken, Coinbase). Binance USDⓈ-M depth streams use the
`wss://fstream.binance.com/public/ws` path.
Use `--to-ms` for an exclusive UTC end time and `--include-open` to include a
still-forming candle. [Python NumPy client](../../joseph-candles/README.md)

## Credentialed live smoke (2026-12-06)

On Sunday 2026-12-06, with the markets closed, the maintainer's Alpaca keys
(free plan, IEX feed), Fugle key (free tier) and production vault key ran
through the Python and Rust services on PostgreSQL 17 with
[`tools/rehearsal/smoke.py`](../../tools/rehearsal/smoke.py). The keys lived
only in the service processes' environments. A scan of every log and report
found none of them. The vendor data stayed outside the repository and was
deleted after the run. Each service paced its own vendor requests, and the
tool ran one service at a time.

```sh
set -a; . /path/to/credentials.env; set +a   # JOSEPH_ALPACA_*, JOSEPH_FUGLE_API_KEY, JOSEPH_VAULT_MASTER_KEY
export JOSEPH_REHEARSAL_PG=postgresql://joseph:joseph@127.0.0.1:5432/joseph
PY=joseph-market-engine/.venv/bin/python
$PY tools/rehearsal/smoke.py market --port 18600   # about 20 minutes
$PY tools/rehearsal/smoke.py vault --port 18700
```

**Market.** The smoke read 126 closed windows that end on 2026-12-05. It
used nine series: `nyse:etf:SPY`, `nasdaq:stock:AAPL`, `MSFT` and `NVDA`,
`nyse:stock:JPM` and `BRK.B`, `twse:stock:2330`, `twse:etf:0050` and
`tpex:stock:6488`. Each series ran at all 14 v1 timeframes, with 14 days of
`1m` to `5m`, 35 days of `15m` and `30m`, 96 days of `1h` to `12h`, 1,100
days of `1d`, 2,400 days of `1w` and 3,700 days of `1M`. Rust read every
window cold, then again from its candle cache, and Python read each window
once. The final run gave these results:

| Check | Result |
| --- | --- |
| Python and Rust bars, receipt time excepted | 69,007 of 69,007 identical. Every one of the 126 windows had the same `complete`, `gaps`, `price_adjustment` and `feed_state` in both services. |
| Rust cold and Rust cached | 69,007 of 69,007 identical. The cached read took 20 s, against 604 s cold (debug build, paced by the vendors) and 424 s for Python. The cache then held 69,007 bars in 210 coverage spans. |
| Reads up to the current time (`1m` from 2026-12-03, Fugle's intraday endpoint included) | 3,144 of 3,144 bars identical. On a Sunday the endpoint returns no current session. |
| XNYS calendar | Thanksgiving (2026-11-26) has no bars, and the early close of 2026-11-27 ends with the 12:59 minute. Labor Day and Thanksgiving are the only weekdays without bars in the last 100 days. No closed window had a gap, including BRK.B on the thin IEX tape (2,597 minutes over nine sessions). |
| XTAI calendar | The weekdays without bars are 2026-09-25, 09-28, 10-09, 10-23 and 10-26, and none of them is a gap. 2330, 0050 and 6488 have no minute gaps, and the services agree. |
| Corporate actions | Alpaca reports `SPLIT` and Fugle reports `ALL`, with epochs, in both services. The largest daily close change is 10 % on the Taiwan names (the price limit), so the 0050 split on 2025-06-18 is continuous. NVDA is continuous across its split on 2024-06-10. |
| Closing prints (IEX carries no closing cross) | The `1d` close equals the last minute's close in 53 of 54 US sessions and in all 30 Taiwan sessions. The exception is NVDA on 2026-11-23, where Alpaca's IEX daily bar differs from its own minute bars, the same way in both services. |
| Snapshots (AAPL, SPY, 2330, 6488) | All four return 200 and `LIVE` from `alpaca.rest` or `fugle.rest`. Python adds the best bid, ask and spread. Rust has no quote adapters yet, so it leaves them null. |
| S&P 500 board (Python, membership file of six names, `JOSEPH_YAHOO_ENABLED=true` through the Rust helper) | Alpaca beats Yahoo. The provenance is the Alpaca IEX snapshots, the split-adjusted Alpaca daily bars and the licensed membership file, and the helper's Yahoo board route served no request. The entitled tenant sees 6 tiles, all 6 priced. The other tenant gets 403 `FORBIDDEN` with "S&P 500 overview is unavailable for this tenant", and its catalog lists the board as unavailable. |
| Rust US routes with Yahoo enabled | They keep Alpaca (`alpaca.rest`). |
| `sparse_bars` | Empty in both databases. Fugle REST history never writes this table. Only the Python Taiwan adapter's MIS recording during a session and SinoPac kbars do, so it needs a weekday run. |

The first runs found four bugs, all fixed and covered by offline tests that
use synthetic data in the vendors' documented shapes:

1. **The Rust candle cache hid the venue's price basis and coverage.** On
   a database, every equity batch said `RAW` without an epoch, each quiet
   minute of a sparse source became a gap that was fetched again on every
   read (7 on 6488 in one session, more on the thin Cboe ETF GOVT), and
   adjusted bars were cached under `RAW`, so they would have survived a
   corporate action. For more, see [Storage](#storage)
   (`crates/market-engine/tests/cached_equities.rs`).
2. **The Rust cache dropped the bar in progress** of a session whose bars
   start at :30 UTC, such as the New York 1h bars. Found by reading the
   code. The same test covers it.
3. **Rust adjusted prices differed from Python in the last digit.** This
   hit 156 Fugle-adjusted 2330 bars at `1h` to `12h`, from before an
   ex-dividend date. Rust now computes each factor, scaled price and
   scaled volume exactly and rounds once to 28 significant digits, ties to
   even, as Python's decimal context does. It matches 20,000 generated
   Python results. The one exception: a factor below 0.1 keeps at most 28
   decimal places in a `Decimal`, which is fewer digits than Python keeps.
   Covered by `factors_round_like_the_python_decimal_context` in both
   services.
4. **A capped Fugle fetch served a partial leading month or week as
   final.** This bug was in both services. The 12th call of the ten-year
   `1M` window started on 2017-01-22, and Rust then returned a January
   2017 bar built from two sessions. Now such a period is left out and
   stays a gap until a later fetch reads all of it. Covered by
   `capped_fetch_leaves_out_partial_leading_periods` in both services.
   On a second read the Rust cache fetches the missing months and the
   window becomes complete, while Python reports the same gap again.

**Known differences**, left as they are:

- The batch `source` names the venue in Python (`nasdaq.rest`, `twse.rest`)
  and the provider in Rust (`alpaca.rest`, `fugle.rest`). The bars' own
  `source` agree. Rust partitions its cache by that provider.
- The Rust candle route does not check the catalog. Rust served
  `nyse:etf:GOVT` from Alpaca, where Python answers `NOT_FOUND` because
  GOVT is a Cboe listing.
- `price_adjustment_epoch_ms` is the epoch in which each process first
  checked the basis, so it differs between processes.
- On one of the three runs, a cold Rust read of the 6488 `1w` window
  answered 503 `VENUE_UNAVAILABLE` (retryable). The next read served the
  window.

**Vault.** The Python Execution service, then the Rust one, ran on one
scratch PostgreSQL database with the production vault key. Each sealed a
FAKE Binance key that a tenant connected through `POST
/v1/accounts/connect/start`. Each service then verified the other
service's account. The Binance URLs and `JOSEPH_VENUE_SANDBOX=binance`
pointed at a local mock of the futures testnet. With the LIVE gate on, the
mock answered `accountConfig` and checked that each request carried the
right FAKE key with a valid HMAC signature. Rust opened the envelope
Python sealed, and Python opened the one Rust sealed. Both accounts reached
`CONNECTED`, and every signature (2 per key) was valid. No request left
the machine, and the database was dropped afterwards.

## Verify

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
docker build -f crates/market-engine/Dockerfile -t joseph-rust-slice:local .
docker run --rm -p 127.0.0.1:8040:8040 joseph-rust-slice:local
```

With a fresh fixture server or container running, run the browser tests from
another shell.

```sh
pnpm --dir joseph-terminal install --frozen-lockfile
pnpm --dir joseph-terminal --filter @joseph/web exec playwright install chromium
pnpm --dir joseph-terminal --filter @joseph/web exec playwright test --config playwright.rust.config.ts
```

Contract tests check the Rust v1 responses and stream envelopes against
the JSON Schemas. They also compare responses with goldens recorded from the
Market service for the same Binance fixtures, and the DEMO venue's venues,
instruments, candles, snapshots and order books at two fixed clocks
(`fixtures/v1/demo-venue.json`, `tests/demo_venue.rs`). After a Market contract changes,
regenerate the goldens and rerun the tests. Store tests always run on SQLite.
They read a database written by the Market service. When `uv` or a synced
`joseph-market-engine/.venv` is available, they also write a database for the
Market service to read. Set
`JOSEPH_TEST_POSTGRES_URL` to run them against PostgreSQL.

```sh
uv run --project joseph-market-engine python tools/market_v1_goldens.py
uv run --project joseph-market-engine python tools/market_v1_goldens.py --check
uv run --project joseph-market-engine python tools/market_alerts_goldens.py
uv run --project joseph-market-engine python tools/market_alerts_goldens.py --check
uv run --project joseph-market-engine python tools/market_workspaces_goldens.py
uv run --project joseph-market-engine python tools/market_workspaces_goldens.py --check
```

The alert tests (`tests/alert_senders.rs`) send every channel to local mock
servers, including an SMTP server with a generated certificate; nothing
real is contacted. `tests/alert_handover.rs` runs
`tools/market_alerts_handover.py` to hand one database between the
services, on PostgreSQL too when `JOSEPH_TEST_POSTGRES_URL` is set.

Set `JOSEPH_RUST_URL` to test a different address. The Rust integration tests
serve local mock venue endpoints and never contact a live venue. They check
Binance parity with the Python fixture, history paging and throttling for each
venue, Coinbase and Lighter polling, and backfill before the Binance, Bybit,
OKX, Bitget, MEXC and Deriv streams resume. The MEXC mock pushes Protobuf
frames; the Deriv mock checks socket-pool reuse and streams that open or
reconnect over a weekend close. Parser tests use the
[venue fixtures](../../crates/market-feeds/fixtures/README.md).
Hyperliquid candle, book and funding parsers and the Binance USDⓈ-M depth
snapshot use Joseph's captures. Order-book tests replay snapshots and
deltas, gaps, crossed books and the depth bound, and mock WebSocket tests
check resync after a Bybit gap, a Binance reconnect and teardown of the
shared Hyperliquid subscription. The Rust order-book golden
([orderbook-v1.json](../../crates/market-engine/fixtures/orderbook-v1.json))
is validated against the JSON Schema and compared with the Python response
by `joseph-market-engine/tests/integration/api/test_rust_orderbook.py`.
They also exercise Upstox quote and historical requests against a local mock.

To verify the integrated Terminal heatmap using the same Wasm geometry, run
the following from the repository root.

```sh
tools/build-terminal-web.sh joseph-terminal/apps/web/public/rust-terminal
NEXT_PUBLIC_RUST_HEATMAP=1 pnpm --dir joseph-terminal --filter @joseph/web \
  exec playwright test e2e/heatmap.spec.ts
```

The [source and parity baseline](OPENTERN_RUST_BASELINE.md) records
prototype provenance, verified behavior and outstanding acceptance work
for each stage.
