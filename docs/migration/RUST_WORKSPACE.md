# Rust workspace: run the OpenTern migration slice

The Rust market service provides read-only v1 history and streaming for
Binance spot and USDⓈ-M perpetuals at 1m and 5m. It preserves price and volume
as decimal strings and shares one upstream subscription per series. The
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
| `JOSEPH_RUST_SOURCE` | `fixture` | Synthetic candles report `DEMO`. Set `binance` to read the public REST/WS candle feeds without credentials. |
| `JOSEPH_RUST_WASM_DIR` | `target/terminal-web` | Directory containing the generated browser binaries and loader. |
| `JOSEPH_RUST_SPOT_OVERVIEW` | Off | Set to `true` in `binance` mode on a loopback listener to enable the private Binance spot board. |
| `JOSEPH_NIFTY500_MEMBERS` | Unset | Absolute path to the entitled constituent CSV. Set with `JOSEPH_UPSTOX_TOKEN_FILE` in `binance` mode on loopback. |
| `JOSEPH_UPSTOX_TOKEN_FILE` | Unset | Absolute path to a file containing the current Upstox market-data access token. |

The spike accepts one candle channel per WebSocket connection. When a client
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
serve local mock Binance endpoints and check Python fixture parity, spot
pagination, upstream throttling, and backfill before native streaming resumes.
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
