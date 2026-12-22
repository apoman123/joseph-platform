# Rust parity mission — working state

**Working state document** (updated 2026-12-22 after the final slice landed:
the mission is complete). It records where the
gap-closing mission stands: what is committed and verified, the slice log with
its commit evidence, and the environment disciplines that kept the run stable.
The authoritative gap list stays in
[RUST_WORKSPACE.md](RUST_WORKSPACE.md#full-rust-stack-in-compose); the
2026-12-21 pause record is kept below as history.

## Mission status — complete

Every documented Rust-vs-Python parity gap has closed. Slices 1–5 landed in
sequence (the slice log below carries the commit evidence), and the wave that
closed them also landed the adjacent families (alpaca US seconds and daily
stream, TWSE/TPEx recorded minutes), the venue listings with byte-identical
goldens, the completed 16-venue capabilities fixture, the MCP connection
grants on the standalone HTTP transport, the correlation peer-symbol guest,
tenant Rust script acceptance with the build sandbox, the runner-image
indicators wheel, the trade-recorder compose passthrough and the terminal
wave (nine chart styles with settings, the news widget, the order-flow
ladder, walk-forward, watchlist flags, Rust-script editor support), plus the
`books.rs` fix keeping a stream refusal from poisoning the REST snapshot path
(`a7ab2453`). What remains are user decisions, not gaps — the indices
float-share source, the Rust-shell positioning, the theme scope and the
multi-worker-leases redefinition — and the small seams the
living docs name where they live (the `.rs` import path, the WP-F10/F11
order-flow sub-features, tick-aware formatting). The program that
followed the mission landed separately: the agent-chat full stack
(Tier-1/2/3 panels, three backends, Hermes ACP approvals), the i18n
program Waves 0–5 (en + zh-TW catalogs), the fundamentals board in both
services, the sandbox guest lockfile template and the TA-Lib parity
cases from PR #45 — see [FEATURE_STATUS](../FEATURE_STATUS.md) for the
commit evidence.

## Mission

Close every documented gap between the Rust market stack and the Python Market
service so the Rust engines are the only service path (Python keeps only the script
sandbox). The user directive: the listed gaps must not exist.

| Gap | Status |
| --- | --- |
| `feed_health` stream channel | **DONE** (22feabdf + c49b22eb): subscribe-time snapshot + transition-driven sequenced pushes with retention/replay; docs updated (c1aac662) |
| Timeframes a venue does not publish | **DONE** (pre-existing `Aggregated` provider, commit 040a3c72; docs corrected c1aac662). The deriv residual micro-fix landed too: 217a2a63 serves the venue's native 10m bars, so the provenance matches Python |
| MCP server (`/mcp` + well-known + control WS) | **DONE** (f8fa4104 + wiring; 116-tool catalog regenerated) |
| Heatmaps | **DONE** (f8fa4104) |
| 28 missing OpenAPI operations | **DONE** (f8fa4104) |
| Seconds bars + recorded trades (Bitget/Lighter/MEXC) | **DONE** (live seconds bars: adapters `e7278f8d`, wiring + engine tests `5c82f5c1`, adapter test gaps `9a18d194`; recorded-trade persistence, day archives and true deltas: slices 2–3 in the slice log) |
| Instrument metadata from the venues | **DONE** (TWSE/TPEx parsers and the Nasdaq-Trader directory `c19a45cd`, treasury listings `44f316bd`, live wiring behind the Python's gates `81791370`, bitget/deriv/lighter/mexc goldens `85e5751d` replayed by the listings tests `ceffa694`) |
| Adjacent families (alpaca US seconds, TWSE/TPEx recorded minutes) | **DONE** (alpaca multiplexed minute stream + trade preview `1073e3e7`, daily-bars stream + multiplexed seconds/trades `7e017b1f`; MIS client `1b692af1`, recorded minutes from the sparse store `24f1f10f`, MIS recorder + live intraday layer `9aca6aad`, engine wiring `29969ea9`, recorder shutdown flush `81791370`) |

## Committed and CI-verified (pushed to `origin/main`)

* `f8d8ff00` Windows compatibility for the workspace (cfg gating, SQLx URL slashes,
  worker driver guard, test harnesses).
* `94cb0d2f` terminal license-check + boundary test on Windows.
* `cfd007a7` instrument-search listbox focusable (axe `scrollable-region-focusable`).
* `f8fa4104` the 28-operation parity commit (groups, MCP connections/sessions,
  heatmap, US markets, multi-backtests, backtest analytics, MCP endpoint mount,
  catalog regeneration, instrument-group store).
* `32f135dd` fullstack suite defaults to the Rust engines (`E2E_ENGINES` knob) +
  CI cargo-build step.
* `ea267aa9` / `c1aac662` docs updates (gap list).
* `c5ad9ca2` **dialect-neutral `$N` placeholders** in the MCP connection store —
  the SQLite-only `?` broke the compose stack's PostgreSQL handover at startup.
  Includes the `JOSEPH_TEST_POSTGRES_URL`-gated regression
  (`tests/mcp_connections_postgres.rs`).
* `20c2e366` cargo fmt on the MCP control module.
* `3149e4f6` gitleaks allowlist for the fixture signing key (full-history scans
  read old commits, so the allowlist — not a constant change — is the fix).
* `c49b22eb` feed_health subscribe-time snapshot (WP-1).
* `22feabdf` feed_health transition-driven pushes (WP-1b) + main.rs notifier wiring.
* `9a18d194` the adapter test gaps from the Python comparison: the whole MEXC
  Protobuf capture decoding, `deals` (2006) batches and proto3 presence
  rejection; the Bitget widened fills-history window clipping.
* `709dc95a` the MCP test store URLs absolute on Linux — the store's
  SQLAlchemy slash semantics turned `sqlite://` plus an absolute path into a
  cwd-relative one.
* `5c82f5c1` the `live_router` `SecondsBars` wiring for Bitget, Lighter and
  MEXC plus the three engine tests replaying the captured venue frames.

CI evidence at pause: `c49b22eb` fully green (compose, rust-migration, ci-cd);
`3149e4f6` fully green (security, ci-cd); `c1aac662` compose ✓ security ✓, ci-cd
and rust-migration still running when paused (content is docs-only vs the green
`c49b22eb`, so green is expected — re-check with `gh run list`).

Local verification at pause: market-engine lib 200 ✓, `v1_stream` 9 ✓,
`live_venues` 1 ✓, fullstack e2e against the Rust engines 30 ✓ / 3 skipped
(docker-runner gated), market-mcp suites ✓ (116-tool parity), terminal CI sweep ✓.

CI findings at the machine move (2026-12-21): `ee9879e6` ci-cd failed its
Terminal vitest step while the identical-code `c1aac662` run succeeded 14
minutes earlier and a clean local re-run passes 1993/1993 — the suite is
load-flaky (219 workers, 5 s timeouts), not a regression. The `ee9879e6`
nightly live-venue failure was transient: the same network suite passes
locally. The three newest commits are locally verified and push with this
document; CI runs on the push.

## Slice 1 — complete: live seconds bars for Bitget, Lighter, MEXC

The three TradePort adapters (`e7278f8d`) are wired into `live_router`
(`5c82f5c1`): Bitget spot+perp share one `SecondsBars`-wrapped instance
(spot symbols' `trade_support` is None, so they delegate unchanged — no
seconds bars, as in Python), Lighter and MEXC wrap their Perp route.
`venue_status` needed no change: it derives `trade_built_timeframes`
from the wrapped capabilities and drops the contradicted notes by
itself. The engine tests replay the captured frames through mock
endpoints (fills-history rows, the Lighter trades capture, hand-encoded
Protobuf deal frames) and pin the labels, coverage segments, subscribe
messages and contract scaling; the adapter-level gaps found by the
Python comparison are pinned in `9a18d194`.

Local verification on the Linux machine, all green: market-feeds 239,
market-core 89, market-engine lib 203 + all 40 integration targets
(`scripts_wasm` needs `rustup target add wasm32-unknown-unknown`),
fullstack e2e against the Rust engines 30 ✓ / 3 skipped (docker-gated),
the Python network suite, terminal vitest 1993, `cargo fmt --all` and
clippy `-D warnings` on every touched target.

Follow-ups discovered here, both resolved by `e2c2ace8` (2026-12-21):
`LighterEndpoints` grew the injectable `ws` field every other trade port
has (default `wss://mainnet.zklighter.elliot.ai/stream?readonly=true`),
so the trade-stream path is hermetically engine-tested (a local socket
replay pins it) and regionally overridable; and the taker side reads
`is_maker_ask` with Python's any-truthy-is-BUY semantics (`python_truthy`
in `lighter_trades.rs`) instead of JSON-boolean-only `as_bool()`.

## Slice log — drained (all slices landed)

Nothing is in flight. The pre-implementation planning detail (file maps,
line estimates, test-mirror counts) was a working artifact of the queue and
is dropped — the landed code and its module docs are the record now. The
concurrency discipline that ran the mission is kept: the shared qwen4
inference server saturates under multiple concurrent agent conversations
(2026-12-21: a child was interrupted mid-run at two concurrent children;
`delegate_task(action='continue')` resumed it with its full context intact)
— parallelize within one slice, keep the concurrency modest, verify each
delivery before the next slice starts.

* **Slice 2 — recorder + archive persistence + read types: DONE.**
  The pure recorded-trade rules (`market-core/src/recorded.rs`, `f0258219`),
  the Python-compatible archive tables (`market-store/src/trade_archive.rs`,
  `ff0e7b9b`), the engine recorder — live recording, retention, the
  day-archive hook and the single-writer serialization
  (`market-engine/src/recorder.rs`, `1ded50da`) — and the recorder-lease
  touch on every produced candle (`b8021ce0`). **Design decision kept**:
  the touch hook rides Rust's per-series `SharedFeed` lease points —
  Python's "feed session produces candles → touch(lease_ms ~5min)" ≈
  "the series is actively in use" — plus the always-on env list and
  startup backfill; segment semantics: a second is complete once delivery
  is proven past it (any frame minus grace), and un-backfillable outages
  END segments (the archive never bridges).
* **Slice 3 — serving + day files: DONE.** The day-archive hook
  (`market-feeds/src/day_archive.rs`, `c7e50201`), the Binance Vision and
  Bitget day archives (`61e98f28`) and the Lighter parquet archive
  (`70a9cb5d`); `RecordedServing` seeds archive seconds history under
  `Aggregated`, enriches the delta venues with true taker volume behind
  the `volumes_agree` guard and carries the recording notes and the
  `trade_delta` capability (`53e69981`); the compose passthrough of the
  `JOSEPH_TRADE_*` settings and the Binance/Bitget archive switches
  (`7e88534f`).
* **Slice 4/5 — adjacent families: DONE.** Alpaca: the multiplexed minute
  stream and trade preview (`1073e3e7`), then the daily-bars stream and
  the multiplexed seconds/trades (`7e017b1f` — day, week and month stop
  polling; the free-plan connection violation is gone). TWSE/TPEx
  recorded minutes: the MIS quote client and snapshot-bar builders
  (`1b692af1`), the `Mis` transport label on recorded minutes
  (`2586b8a4`), the engine read path over the sparse store
  (`24f1f10f` — closing the "the engine never reads it" gap), the MIS
  recorder write side and live intraday layer (`9aca6aad`), the engine
  wiring (`29969ea9`) and the MIS recorder shutdown flush (`81791370`).
  The deriv native 10m micro-fix rode along (`217a2a63`).
* **Docs batch at the end: done** — this update (2026-12-22). The gap list
  lives in RUST_WORKSPACE.md; this document stays as the mission record and
  the disciplines below.

Discovery essentials kept for reference: record venues =
binance/bitget/hyperliquid/lighter/mexc (native trade stream,
non-classified-delta); true-delta venues = bitget/hyperliquid/lighter/mexc
(binance klines carry native taker volume); bybit/okx/coinbase/kraken/deriv
have neither side's feature (parity); the fullstack seconds test covers the
MOCK venue only (demo.rs synthetic trades) — the live path is exercised by
the engine tests replaying captured venue frames (`5c82f5c1`, `9a18d194`).

## Environment and disciplines (read before continuing the work)

The mission phase ended 2026-12-22; these disciplines carry over to any
follow-up work on the Rust stack.

* Repo `/home/apoman123/joseph-platform` (native Linux, moved from the Windows
  machine on 2026-12-21; the old Windows paths and tooling no longer apply).
  Rust 1.94.1 via rustup at `~/.cargo/bin`, with rustfmt, clippy and the
  `wasm32-unknown-unknown` target (`scripts_wasm` needs it). Node 24 + pnpm
  and uv are system-wide.
* Remote is SSH (`git@github.com`, key configured). The `gh` CLI is NOT
  installed: CI status comes from the unauthenticated GitHub REST API.
* No Docker on this machine: the docker-gated fullstack e2e tests skip (3),
  the compose stack and the old `joseph-repro-pg` PostgreSQL repro container
  cannot run here, and `JOSEPH_TEST_POSTGRES_URL` store runs stay gated.
* `joseph-market-engine/.venv` must carry the Rust built-ins for the
  fullstack e2e: `uv sync --frozen --extra rust`. A plain `uv sync --frozen`
  leaves the indicator-picker and Python-strategy specs failing.
* Every cargo: never `cargo clean`; build and test only your own targets;
  subagents get their own `CARGO_TARGET_DIR` so parallel builds do not fight
  over the workspace lock. rustfmt every touched file
  (`rustfmt --edition 2024 <file>`); clippy `-D warnings` on touched targets.
* **SQL must use `$N` placeholders** (dialect-neutral; `?` broke the PostgreSQL
  compose handover — c5ad9ca2).
* sqlite URLs follow the store's SQLAlchemy semantics: `sqlite:///rel` is
  cwd-relative and `sqlite:////abs` absolute — format absolute temp paths
  with three slashes in the format string (709dc95a).
* Terminal vitest (`pnpm test`) is load-flaky (219 workers, 5 s timeouts):
  judge failures on a quiet machine, and check CI history for an
  identical-code green run before chasing a "regression".
* The Rust live-alert forming-bar tests
  (`script_alert_fires_on_the_forming_bar` and
  `plot_condition_fires_on_the_forming_bar` in
  `crates/market-engine/tests/live_alerts.rs`) are load-flaky too: a dual
  candle-source race can miss the forming bar under parallel load.
  Isolated re-runs pass (2026-12-22: 1/1 verified on the mission machine;
  the terminal wave reported 10/10 isolated) — judge them on a quiet
  machine like the vitest suite, not as regressions.
* gitleaks: not installed here; the CI security workflow covers the
  full-history scans.
* Agent ownership rule (slice-phase discipline): agents own their slice's
  modules/tests, REPORT main.rs
  seams (the parent wires), never touch docs/joseph-terminal/Python. (The
  2026-12-22 docs batch was the sanctioned exception for docs.)
* Fullstack e2e local run: `cd joseph-terminal/apps/web && pnpm test:e2e:fullstack`
  (~3 min; engines binaries must be rebuilt first: `cargo build --locked
  -p joseph-market-engine -p joseph-execution-engine --bins`). Screenshots and
  `next-env.d.ts` churn from local e2e runs are noise — restore them, never commit.
