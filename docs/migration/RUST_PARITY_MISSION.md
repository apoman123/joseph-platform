# Rust parity mission — working state

**Working state document** (snapshot at the 2026-12-21 pause). It records where the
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
| Seconds bars + recorded trades (Bitget/Lighter/MEXC) | **IN FLIGHT — slice 1** (uncommitted in this tree, see below); slices 2–3 queued |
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

CI evidence at pause: `c49b22eb` fully green (compose, rust-migration, ci-cd);
`3149e4f6` fully green (security, ci-cd); `c1aac662` compose ✓ security ✓, ci-cd
and rust-migration still running when paused (content is docs-only vs the green
`c49b22eb`, so green is expected — re-check with `gh run list`).

Local verification at pause: market-engine lib 200 ✓, `v1_stream` 9 ✓,
`live_venues` 1 ✓, fullstack e2e against the Rust engines 30 ✓ / 3 skipped
(docker-runner gated), market-mcp suites ✓ (116-tool parity), terminal CI sweep ✓.

## In flight: slice 1 (uncommitted in this tree)

Live-seconds parity for **Bitget, Lighter, MEXC** — TradePort implementations in
`crates/market-feeds`:

* `src/bitget_trades.rs` (777 lines), `src/lighter_trades.rs` (669),
  `src/mexc_trades.rs` (658) — new TradePort adapters mirroring the Python specs
  (bitget trade channel + fills-history 7d/request with 90d Reach paging; lighter
  public WS + ~53min REST with regional-limit handling; mexc deal stream only).
  MEXC protobuf was solved: six `.bin` deal captures under
  `fixtures/mexc/` (`ws_deal_push1-4.bin`, `ws_deal_reduced1-2.bin`).
* Modified: `src/lib.rs` (+3 module declarations), `src/bitget.rs`, `src/lighter.rs`,
  `src/mexc.rs` (small refactors exposing stream plumbing).
* Fixtures: `fixtures/bitget/{fills_history,ws_trade}.json`,
  `fixtures/lighter/{trades_range,ws_trade}.json`, `fixtures/mexc/ws_deal.json`.
* **State**: `cargo check --workspace --lib --bins` CLEAN. The implementing agent
  was stopped during its verification phase — **tests were not written yet** and the
  main.rs wiring seam was not reported.

Remaining slice-1 work (first task when resuming):

1. Write the tests mirroring `joseph-market-engine/tests/unit/market_data/test_seconds_feeds.py`
   (346 lines) plus contract tests replaying the fixtures through the real adapters
   (the `seconds.rs` TestClock/FakeVenue patterns; see
   `crates/market-core/src/seconds.rs` tests).
2. Report the exact `main.rs` wiring: the `live_router` arms that need
   `SecondsBars::new(provider, clock)` wrapping for Bitget Perp / Lighter Perp /
   Mexc Perp (the binance and hyperliquid wraps are the pattern, ~L584/L613).
   The parent applies main.rs edits.
3. Verify `venue_status` self-correction (LiveVenue derives trade-built timeframes
   from provider capabilities — no venue_status changes expected).
4. rustfmt + clippy `-D warnings` on touched targets; then the parent runs the
   market-engine suites + fullstack e2e, commits, pushes.

## Slice queue (serialized — one agent at a time)

The shared qwen4 inference server saturates under multiple concurrent agent
conversations (zombie workers at 3+); dispatch slices ONE at a time and verify
each delivery before the next.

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

* Repo `C:\Users\apoman123\joseph-platform` (native Windows, git-bash; the WSL copy is
  read-only reference). `rustup override` pins 1.94.1. Node/pnpm via
  `export PATH="/c/Users/apoman123/AppData/Local/hermes/migration-tools/node:$PATH"`.
* Remote is HTTPS + `gh auth setup-git` (no SSH keys on this machine).
* Every cargo: `-j 2`; never two cargo commands at once; never `cargo clean`; build
  and test only your own targets. rustfmt every touched file
  (`rustfmt +1.94.1 --edition 2024 <file>`); clippy `-D warnings` on touched targets.
* **SQL must use `$N` placeholders** (dialect-neutral; `?` broke the PostgreSQL
  compose handover — c5ad9ca2).
* Long command chains: per-phase output to files under `$TMPDIR`, run in background —
  one chain died silently once.
* gitleaks (if re-run locally): binary in `$TMPDIR/gl`, needs NATIVE paths
  (`C:/...`, not `/c/...`), `--config .gitleaks.toml`, full-history semantics.
* Local PostgreSQL repro rig: container `joseph-repro-pg` (postgres:17-alpine, trust
  auth, host port 5433, db `joseph_market`) for engine-startup and gated-test runs.
* Agent ownership rule: agents own their slice's modules/tests, REPORT main.rs seams
  (the parent wires), never touch docs/joseph-terminal/Python.
* Fullstack e2e local run: `cd joseph-terminal/apps/web && pnpm test:e2e:fullstack`
  (~2min; engines binaries must be rebuilt first: `cargo +1.94.1 build -j 2 --locked
  -p joseph-market-engine -p joseph-execution-engine --bins`). Screenshots and
  `next-env.d.ts` churn from local e2e runs are noise — restore them, never commit.
