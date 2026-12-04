# Rust workspace: run the OpenTern migration slice

The Rust market service provides read-only v1 history and streaming for
crypto spot and perpetual markets on Binance, Bybit, OKX, Coinbase and Kraken,
and for Taiwan and US stocks and ETFs and US Treasury rates on their exchange
session calendars.
It preserves price and volume as decimal strings and shares one upstream
subscription per series. The
standalone browser page uses synthetic US, India and crypto overview boards
and Rust/Wasm for treemap, candlestick and Heikin-Ashi geometry.

The existing Terminal can use the Rust treemap and existing Market can route
BTCUSDT perpetual candles through the same Rust service. Market can also
serve configured Binance USDT and NIFTY 500 boards to entitled tenants.
[Migration acceptance record](OPENTERN_RUST_BASELINE.md#first-slice-acceptance)

## Run locally

From the repository root, use Rust 1.88 or later and wasm-bindgen CLI 0.2.108.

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
| `JOSEPH_RUST_SOURCE` | `fixture` | Synthetic Binance candles report `DEMO`. Set `live` to read the public venue feeds without credentials. `binance` is an alias of `live`. |
| `JOSEPH_RUST_VENUES` | `binance,bybit,okx,coinbase,kraken` | Comma-separated venues served in `live` mode. Add `twse`, `tpex`, `nasdaq`, `nyse`, `cboe` or `treasury` to serve equities and rates. Other venues return `VALIDATION_FAILED`. |
| `JOSEPH_TW_DATA_SOURCE` | `twse` | `twse` reads the official TWSE and TPEx daily reports. `fugle` reads Fugle for every Taiwan timeframe. |
| `JOSEPH_FUGLE_API_KEY` | Unset | Fugle market-data key, or `JOSEPH_FUGLE_API_KEY_FILE` naming a file that holds it. |
| `JOSEPH_FUGLE_ADJUSTED_DAILY` | `true` | `1`, `true`, `yes` or `on` serves Fugle history on its confirmed corporate-action basis (`ALL`) at every timeframe. Any other value serves raw prices (`RAW`). Live quotes and volume stay native. |
| `JOSEPH_ALPACA_KEY_ID`, `JOSEPH_ALPACA_SECRET_KEY` | Unset | Alpaca market-data credentials, or the `_FILE` variants naming files that hold them. |
| `JOSEPH_ALPACA_FEED` | `iex` | `iex`, `sip` or `delayed_sip`. Only `sip` and `delayed_sip` carry the closing cross. |
| `JOSEPH_FRED_API_KEY` | Unset | FRED key for the `treasury:rate:FRED_*` series, or `JOSEPH_FRED_API_KEY_FILE`. |
| `JOSEPH_RUST_WASM_DIR` | `target/terminal-web` | Directory containing the generated browser binaries and loader. |
| `JOSEPH_RUST_SPOT_OVERVIEW` | Off | Set to `true` in `live` mode on a loopback listener to enable the private Binance spot board. |
| `JOSEPH_NIFTY500_MEMBERS` | Unset | Absolute path to the entitled constituent CSV. Set with `JOSEPH_UPSTOX_TOKEN_FILE` in `live` mode on loopback. |
| `JOSEPH_UPSTOX_TOKEN_FILE` | Unset | Absolute path to a file containing the current Upstox market-data access token. |

## Live venues

A router sends each series to the adapter for its venue and market type.
Instrument IDs use Joseph's `{venue}:{market_type}:{venue_market_id}` form and
match the IDs of the Market service. An unrouted venue, a malformed native ID
or a timeframe the venue does not publish returns `VALIDATION_FAILED`.

| Venue | Instrument IDs | Timeframes | History page | Live updates |
| --- | --- | --- | --- | --- |
| Binance | `binance:spot:BTCUSDT`, `binance:perp:BTCUSDT` | All v1 timeframes from `1m` to `1M` | 1,000 spot, 1,500 perpetual | Native WebSocket, `binance.ws` |
| Bybit | `bybit:spot:S_BTCUSDT`, `bybit:perp:BTCUSDT` (USDT linear) | All except `8h` | 1,000 | Native WebSocket, `bybit.ws` |
| OKX | `okx:spot:BTC-USDT`, `okx:perp:BTC-USDT-SWAP` | All except `8h`; `6h` and longer use OKX's UTC bars | 100 | Native WebSocket, `okx.ws` |
| Coinbase | `coinbase:spot:BTC-USD` | `1m`, `5m`, `15m`, `1h`, `6h`, `1d` | 300 | REST polling every 5 seconds, `POLL` and `coinbase.rest` |
| Kraken | `kraken:spot:XBTUSD` (REST alternate name) | `1m`, `5m`, `15m`, `30m`, `1h`, `4h`, `1d` | 720 | Native WebSocket v2, `kraken.ws` |
| TWSE, TPEx official | `twse:stock:2330`, `twse:etf:0050`, `tpex:stock:6488`, `tpex:etf:00679B` | `1d`, `1w`, `1M` | Monthly reports | REST polling of the current month every 60 seconds, `twse.rest`, `tpex.rest` |
| Fugle | Same Taiwan IDs | All v1 timeframes from `1m` to `1M` | 12 requests per batch, newest first | REST polling of today's minutes every 10 seconds, `fugle.rest` |
| Alpaca | `nasdaq:stock:AAPL`, `nyse:stock:BRK.B`, `cboe:etf:GOVT` | All v1 timeframes from `1m` to `1M` | 20 pages of 10,000 | REST polling of recent minutes every 5 seconds, `alpaca.rest` |
| US Treasury, FRED | `treasury:rate:UST10Y`, `treasury:rate:FRED_DGS10` | `1d`, `1w`, `1M` | Yearly CSV, FRED observations | REST polling every 15 minutes, `treasury.csv`, `fred.rest` |

History reports `LIVE` with the venue's `.rest` source. Adapters page
backwards from the requested end and parse every price and volume exactly.
Kraken keeps only its newest 720 bars per interval, so an older window
reports gaps. Kraken weekly bars open on Thursdays and are not offered.
Bybit and OKX send a closed-bar flag. Kraken has none, so the adapter closes
a bar when the first update of a later bar arrives. HTTP 429, HTTP 418, a
`Retry-After` header or a venue throttle code returns `RATE_LIMITED`.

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

A channel's `feed_mode` may be `AUTO`, `NATIVE_WS` for a pushing venue or
`REST_POLL` for Coinbase. The spike accepts one candle channel per WebSocket connection. When a client
requests replay on a new socket, the server responds with
`snapshot_required`; the client refetches REST history. The migration server
can run independently as a local process or as the private Market helper.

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

Supply membership and market data that your deployment is authorized to
display to the configured tenants. The NIFTY CSV takes `Company Name`,
`Industry`, `Symbol`, and `ISIN Code`. Include `Shares Outstanding` when
authorized to use that data for INR market-cap sizing. The provider rereads
the token file when it refreshes quotes. Price and history requests use the
Upstox market-data endpoints. [NIFTY 500 index](https://www.niftyindices.com/indices/equity/broad-based-indices/NIFTY-500)
· [Upstox quotes](https://upstox.com/developer/api-documentation/get-full-market-quote/)
· [Upstox historical candles](https://upstox.com/developer/api-documentation/v3/get-historical-candle-data/)

Return to the base deployment by stopping the `binance-rust-feed` service
with the overlay, then running `up -d --build market web` using only the base
Compose file and the same project environment.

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
Use `--to-ms` for an exclusive UTC end time and `--include-open` to include a
still-forming candle. [Python NumPy client](../../joseph-candles/README.md)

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

Set `JOSEPH_RUST_URL` to test a different address. The Rust integration tests
serve local mock venue endpoints and never contact a live venue. They check
Binance parity with the Python fixture, history paging and throttling for each
venue, Coinbase polling, and backfill before the Binance, Bybit and OKX
streams resume. Parser tests for Bybit, OKX, Coinbase and Kraken use the
[synthetic venue fixtures](../../crates/market-feeds/fixtures/README.md).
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
