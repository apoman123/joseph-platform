# Rust parity mission — working state

**Working state document** (updated 2026-12-21 after slice 1 landed on the
Linux machine). It records where the
gap-closing mission stands so the work can continue on another machine: what is
committed and verified, what is in flight, the slice queue with its design decisions,
and the environment disciplines that keep the run stable. Update this file as slices
land; the authoritative gap list stays in
[RUST_WORKSPACE.md](RUST_WORKSPACE.md#full-rust-stack-in-compose).

## Mission

Close every documented gap between the Rust market stack and the Python Market
service so the Rust engines are the only service path (Python keeps only the script
sandbox). The user directive: the listed gaps must not exist.

| Gap | Status |
| --- | --- |
| `feed_health` stream channel | **DONE** (22feabdf + c49b22eb): subscribe-time snapshot + transition-driven sequenced pushes with retention/replay; docs updated (c1aac662) |
| Timeframes a venue does not publish | **DONE** (pre-existing `Aggregated` provider, commit 040a3c72; docs corrected c1aac662). Residual micro-fix: deriv native 10m (Rust folds 10m←5m, provenance differs) |
| MCP server (`/mcp` + well-known + control WS) | **DONE** (f8fa4104 + wiring; 116-tool catalog regenerated) |
| Heatmaps | **DONE** (f8fa4104) |
| 28 missing OpenAPI operations | **DONE** (f8fa4104) |
| Seconds bars + recorded trades (Bitget/Lighter/MEXC) | **Live seconds bars DONE** (adapters `e7278f8d`, wiring + engine tests `5c82f5c1`, adapter test gaps `9a18d194`); recorded-trade persistence + true deltas remain slices 2–3 |
| Instrument metadata from the venues | **QUEUED** (slice 4/5 territory, discovery pending) |
| Adjacent families (alpaca US seconds, TWSE/TPEx recorded minutes) | **QUEUED** as slices 4/5 per the full-parity reading |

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

Follow-ups discovered, deliberately not fixed here:

* Lighter's trade-stream origin is a hardcoded `const WS_URL`
  (`lighter_trades.rs` L50), unlike every other trade port — including
  Lighter's own book port — which takes it from injectable endpoints.
  The stream path therefore cannot be hermetically engine-tested (its
  test covers the REST history end to end) and no regional override
  exists. Give `LighterEndpoints` a ws field when a slice next touches
  Lighter.
* Lighter's taker side reads `is_maker_ask` with `as_bool()` (any
  non-boolean → SELL) where Python treats any truthy value as BUY. The
  venue sends real booleans; the divergence is unpinned (nice-to-have).

## Slice queue (serialized across slices)

The shared qwen4 inference server saturates under multiple concurrent agent
conversations (2026-12-21: a child was interrupted mid-run at two concurrent
children; `delegate_task(action='continue')` resumed it with its full context
intact). Parallelize within one slice, keep the concurrency modest, verify
each delivery before the next slice starts.

* **Slice 2 — recorder + archive persistence + read types** (~2.2–2.6k lines, no new
  external deps; the `trade_seconds`/`trade_minutes`/`trade_coverage` tables already
  exist in the 0001 baseline and Rust migrates them):
  * `crates/market-store/src/trade_archive.rs` — TradeArchive trait + SqlStore impl
    (chunked delete/insert mirroring `adapters/trade_archive_sql.py` 532 lines;
    Python-compatible decimal strings; **`$N` placeholders only** — c5ad9ca2 lesson);
    extend `crates/market-store/tests/python_compat.rs`.
  * `crates/market-core/src/recorded.rs` — pure rules from `domain/recorded_trades.py`
    (472): whole_seconds/merge/clip (reuse `coverage.rs`)/archivable/rebuild_seconds/
    minute_flows/span_flow/volumes_agree (1e-6 relative)/with_true_delta.
  * `crates/market-engine/src/recorder.rs` — settings env, lease/touch, live recording
    tasks consuming TradePort frames (coverage-segment semantics reuse `seconds.rs`),
    backfill (DayArchive hook trait defined here, implemented in slice 3), retention
    prune, single-writer serialization (dedicated tokio task + channel).
  * **Parent design decision (confirmed)**: the touch hook rides Rust's per-series
    `SharedFeed` lease points — equivalence: Python's "feed session produces candles
    → touch(lease_ms ~5min)" ≈ "the series is actively in use". Plus the always-on
    env list and startup backfill of archived instruments. Python contract:
    `RecorderSettings{lease_ms, flush_interval_ms, backfill_max_calls=20,
    max_instruments=16, retention=trade_bar_retention_days(30d), always}` from
    `bootstrap._trade_recorder` (L662-709) ← `settings.py` `JOSEPH_TRADE_*` envs
    (read exact names there); day archives per-venue env switches. Segment semantics:
    a second is complete once delivery is proven past it (any frame minus grace);
    un-backfillable outages END segments (the archive never bridges).
  * Test mirrors: `test_recorded_trades.py` (321), `test_trade_archive.py` (277),
    `test_trade_recorder.py` (905, injected clock/sleep/fake ports), wiring (147);
    compat: Python writes → Rust reads and the reverse.
* **Slice 3 — serving + day files** (~2–2.6k): archive seconds-history seeding under
  `Aggregated`, true-delta enrichment on REST + stream finals (delta venues, ≤4s wait
  for the recorder), `venue_status` trade_delta flags + recording notes. Day files:
  `binance_vision` (data.binance.vision zip+CSV+sha256 — zip dep new, sha2 present),
  `bitget_archive` (getPublicDataV2 + zip parts, UTC+8 day boundary, 1D-kline
  verification, 429 throttle), `lighter_archive` (AWS Parquet Range/If-Match —
  **arrow/parquet dep is the heaviest; splittable/deferrable per venue**).
  Tests: `test_recorded_service.py` (203), day-file tests (395/415/830 — Python uses
  synthetic zip/pyarrow + respx doubles + opt-in network suite).
  **Infra note**: `deploy/docker-compose.rust-market-service.yml` needs
  `JOSEPH_TRADE_*` passthrough (deploy/.env already carries values).
* **Slice 4/5 — adjacent families** (full-parity reading): alpaca US-seconds
  (`us_trade_bars.py` 841 lines, classified delta, 30min on-demand; Rust alpaca has
  KLINES only, no TradePort) and TWSE/TPEx recorded minutes (`sparse.rs` exists
  store-side; the engine never reads it). Deriv native 10m micro-fix rides along.
* **Docs batch at the end**: gap-list updates as slices land; this document retired
  or folded into RUST_WORKSPACE.md.

Discovery details (venue×feature matrix, pipeline mapping, per-slice file maps) live
in the mission's discovery transcript and were summarized into the slice briefs; the
matrix essentials: record venues = binance/bitget/hyperliquid/lighter/mexc (native
trade stream, non-classified-delta); true-delta venues = bitget/hyperliquid/lighter/
mexc (binance klines carry native taker volume); bybit/okx/coinbase/kraken/deriv have
neither side's feature (parity); the fullstack seconds test covers the MOCK venue only
(demo.rs synthetic trades) — it never exercised the live path.

## Environment and disciplines (read before resuming)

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
* gitleaks: not installed here; the CI security workflow covers the
  full-history scans.
* Agent ownership rule: agents own their slice's modules/tests, REPORT main.rs
  seams (the parent wires), never touch docs/joseph-terminal/Python.
* Fullstack e2e local run: `cd joseph-terminal/apps/web && pnpm test:e2e:fullstack`
  (~3 min; engines binaries must be rebuilt first: `cargo build --locked
  -p joseph-market-engine -p joseph-execution-engine --bins`). Screenshots and
  `next-env.d.ts` churn from local e2e runs are noise — restore them, never commit.
