# Rust workspace: run the OpenTern migration slice

The Rust market service provides read-only v1 history and streaming for
crypto spot and perpetual markets on Binance, Bybit, OKX, Coinbase and Kraken.
It serves the Market service's instrument search, candle, snapshot and market
stream contracts, and can cache candle history in SQLite or PostgreSQL.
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
| `JOSEPH_RUST_VENUES` | `binance,bybit,okx,coinbase,kraken` | Comma-separated venues served in `live` mode, in search-rank order. Other venues return `NOT_FOUND`. The fixture source serves `binance`. |
| `JOSEPH_RUST_DATABASE_URL` | Unset | Market store for the candle cache and the instrument catalog. Unset keeps history in memory. See [Storage](#storage). |
| `JOSEPH_RUST_INSTRUMENTS_FILE` | Unset | Absolute path to a contract `InstrumentList`, such as a saved Market `/v1/instruments?limit=5000` response. It replaces the cached catalog of each venue it lists. The fixture source embeds a Binance catalog. |
| `JOSEPH_RUST_DEV_TOKENS` | Unset | Comma-separated `token:tenant:user` bearer tokens, in the format of the Market service's `JOSEPH_DEV_TOKENS`. |
| `JOSEPH_RUST_REQUIRE_AUTH` | Off | Set to `true` to require a bearer token on every `/v1/` and `/internal/` route and the market stream. Requires `JOSEPH_RUST_DEV_TOKENS`. |
| `JOSEPH_RUST_SNAPSHOT_STALE_AFTER_MS` | `30000` | Age at which `/v1/market/snapshot` reports `stale`. |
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

History reports `LIVE` with the venue's `.rest` source. Adapters page
backwards from the requested end and parse every price and volume exactly.
Kraken keeps only its newest 720 bars per interval, so an older window
reports gaps. Kraken weekly bars open on Thursdays and are not offered.
Bybit and OKX send a closed-bar flag. Kraken has none, so the adapter closes
a bar when the first update of a later bar arrives. HTTP 429, HTTP 418, a
`Retry-After` header or a venue throttle code returns `RATE_LIMITED`.

A channel's `feed_mode` may be `AUTO`, `NATIVE_WS` for a pushing venue or
`REST_POLL` for Coinbase. The migration server can run independently as a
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
| `GET /v1/instruments` | Searches the catalog by `venue`, `market_type`, `q` and `limit` (1–5,000, default 500). Exact base or native ID matches rank first, then base prefixes, status and venue order. The catalog comes from the market store or `JOSEPH_RUST_INSTRUMENTS_FILE`, because the Rust venues do not download instrument metadata yet. |
| `GET /v1/candles` | Returns a `CandleBatch` with gaps and the price basis. `REPLAY` returns `MISSING_DATA`. A venue that is not enabled returns `NOT_FOUND`. |
| `GET /v1/market/snapshot` | Returns a `MarketSnapshot`, cached for one second. The last price and rolling 24-hour change, volume and turnover come from the newest 288 five-minute bars of the series. Book, mark, index, funding and open interest stay `null` until the venues have ticker adapters. |
| `GET /v1/stream/market` | Serves the resumable market stream described below. |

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
The Rust service does not publish `feed_health` yet and answers it with
`UNSUPPORTED`.

## Storage

Set `JOSEPH_RUST_DATABASE_URL` to cache candle history. The service creates
missing tables at startup and keeps existing tables. It accepts SQLx URLs such
as `sqlite://var/rust-market.db` and `postgres://user@host/db`. It also
accepts the Market service's SQLAlchemy forms, such as
`sqlite:///./var/market.db` and `postgresql+psycopg://user@host/db`. SQLite
files use write-ahead logging and a 10-second busy timeout, like the Market
service.

History is read from the cache first. Closed bars are served from the
store wherever its coverage proves them complete. The service fetches only the
uncovered spans and the open bar from the venue and saves the final bars it
receives. Final bars from the live stream are queued for saving, so a slow
database never delays updates. A store failure falls back to the venue.
Cached series are separated by venue, timeframe, price adjustment and
adjustment epoch. When a series moves to a new adjustment epoch, the service
deletes its cached bars from earlier epochs before reading. Synthetic fixture
bars are stored under the `mock` provider and never mix with venue bars.

| Table | Owner | Contents |
| --- | --- | --- |
| `candle_cache`, `candle_cache_coverage` | Rust | Candles with revisions and the spans they prove, by provider, timeframe and price basis. |
| `instrument_catalog` | Rust | Contract `Instrument` objects with search columns. |
| `sparse_bars`, `sparse_bar_coverage` | Shared | The Market service's recorded one-minute bars and their coverage. |
| `alert_outbox`, `alert_subscriptions`, `signals` | Shared | Alert deliveries with deduplication and retry state, subscriptions, and deduplicated signals. |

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

Contract tests check the Rust v1 responses and stream envelopes against
the JSON Schemas. They also compare responses with goldens recorded from the
Market service for the same Binance fixtures. After a Market contract changes,
regenerate the goldens and rerun the tests. Store tests always run on SQLite.
They read a database written by the Market service. When `uv` or a synced
`joseph-market-engine/.venv` is available, they also write a database for the
Market service to read. Set
`JOSEPH_TEST_POSTGRES_URL` to run them against PostgreSQL.

```sh
uv run --project joseph-market-engine python tools/market_v1_goldens.py
uv run --project joseph-market-engine python tools/market_v1_goldens.py --check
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
