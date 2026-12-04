# OpenTern migration baseline

As of 2026-12-04, stages 0 and 1 are partially complete and stages 2 to 4
have started. The Rust service serves candles for Binance, Bybit, OKX,
Coinbase and Kraken through one venue router, and the existing Market and Terminal can opt into the candle transport and
Wasm treemap. The Rust indicator crate implements all 102 baseline
built-ins, the keymap crate implements the 73 configurable actions, and the
vendored TradeX snapshot is retired. Both release milestones remain pending.
[Migration proposal](OPENTERN_RUST_MIGRATION_PROPOSAL.md)

## Revisions and source review

| Source | Revision | Evidence |
| --- | --- | --- |
| Joseph proposal baseline | `8c0becbd7282c9d59188c0b035e31a3f6a23002c` | Proposal |
| Joseph implementation baseline | `528c9ca2944ad93af50dccd249ec689f00fc328c` | Code Review Graph MCP and checked-in v1 schemas |
| TradeX snapshot | `f8532c31af5060ee4dbafcce11fef0ea8f984aeb` | `UPSTREAM.json` at `528c9ca:joseph-terminal/third_party/tradex/`. The snapshot left the tree on 2026-12-04; its notices are in `joseph-terminal/licenses/tradex/`. |
| TradeX integration | `f446765` | Diff against its parent. The commit added 169 files and modified 114. |
| OpenTern v0.3.15 | `12741375f6ca9f59fde9e1cfdec3ac49f13a300d` | Provider, Binance and overview source, market notes, root MIT license and third-party license file |

### File-level source inventory

Generate the source review CSV from the immutable baseline with a Git release
that supports `git check-attr --source` and Python 3.9 or newer.

```sh
python3 tools/source_inventory.py \
  --ref 528c9ca2944ad93af50dccd249ec689f00fc328c > source-inventory.csv
```

The baseline contains 1,342 paths. It records each path's Git object before,
at and after TradeX integration, its most recent change, and its SPDX notice
when present. Of the 105 TradeX manifest files, 104 match the committed bytes.
`start.bat` matches after the checkout's declared CRLF conversion. A further
168 paths first appeared in the integration commit and are still present at
this baseline, including the vendored files. Review the diff, authorship and
upstream notices before making rights or replacement decisions from the CSV.
[Source inventory tool](../../tools/source_inventory.py)

## First slice provenance

| Path or artifact | Source and disposition |
| --- | --- |
| `crates/contracts` | Joseph version 1 common, market and stream JSON Schemas and existing response serializers. Rust implementation follows the wire fields of the selected series. |
| `crates/market-core` | Joseph candle merge and coverage behavior. Rust implementation behind a read-only market data port. |
| `crates/market-feeds` | Binance public spot and USDⓈ-M REST and WebSocket protocols, with the pinned OpenTern Binance provider as a behavior reference. The NIFTY adapter follows the Upstox quote and historical endpoints. The deployment supplies the authorized membership file and market-data token. [Binance Spot market data](https://developers.binance.com/en/docs/catalog/core-trading-spot-trading/api/rest-api/market) · [Upstox market quotes](https://upstox.com/developer/api-documentation/get-full-market-quote/) · [Upstox historical candles](https://upstox.com/developer/api-documentation/v3/get-historical-candle-data/) |
| Binance fixture captures | Existing Joseph captures `fixtures/venues/binance/{klines_5m,ws_kline_1m}.json` entered Joseph in `a74ee91`, before the TradeX integration. They are used in place by the parity and parser checks. |
| Browser fixture data | Synthetic values created for Joseph. Board types, return windows and keyboard behavior are based on the migration proposal and the pinned OpenTern market notes. No provider constituent lists or logos are bundled. |
| Browser implementation | New Joseph source using the proposal's overview interactions. No original OpenTern source or assets are bundled. |
| `crates/market-feeds` venue modules | Bybit v5, OKX v5, Coinbase Exchange and Kraken REST and WebSocket v2 protocols from each venue's official documentation. The pinned OpenTern `crates/data/src/{provider,bybit,okx,coinbase,kraken}.rs` (MIT) was read for venue quirks only. Instrument ID and source-label conventions match the existing Python Market service; no Python adapter logic was ported. Fixtures in `crates/market-feeds/fixtures/` are synthetic and follow the documented formats. |
| `crates/indicators` | The registry IDs, names, inputs, defaults, plots, levels, fills and warmup behavior follow the pinned OpenTern `crates/series/src/builtins/*.rs` (MIT, Copyright (c) 2026 Ahaan Shah) as a specification. The math is new Joseph source written from each indicator's published definition; no upstream code was copied. Each family module records its deviations. |
| `crates/terminal-keymap` | Action set, default chords and contextual keys follow the pinned OpenTern `crates/app/src/{keys,app,editor}.rs`, `chart/draw.rs` and `dialogs/symbol.rs` (MIT) as a specification. The implementation is new Joseph source. |
| Existing TradeX-derived files | The introduction diff touches public feed adapters, test fixtures, drawing bridges, terminal shell, script surfaces, contracts and distribution. These areas remain candidates for file-level rights review before replacement or relicensing. |

The integrated workspace and prototype use the repository's current
AGPL-3.0-only license. This table records provenance for the prototype.
Repository-wide rights clearance and production data entitlements require
separate evidence.

## Existing behavior to preserve

At this baseline, the Terminal and Execution Engine packages declare version
`0.5.0`, and Market Engine declares `0.6.0`. In this document, v1 means the
REST and WebSocket data contracts used by clients. The migration uses those
contracts at the service boundary, including canonical instrument IDs, UTC
millisecond timestamps, decimal strings, source labels and candle finality.

| Surface | Baseline evidence |
| --- | --- |
| Market REST and WebSocket | `packages/contracts/schemas/{market,stream}.schema.json`, Market OpenAPI, `api/routers/{market,stream}.py`, `tests/integration/api` |
| Identity and venue coverage | Market `market_data/app/ports.py`, `adapters/factory.py`, `docs/MARKET_DATA_SCOPE.md`, provider fixtures and network tests |
| Candle continuity | `test_fugle.py`, `test_price_adjustments.py`, `test_alpaca_closing_prints.py`, `test_history_latency.py`, `test_coverage.py`, `test_ws_recovery.py`, Terminal `chart-recovery.spec.ts` |
| Market and Execution storage | Service repository and SQLite schema modules, Execution migration, reconciliation and audit tests |
| Workspace and drawings | Workspace JSON Schema, `terminal-shell/src/persistence.ts`, `drawing-tools/src/reference` and workspace persistence and drawing tests |
| Scripts and MCP | Python scripts JSON Schema, Python role fixtures and worker tests, Market MCP tool contracts and connection tests |
| Deployment and brokers | `deploy/docker-compose.yml`, `docs/BROKERS.md`, independent Market and Execution composition roots and `system-tests` |

## Acceptance by stage

| Stage | Status | Delivered evidence and outstanding acceptance |
| --- | --- | --- |
| 0. Baseline and source review | Partial | Pinned revisions, a reproducible file-level source inventory and one Python-derived candle baseline are recorded. File-level rights decisions, product and test inventory, anonymized database and workspace migration fixtures, drawing editability mapping, broker and script compatibility inventory, and performance measurements and tolerances are open. |
| 1. First Rust vertical slice | Partial | The existing Market v1 API relays BTCUSDT perpetual candles through the optional Rust helper. Terminal exposes the market overview and Rust/Wasm treemap. Production data entitlements, chart navigation for the new boards, upstream same-data visual parity, and the production-like cutover rehearsal are open. See the [first-slice acceptance](#first-slice-acceptance). |
| 2. TradeX replacement and initial feeds | Started | Contracts accept any canonical `{venue}:{market_type}:{venue_market_id}` ID and validated `{venue}.rest`/`{venue}.ws` source labels while keeping the v1 wire bytes. A `MarketRouter` dispatches by venue and market type and declares per-provider timeframes, page sizes and native or polled updates. Bybit spot and USDT linear perpetuals and OKX spot and USDT swaps stream over WebSocket; Coinbase spot polls REST and reports `POLL`; Kraken spot reads REST history (newest 720 bars) and the v2 `ohlc` channel. Rust `chart-core` supplies candlestick and Heikin-Ashi geometry to the standalone Wasm renderer. The vendored TradeX snapshot, its image copy, upstream check and lint, CodeQL and attribute exceptions are removed; the notices that remaining derived files need are kept in `joseph-terminal/licenses/tradex/`. Pine Script code is already absent; only historical docs mention it. Open: Hyperliquid and live L2, the retained Joseph venues (MEXC, Bitget, Lighter, Deriv, Taiwan equities, rates), live venue smoke records for the new feeds, chart styles, drawings and workspace migration, replacement or rights review of the TradeX-derived adapters (`public_sources.py`, `deriv.py`), drawing bridge and shell files listed in [the TradeX record](../TRADEX_INTEGRATION.md), Python role parity and MIT approval. |
| 3. Rust Market and terminal workflows | Started | `joseph-terminal-keymap` defines the 73 configurable actions with stable IDs and the upstream default chords, chord parsing and platform display, user overrides that survive unknown future actions, conflict reports, 14 focus contexts with their contextual keys, and browser-reserved chord flags. Open: wiring the keymap into the Terminal, Market storage, API and production workflows, heatmaps, workspaces, screening, research, alerts, new entitled markets, tenant and replay flows, keyboard system tests, and removing Node from production delivery. |
| 4. Rust script engine, SDKs, and MCP | Started | The Rust candles client and CLI handle authenticated batching, backward pagination, basis changes and JSON/CSV export. `joseph-indicators` implements all 102 baseline IDs as streaming studies with checkpoints for provisional bars. Registry tests pin the exact ID set, check every spec and require streamed output to equal batch output for every built-in. Each built-in has hand-computed golden values. Open: Correlation Coefficient (needs a second symbol), numeric parity against an independent reference export, chart and visual acceptance, the four script roles in both runtimes, activation migration and MCP compatibility. [Client usage](RUST_WORKSPACE.md#read-candle-history-from-rust) |
| 5. Rust Execution and cutover | Pending | Migrate risk, OMS, vault, audit, brokers and private feeds. Validate shadow and paper workflows, broker compatibility, cutover and rollback. Run the production topology from the Rust system harness. |
| 6. Desktop acceptance | Pending | Package and verify Linux, macOS and Windows, including keychain, local agent, background workflows, handoff, install, upgrade, rollback, and visual and keyboard parity. |

The MIT release requires file-level rights evidence, replacement of TradeX
and affected release contents, notices and SBOM checks, and maintainer
approval of the rights chain. The Rust platform release requires the
service and data migrations, dual-runtime acceptance, system and
performance checks, and a cutover and rollback rehearsal.
[MIT release criteria](OPENTERN_RUST_MIGRATION_PROPOSAL.md#mit-發布條件)

## First-slice acceptance

| Requirement | Evidence and remaining work |
| --- | --- |
| Cargo workspace, contract types, Market port and composition root | Cargo metadata checks selected direct dependency boundaries. The local Compose rehearsal verified Terminal, Market and Execution health and verified that the Rust helper is accessible from Market over shared loopback. Final Rust service dependency and cutover checks remain open. [Workspace](../../Cargo.toml) · [Composition root](../../crates/market-engine/src/main.rs) · [CI job](../../.github/workflows/rust-migration.yml) |
| Binance history, updates, and reconnect | The Rust transport validates product families and native symbols and reads spot and USDⓈ-M candle data at 1m and 5m. Active clients share a single upstream task per series. The mock recovers three missed spot 1m bars before resuming streaming. Each client socket supports one candle channel and takes a fresh snapshot after sequence loss. [Market core](../../crates/market-core/src/lib.rs) · [Mock tests](../../crates/market-engine/tests/binance_slice.rs) |
| Contract parity | The Rust `/v1/candles` response matches the existing Python serializer on the perpetual 5m fixture. The authenticated legacy Market endpoint matches the same fixture through the Rust adapter and rejects synthetic candles from the helper. Additional sources, more fixtures and WebSocket parity remain open. [Golden response](../../crates/market-engine/fixtures/perpetual-5m-v1.json) · [Market tests](../../joseph-market-engine/tests/integration/api/test_rust_binance.py) |
| Rust chart and three-market overview | The standalone fixture page uses Rust/Wasm for candles and treemap geometry. The real Terminal uses Rust/Wasm treemap geometry through an opt-in build flag. Market serves the existing S&P 500 board and the new tenant-entitled Binance and NIFTY 500 datasets. Live NIFTY and S&P 500 entitlement evidence, shared chart and watchlist prices, and same-data visual parity against Opentern remain open. [Terminal browser tests](../../joseph-terminal/apps/web/e2e/heatmap.spec.ts) · [Market tests](../../joseph-market-engine/tests/integration/api/test_heatmap_api.py) |
| Docker system test and exit path | The isolated Compose rehearsal verified healthy services, Terminal's Wasm assets and live candles through the Rust helper. Stopping the helper and recreating Market from the base Compose file restored the native Python feed. Builds of both Terminal profiles verified that only the enabled profile packages the generated Wasm. The full production cutover and rollback rehearsal remains open. [Run and verify](RUST_WORKSPACE.md) |

## Verification on 2026-12-04

Results from the merged workspace at the end of the stages 2 to 4 work.
All runs were local; no live venue was contacted by a test.

| Check | Result |
| --- | --- |
| Rust format and lint | `cargo fmt --all -- --check` clean. `cargo clippy --locked --workspace --all-targets -- -D warnings` clean on 1.88.0 (CI), 1.96.0 and 1.99.1. |
| Rust tests | 239 passed. They include per-venue parser tests, mock-venue history paging for the four new venues, reconnect backfill for Bybit and OKX, Coinbase polling, the unchanged perpetual 5m golden response, 146 indicator unit tests, the three registry acceptance tests and 36 keymap tests. |
| Python relay and Market | The Rust relay parity test, the Market architecture tests (GPY rules and import layering), the API integration suite and the market-data and platform unit suites passed. |
| Terminal | `pnpm typecheck`, `pnpm lint`, `pnpm arch:check` (443 modules, no violations), `pnpm format:check` and 1,120 Vitest tests passed. Playwright browsers were not run. |

## First slice verification

| Check | Result |
| --- | --- |
| Rust unit and integration suites | 19 tests passed. Candle tests cover shared subscriptions, history pagination, throttling, backfill, decimal fidelity and the perpetual 5m golden fixture. Overview tests cover ranking and return cutoffs, NSE special sessions, and authenticated mock Upstox quote and history requests. Chart tests cover Heikin-Ashi and retained gaps. The Rust CLI also emitted exact-decimal JSON and CSV from the authenticated Python Market API. |
| Local Binance mock | Verified spot pagination, HTTP 429 mapping, and a native stream that resumes only after REST fills the three closed bars missed during a disconnect. |
| Standalone browser | Two tests passed each in Chromium, Firefox and WebKit. They cover market and period selection, tile hover and focus, sector zoom, Escape, Alt+M, opening charts, selecting Heikin-Ashi and spot/perpetual backfill. Chromium also exercised the earlier container build. |
| Terminal and Market integration | Three heatmap tests passed each in Chromium, Firefox and WebKit against the production Terminal build with Wasm enabled. Seven Market API tests passed for heatmap contracts, tenant isolation, NIFTY sizing fallback and the Rust relay. |
| Market regression | 704 unit and API integration tests passed across venue adapters, heatmaps, candle continuity and the shared Market contracts. |
| Three-service DEMO regressions | 12 Chromium tests passed across Terminal and both backends in separate local processes. They cover adjusted-history reload, history retry, timeframe and feed-mode switches, study streaming, Python strategy activation and paper orders. |
| Existing Python candle regressions | 111 passed across Fugle, price adjustments, Alpaca closing prints, history latency, coverage and WebSocket recovery. These results establish legacy behavior. Rust company-action parity remains pending. |
| Public Binance smoke | Verified REST history for BTCUSDT and ETHUSDT spot and USDⓈ-M perpetual, and a native 1m WebSocket update for both BTCUSDT products. Closed BTCUSDT perpetual 1m and 5m bars matched between Rust and the authenticated Market endpoint after excluding request and receipt timestamps. The live board showed 150 priced spot pairs, including Unicode symbols, for the authorized tenant and returned HTTP 403 for the other tenant. |

The results above are from local verification. The Rust migration CI job
defines Chromium, Firefox and WebKit runs on separate fixture servers. The
same-data desktop comparison, load measurements and release acceptance remain
open.
