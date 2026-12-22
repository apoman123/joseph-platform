# OpenTern migration baseline

As of 2026-12-22, stages 0 to 4 have most of their engineering delivered —
the parity mission's 2026-12-21/22 wave closed the last open listing,
recorded-trade, tenant-script, MCP-grant and chart-style items — stage 5 has
its Rust services, adapters and a first cutover rehearsal, and stage 6 builds,
runs and updates on Linux, macOS and Windows. Release acceptance is still open
in every stage. It needs maintainer decisions,
credentials and same-data visual comparisons that this
repository cannot supply, and it needs the cutover blockers the
[rehearsal](CUTOVER_REHEARSAL.md#gaps) found. The table below separates what is delivered and verified from what
remains, and names who or what each open item waits on.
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

## Provenance

| Path or artifact | Source and disposition |
| --- | --- |
| `crates/contracts` | Joseph version 1 common, market and stream JSON Schemas and existing response serializers. Rust implementation follows the wire fields of the selected series. |
| `crates/market-core` | Joseph candle merge and coverage behavior. Rust implementation behind a read-only market data port. The XNSE table (`calendar_data/xnse.json`) holds dates only, observed from daily sessions by `tools/generate_xnse_calendar.py`. |
| `crates/market-feeds` | Binance public spot and USDⓈ-M REST and WebSocket protocols, with the pinned OpenTern Binance provider as a behavior reference. The NIFTY adapter follows the Upstox quote and historical endpoints. The deployment supplies the authorized membership file and market-data token. [Binance Spot market data](https://developers.binance.com/en/docs/catalog/core-trading-spot-trading/api/rest-api/market) · [Upstox market quotes](https://upstox.com/developer/api-documentation/get-full-market-quote/) · [Upstox historical candles](https://upstox.com/developer/api-documentation/v3/get-historical-candle-data/) |
| Binance fixture captures | Existing Joseph captures `fixtures/venues/binance/{klines_5m,ws_kline_1m}.json` entered Joseph in `a74ee91`, before the TradeX integration. They are used in place by the parity and parser checks. |
| Browser fixture data | Synthetic values created for Joseph. Board types, return windows and keyboard behavior are based on the migration proposal and the pinned OpenTern market notes. No provider constituent lists or logos are bundled. |
| Browser implementation | New Joseph source using the proposal's overview interactions. No original OpenTern source or assets are bundled. |
| `crates/market-feeds` venue modules | Bybit v5, OKX v5, Coinbase Exchange and Kraken REST and WebSocket v2 protocols from each venue's official documentation. The pinned OpenTern `crates/data/src/{provider,bybit,okx,coinbase,kraken}.rs` (MIT) was read for venue quirks only. Instrument ID and source-label conventions match the existing Python Market service; no Python adapter logic was ported. Fixtures in `crates/market-feeds/fixtures/` are synthetic and follow the documented formats. |
| `crates/market-feeds/src/yahoo` | Yahoo Finance's public chart, spark, quote and session endpoints, with the pinned OpenTern `crates/data/src/{yahoo,overview,provider,fundamentals}.rs` (MIT) as the specification for endpoints, the cookie and crumb session, the throttle, board refresh and market-cap sizing, and `split_adjust` and `partial_adjustment` with their TRENT, CONCOR, GPIL and MOTILALOFS cases. The implementation is new Joseph source on Joseph's ports, calendars and decimal types; no OpenTern code was copied. Test fixtures are synthetic shape samples. Deviations: Yahoo is off by default and labelled delayed; Muhurat sessions, extended hours and dividend adjustment are not ported; ambiguous split evidence is reported instead of silently skipped. [Yahoo API terms](https://legal.yahoo.com/us/en/yahoo/terms/product-atos/apitnc/index.html) |
| `crates/market-feeds/data/yahoo` | Shipped constituent fallbacks written by `tools/refresh_overview_fallbacks.py`: `sp500.csv` from `datasets/s-and-p-500-companies` (Open Data Commons PDDL 1.0) with exchanges from the Nasdaq Trader symbol directory, and `nifty500.csv`, NSE Indices' NIFTY 500 list as published. See the [rights review](RIGHTS_REVIEW.md#yahoo-and-index-constituent-data). |
| `crates/indicators` | The registry IDs, names, inputs, defaults, plots, levels, fills and warmup behavior follow the pinned OpenTern `crates/series/src/builtins/*.rs` (MIT, Copyright (c) 2026 Ahaan Shah) as a specification. The math is new Joseph source written from each indicator's published definition; no upstream code was copied. Each family module records its deviations. |
| `crates/terminal-keymap` | Action set, default chords and contextual keys follow the pinned OpenTern `crates/app/src/{keys,app,editor}.rs`, `chart/draw.rs` and `dialogs/symbol.rs` (MIT) as a specification. The implementation is new Joseph source. |
| Further `crates/market-feeds` venues | Hyperliquid (including HIP-3 dexes and L2 books), Bitget, MEXC (Protobuf stream), Lighter, Deriv, Fugle, TWSE/TPEx, Alpaca and Treasury/FRED follow each provider's official documentation and the behavior of the existing Python adapters. Bybit and Binance books follow the venues' depth-stream documentation. Fixtures are synthetic or Joseph's own captures. |
| `crates/market-store`, `crates/market-engine` v1 API | Ports of Joseph's Python Market repositories, table definitions and `/v1` routers. Goldens were generated from the Python service. |
| `crates/market-mcp` | Port of Joseph's Python Market MCP tools on the `rmcp` SDK. Tool schemas are generated to match the Python server. |
| `crates/script-sdk`, `crates/script-runner`, `crates/indicators-py` | New Joseph source. Role semantics and limits follow the Python `joseph_script` base classes and worker. |
| `crates/execution-core`, `crates/execution-engine` | Ports of Joseph's Python Execution service: domain, risk, OMS, reconciliation, vault envelope, storage and API. Goldens and compatibility fixtures were generated from the Python service. |
| `crates/execution-venues` | Ports of Joseph's Python venue adapters for Binance, Bitget, MEXC, Hyperliquid and Lighter, with request goldens from `tools/execution_venue_goldens.py`. The Lighter signer (`lighter_signer.rs`, `lighter_crypto.rs`) translates the Apache-2.0 Go sources of `elliottech/lighter-go` and `elliottech/poseidon_crypto`; those two files keep the upstream copyright lines, the crate declares `MIT AND Apache-2.0`, and `NOTICE` and `licenses/Apache-2.0-lighter.txt` carry the notice. |
| `crates/execution-brokers` | Ports of Joseph's Python IBKR, SinoPac and Cathay adapters: IBKR over the native TWS text protocol, SinoPac through the Python Shioaji sidecar over JSON lines, Cathay refusing like Python. Goldens come from `tools/execution_broker_goldens.py`. |
| `tools/rehearsal` | New Joseph source. The datasets it builds come from keyless public venue data and pseudonymous tenants and stay outside the repository; only metric files are committed in `tools/rehearsal/baseline/`. |
| `crates/drawing-core`, `crates/terminal-app` | New Joseph source. Drawing IDs and saved formats follow the Terminal's drawing tools ([mapping](DRAWINGS.md)); the shell's layout and interactions follow the proposal and the pinned OpenTern app as a specification, with no upstream code or assets. |
| Former TradeX-derived files | The [rights review](RIGHTS_REVIEW.md) classifies the 170 surviving paths of the integration commit. The snapshot, credit and notices were removed and the two attributed adapters were rewritten clean-room. |

The workspace is MIT licensed since the maintainer approved the
[rights review](RIGHTS_REVIEW.md) on 2026-12-05. Releases up to the last AGPL
tag keep AGPL-3.0-only.
This table records provenance for the prototype.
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
| 0. Baseline and source review | Engineering done; approval open | Pinned revisions and a reproducible file-level source inventory. The [rights review](RIGHTS_REVIEW.md) covers the 170 surviving paths of the TradeX integration with git blame and verbatim-match evidence; the two attributed adapters were rewritten clean-room and the TradeX credit and notices were removed by maintainer decision on 2026-12-05. The [drawing migration table](DRAWINGS.md) maps all 123 saved tool IDs. The maintainer approved the MIT rights chain on 2026-12-05. Production-like datasets (6,195 instruments, 3.35M bars, 12 pseudonymous tenants, 26 workspace exports, thousands of intents, orders and audit events on SQLite and PostgreSQL) are built by `tools/rehearsal/seed.py`; first performance baselines and proposed tolerances are in `tools/rehearsal/` ([rehearsal](CUTOVER_REHEARSAL.md)). Open: baselines on dedicated hardware (the first ones were measured on a shared machine). |
| 1. First Rust vertical slice | Engineering done; acceptance open | The existing Market relays Rust candles; the Terminal uses the Rust/Wasm treemap; three overview boards are tenant-entitled. A live smoke test on 2026-12-04 read REST history and native WebSocket updates for Binance, Bybit and OKX spot and perpetuals, Kraken spot, and Coinbase spot by polling, and found and fixed stale snapshot bars entering the stream. A production-like cutover and rollback of the Rust Market ran on SQLite and PostgreSQL on 2026-12-06 ([rehearsal](CUTOVER_REHEARSAL.md)). Open: live NIFTY and S&P 500 entitlement evidence (credentials) and same-data visual parity against OpenTern. |
| 2. TradeX replacement and initial feeds | Engineering largely done | The Rust router serves Binance, Bybit, OKX, Coinbase, Kraken, Hyperliquid (including HIP-3 perpetuals as `hyperliquid:perp:{dex}/{COIN}`), Bitget, MEXC (Protobuf stream), Lighter and Deriv, plus Fugle, TWSE/TPEx, Alpaca and Treasury/FRED on exchange calendars with the K-line continuity rules (corporate-action basis, epochs, closing prints, calendar-bounded repair, closed-market spans). Live L2 books serve every listed crypto venue but Deriv in both Market services (`74573e78`, `b29fc057`; the Rust market stream also carries an `orderbook` channel, Rust only). The TradeX snapshot, credit and notices are gone and its two attributed adapters were rewritten clean-room. `drawing-core` imports every saved drawing and writes unedited ones back byte for byte. Yahoo is delivered as an opt-in, keyless and delayed source (`JOSEPH_YAHOO_ENABLED`, off by default, personal use only): US and NSE stock history on XNYS and the new XNSE calendar at every v1 timeframe within Yahoo's depth, batch quotes with the cookie and crumb session, a shared throttle with backoff, the S&P 500 and NIFTY 500 boards from the public lists with shipped fallbacks, and the split checks with the TRENT, CONCOR, GPIL and MOTILALOFS year-start seams; credentialed sources win and the new `DELAYED` feed state and `nse` venue entered the contracts. Chart styles beyond candles and Heikin-Ashi landed 2026-12-22: the six variant styles (hollow candles, line with markers, step line, baseline, columns, high-low, `ed2d3170`), the three real transforms (Kagi, Line Break, Point & Figure, `ae2d9646`) and their settings surface (`20a4a0f4`) — the chart menu now covers all fifteen styles the proposal lists. Open: OANDA, Upstox history, IBKR and the second and third market batches; Muhurat sessions and a Market-service chart path for Yahoo; live smoke for the other credentialed sources (Alpaca and Fugle passed on 2026-12-06: 69,007 of 69,007 bars identical between the Python and Rust Market services on PostgreSQL, see [the smoke](RUST_WORKSPACE.md#credentialed-live-smoke-2026-12-06)); wiring the Rust `drawing-core` crate into the product Terminal's renderer (the product Terminal renders through its own TypeScript drawing package that mirrors the crate's rules; the crate is wired into the experimental [Rust shell](RUST_TERMINAL.md) — `ead481c0` only regenerated the reference list for the pinned lightweight-charts-drawing 0.12.1); MIT release approval (the workspace is MIT-licensed, but no release has been cut against the [release criteria](OPENTERN_RUST_MIGRATION_PROPOSAL.md#mit-發布條件)). |
| 3. Rust Market and terminal workflows | Started, substantial | The Terminal takes its shortcuts from the Rust keymap and has a keyboard-settings dialog; 21 actions await their features. `market-store` persists candles, coverage, the catalog and the alert outbox in SQLite or PostgreSQL on Python-compatible tables, and the Rust service serves `/v1/instruments`, `/v1/candles`, `/v1/market/snapshot`, `/v1/market/orderbook` and a resumable multi-channel stream, validated against the JSON Schemas and Python goldens. It also runs a DEMO venue (`JOSEPH_RUST_SOURCE=mock`), `/v1/venues`, `/metrics`, `/health` and the scripts API (catalog, run, batch run, strategy activations, signals and scans, with Python scripts in a worker pool), and passes the 69 cross-service system tests. Since the rehearsal it also ports alert jobs (`/v1/script-alerts`), subscriptions and every notification channel (webhook, Telegram, LINE, e-mail, WhatsApp, Web Push) with a two-way delivery handover; tenant scripts, the Docker runner, Wasm catalog scripts and the NDJSON batch stream; batch patches and the result cache; timeframes folded from shorter bars, seconds bars, a bounded memory of recent windows, catalog refresh and the settle delay of polled venues; order books for nine venues and snapshots with bid and ask, in both Market services. Rust Market on PostgreSQL meets every proposed tolerance ([rehearsal](CUTOVER_REHEARSAL.md#tolerances)). A first Leptos/Wasm Terminal shell renders charts, indicators, drawings, the keymap and the overview, and passes its browser tests in Chromium, Firefox and WebKit ([status](RUST_TERMINAL.md)). Landed since the rehearsal: seconds bars for Bitget, MEXC and Lighter (adapters `e7278f8d`, wiring `5c82f5c1`, adapter test gaps `9a18d194`) with the recorded-trade archive, day files and true deltas (`53e69981` and the slice log in [RUST_PARITY_MISSION.md](RUST_PARITY_MISSION.md)); Rust catalogs for Bitget, Deriv, MEXC and Lighter (`551c6ef2`, goldens `85e5751d` replayed by `ceffa694`); `feed_health` (`22feabdf` + `c49b22eb`); the TWSE/TPEx parsers and Nasdaq-Trader directory listings, the treasury listings and their live wiring behind the Python's gates (`c19a45cd`, `44f316bd`, `81791370`); the venue-capabilities fixture completed to all sixteen venues, so `/v1/venues` lists the exchange and rate venues too (`a36d1d42`); and the MIS recorder with its shutdown flush and the TWSE/TPEx recorded minutes served from the sparse store (`1b692af1`, `24f1f10f`, `9aca6aad`, `29969ea9`, `81791370`). Open: a Deriv order book; snapshot ticker fields, screening, research, replay and the remaining OpenTern panels in the Rust shell; multi-chart layouts and saved workspaces; visual parity; removing Node from production delivery. |
| 4. Rust script engine, SDKs, and MCP | Engineering largely done | `joseph-indicators` implements the 102 baseline IDs plus the cross-symbol `correlation`; 49 series match TA-Lib within 1e-9, with documented exclusions, and the 2026-12-22 wave re-checks every parity case in-process against the `ta-lib` crate itself (PR #45, `ab46d1f1`). Python scripts call the same Rust built-ins through `joseph_indicators`, and an optional catalog exposes them as `builtin:rust-<id>`. `script-sdk` and `script-runner` run Rust Indicator, Alert, Strategy and Filter scripts in Wasmtime with CPU, time, memory and output limits, and each role matches its Python twin on the same bars — the `indicator-correlation` guest is the deliberate exception: it proves the peer-symbol request path end to end (`477712ba`), and the Python `ta` binding is single-series, so it has no catalog twin ([guide](../scripting/RUST_SCRIPTS.md)). `market-mcp` serves the 117 Python MCP tools (91 market + 26 execution, `market_get_fundamentals` having joined with the fundamentals board, `9b01240d`) with identical schemas over stdio and Streamable HTTP ([status](RUST_MCP.md)). The 2026-12-21/22 wave closed every open item: tenant `/v1/scripts` versions accept Rust source, validated by compiling it in the offline single-use build sandbox behind the `JOSEPH_SCRIPT_RUST_*` switches (`35c9e6ed`) — the sandbox guest builds run `--locked --offline` against a shipped deterministic lockfile template with a staleness guard (`512bc566`, `2a67d731`), which also root-caused the yanked-serde pin class (`856905ab`, `67651769`); the editor grows a Rust language branch and the engine reports the sandbox as `rust_enabled` beside the Docker runtime (`dfc11ee4`); the standalone MCP HTTP transport verifies audience-bound, revocable connection grants exactly like Python (`cd9e9650`); and the runner image ships both wheels (`262adb03`). Activation migration needed no work: a script's language cannot change ("create a new script" is the platform's answer, `scripts/tenant.rs`), versions are immutable and hash-pinned, and Rust versions resolve through the same language-branched Wasm run path. The `dfc11ee4` commit documents the seams around Rust scripts (the Strategy Lab's run gating and the `.rs` import path). |
| 5. Rust Execution and cutover | Started, substantial | `execution-core` ports the domain, risk gateway, OMS, kill switch, LIVE gate, reconciliation and PAPER venue without I/O. The `execution-engine` service wraps it with SQLx storage on the Python tables (append-only audit triggers included), the Python vault envelope byte for byte, all 29 OpenAPI operations and the user stream, and the simulator, outbox, reconciliation and kill-switch loops. PAPER and SHADOW run end to end; LIVE always refuses before any order leaves the process. Python and Rust read each other's databases and vault envelopes, a 75-step API scenario matches the Python goldens, and a Python-written database resumes a pending submission without a second order ([status](RUST_EXECUTION.md)). The `system-tests` crate ports the cross-service system cases ([status](../../crates/system-tests/README.md)). `joseph-execution-venues` ports the Binance, Bitget, MEXC, Hyperliquid and Lighter adapters with their private streams, and `joseph-execution-brokers` ports IBKR, SinoPac (through the Python sidecar) and Cathay, all behind Python's LIVE gates. Rust Execution reads live prices through `JOSEPH_MARKET_GATEWAY=http`, both engines hold a cross-process single-writer lock and guard the PostgreSQL audit table, and the database tests run against PostgreSQL in CI. The system tests pass for every Python/Rust Market and Execution mix on SQLite and PostgreSQL (68 cases in CI run [47636197954](https://github.com/apoman123/joseph-platform/actions/runs/47636197954); 69 with `crash_recovery_system` on PostgreSQL on 2026-12-06). The [rehearsal](CUTOVER_REHEARSAL.md) moved production-like data Python → Rust → Python on both databases without a difference, with crash drills both ways, and fixed two Rust parity bugs. The rehearsal's cutover blockers are fixed: PAPER and SHADOW state is durable in both services (`simulator_settlements`, `simulator_orders`) and is restored at start, so a SIGKILL of both services mid-burst loses no position, resting order or cash (`crash_recovery_system`, and a rehearsal rerun with 0 position mismatches and 0 refusals); both Market services serve order books for nine venues; `make compose-up-rust` runs Rust Market and Rust Execution (with the SinoPac sidecar) on PostgreSQL, the default database of every Compose stack, with `tools/sqlite_to_postgres.py` to move existing data; Rust Execution on SQLite meets the CPU tolerance. Open: paper-account broker runs (no broker credentials were provided). |
| 6. Desktop acceptance | Engineering largely done; signing open | `terminal-desktop` is a Tauri 2.13 shell around the Terminal with a tray, single instance, `joseph://` links, native workspace dialogs, OS-keychain tokens, signed and digest-checked updates with a supervised trial and rollback, a LAN handoff protected by a six-digit code, and an opt-in agent surface: the one-shot bridge plus the 2026-12-22 chat stack — Tier-1 status and Tier-2 conversation panels in the Terminal, a session runtime hosting Claude Code, Codex and Hermes (profile-selectable), and the Hermes ACP approval transport with fail-closed cards ([status](DESKTOP.md)) — all starting the CLI with an allowlisted environment: proxies, config dirs and env sign-ins pass, `JOSEPH_*`/`HERMES_*` never do (`1ce55797`, `27341b42`). The desktop workflow builds the `.dmg`/`.app` (ad hoc signed), `.msi`, `.deb` and AppImage on GitHub-hosted `macos-15`, `windows-latest` and `ubuntu-22.04` runners with build provenance attestations; on each, the keychain test, a smoke test of the built app and an install, update and rollback of a 0.1.0 package to 0.2.0 from a signed local feed pass ([evidence](DESKTOP.md#verified-on-macos-and-windows)). The Terminal uses the desktop commands through `__JOSEPH_DESKTOP__`, and a publish job releases `desktop-v<version>` and a rolling `desktop-feed`. Releases are not OS code signed, by maintainer decision on 2026-12-06: macOS builds stay ad hoc signed and Windows MSIs unsigned, with the install steps in [DESKTOP.md](DESKTOP.md#signing). Open: the offline update key and its repository secret (maintainer action, needed for a hosted feed), the first update after a manual Windows install, visual and keyboard parity, and the chat stack's recorded seams (persisted history, attachments, usage meters; C4 targeted ops deferred pending trading-domain input). |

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

## Verification on 2026-12-12

The overnight merge round brought the four WIP branches (chart-settings,
sdk-strategies, drawing-editing and chart-alerts) into `main` in order,
each merged with a fresh `main` and re-verified before the next began.
The table records the merged `main` at `7bbdaee`. The round also raised
the batch-studies timing bound to three seconds (`003e4ca`) and recorded
the orjson advisory ignores (`5b8a64a`).

| Check | Result |
| --- | --- |
| Rust | `cargo fmt`, and `cargo clippy --workspace --all-targets -D warnings` on 1.94.1 and stable, clean. The workspace suite on 1.94.1 passes 1,930 tests, 0 failed, 85 ignored across 172 targets. |
| Python | The Market and Execution suites pass (exit 0). The OpenAPI, contract, golden and MCP catalog checks are current, with 92 MCP tools. |
| Cross-service | 77 of 77 system tests for each Market × Execution mix (rust/rust, python/python, rust/python, python/rust) on PostgreSQL. |
| Terminal | `pnpm typecheck`, `pnpm lint` with `--max-warnings=0`, `pnpm arch:check` and `pnpm format:check` are clean. The Playwright e2e passes 104 tests. The Vitest suite passes 1,640 tests: 1,634 under the parallel load and the 6 timing-sensitive ones on an isolated rerun. |
| Leaks | gitleaks reports no leaks in the history. |

## Verification on 2026-12-07

| Check | Result |
| --- | --- |
| Rust | `cargo fmt`, and `cargo clippy --workspace --all-targets -D warnings` on 1.94.1 and stable, clean. Workspace suite with `JOSEPH_REQUIRE_PYTHON_COMPAT=1` on PostgreSQL 17: 1,340 passed, 0 failed. |
| Python | Market 2,261 passed; Execution 1,037 passed. The OpenAPI, contract and golden checks are current. |
| Cross-service | 69 of 69 system tests, including the SIGKILL drill `crash_recovery_system`, for each Market × Execution mix (rust/rust, python/python, rust/python, python/rust) on PostgreSQL. |
| Credentialed smoke | Alpaca (IEX) and Fugle on PostgreSQL, 126 windows (9 series × the 14 v1 timeframes): Python and Rust return 69,007 of 69,007 bars identical, with the same gaps, completeness and price basis; the vault check opens each service's envelope in the other ([details](RUST_WORKSPACE.md#credentialed-live-smoke-2026-12-06)). It found and fixed four bugs, one of them (a capped Fugle fetch serving a partial period as final) in both services. |
| Leaks | gitleaks reports no leaks in the history. |

## Verification on 2026-12-06

| Check | Result |
| --- | --- |
| Toolchain and advisories | The workspace MSRV is Rust 1.94 (1.94.1 in CI); the script SDK and indicators keep 1.88 for the pinned script guests. sqlx 0.9 replaced 0.8, which drops `rsa` (GHSA-c38w-74pg-36hr, reached through `sqlx-mysql`), and Tauri 2.13 brought gtk-rs 0.22 in place of `glib` 0.18 (GHSA-wrw7-89jp-8q8g); GitHub reports no open Dependabot alerts. |
| Rust | `cargo fmt`, and `cargo clippy --workspace --all-targets -D warnings` on 1.94.1 and stable, clean. The workspace suite passed with `JOSEPH_TEST_POSTGRES_URL` set, so the Market and Execution storage tests ran on PostgreSQL 17 as well as SQLite. |
| Cross-service | 68 of 68 system tests for each of the 8 Market × Execution × database mixes, locally and in CI run [47636197954](https://github.com/apoman123/joseph-platform/actions/runs/47636197954). |
| Desktop | Desktop workflow run [47620447284](https://github.com/apoman123/joseph-platform/actions/runs/47620447284) on macOS, Windows and Linux ([details](DESKTOP.md#verified-on-macos-and-windows)). |
| Cutover rehearsal | Market and Execution, Python → Rust → Python on SQLite and PostgreSQL, on production-like data ([report](CUTOVER_REHEARSAL.md)). Rust Execution on PostgreSQL meets every proposed tolerance (intent-to-ack p95 32 ms against Python's 61 ms); Rust Market on SQLite is three times slower than Python on warm reads, and Rust Execution on SQLite uses more CPU. |

## Verification on 2026-12-04

Results from the merged workspace at the end of the stages 2 to 4 work.
All runs were local; no live venue was contacted by a test.

| Check | Result |
| --- | --- |
| Rust format and lint | `cargo fmt --all -- --check` clean. `cargo clippy --locked --workspace --all-targets -- -D warnings` clean on 1.88.0 (CI), 1.96.0 and 1.99.1. |
| Rust tests | 239 passed. They include per-venue parser tests, mock-venue history paging for the four new venues, reconnect backfill for Bybit and OKX, Coinbase polling, the unchanged perpetual 5m golden response, 146 indicator unit tests, the three registry acceptance tests and 36 keymap tests. |
| Python relay and Market | The Rust relay parity test, the Market architecture tests (GPY rules and import layering), the API integration suite and the market-data and platform unit suites passed. |
| Terminal | `pnpm typecheck`, `pnpm lint`, `pnpm arch:check` (443 modules, no violations), `pnpm format:check` and 1,120 Vitest tests passed. Playwright browsers were not run. |

## Yahoo verification on 2026-12-05

The opt-in Yahoo source (`JOSEPH_YAHOO_ENABLED`, off by default). Tests use
synthetic replies of Yahoo's shapes on a local mock and never reach the
network; the live smoke was run by hand against Yahoo's public endpoints.

| Check | Result |
| --- | --- |
| Rust | `cargo fmt --all -- --check` clean; `cargo clippy --locked --workspace --all-targets -- -D warnings` clean on stable and 1.88.0. The workspace suite passed, including 25 Yahoo tests: chart, spark and quote parsers, the cookie and crumb renewal, 429 pause and host fallback, depth limits, session-grid aggregation, the split and year-start seam cases (TRENT, CONCOR, GPIL, MOTILALOFS shapes, bad prints, real crashes), board assembly with shipped fallbacks, default-off and credentialed-first choice. |
| Python Market | Ruff, pydoclint and mypy clean; unit, API and architecture suites passed, including the S&P 500 and NIFTY 500 board adapters, Alpaca beating Yahoo, the licensed file keeping membership and entitlement, the NIFTY tenant check and the default-off switch. |
| Terminal | `pnpm typecheck`, `pnpm lint`, `pnpm format:check` and the affected Vitest files passed. |
| Live smoke | The Rust service with Yahoo on served delayed (`DELAYED`, `yahoo.rest.delayed`) US and NSE candles at 1m to 1w; SPY daily matched Yahoo. The S&P 500 board priced 503 members and the NIFTY 500 board 495 with market caps; through the Python Market both boards rendered, the NIFTY board refused the unentitled tenant. TRENT, CONCOR, GPIL and MOTILALOFS daily history shows no year-start gap where Yahoo's raw bars drop by 1.5, 1.25, 5 and 4, and TRENT's board YTD is measured from the corrected base. |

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
