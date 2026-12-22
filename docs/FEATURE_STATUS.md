# Feature status

What works in each area of the platform, the evidence for it and the known gaps. For users and contributors deciding what they can rely on; why the design differs from the original plan is in [Design decisions](DESIGN_DECISIONS.md).

**Done** means implemented and tested; **Partial** means it works, with the gaps listed.

## By area

| Area | Status | Evidence | Gaps |
|---|---|---|---|
| Foundation | **Done** | JSON Schema contracts and shared fixtures validated by both stacks; ADRs 0001–0009; Google-style lint; import-linter and dependency-cruiser; mock providers; secret, licence and vulnerability scans; CodeQL; CI/CD with GHCR images, gated deploys and rollback; OpenAPI/AsyncAPI | — |
| Chart core | **Done** | `ChartPort` + Lightweight Charts; 15 chart types — candles, bars, line, area, Heikin-Ashi and Renko, plus the six variant styles (hollow candles, line with markers, step line, baseline, columns, high-low) and the Kagi, Line Break and Point & Figure transforms, with the per-style settings (baseline level, the three transform parameters, the Renko brick size) in the chart settings (`ed2d3170`, `ae2d9646`, `20a4a0f4`); price-scale suite (auto, log, percent, indexed, invert, ratio lock, price-only, placement, merge, labels, countdown), chart settings dialog with per-theme colours, time zone picker, volume and Delta % panes, compare, session breaks, data window, replay, screenshot, templates (v3), sync, provenance; 1s–1M; detachable panes. TradingView-style use cases 94/94 ([audit](reports/TRADINGVIEW_USE_CASE_AUDIT.md)) | — |
| Drawing and workspace | **Done** | 52 first-party drawing tools including engine-backed VWAP and regression; undoable style and object commands; migrations; unsupported tools preserved; 1/2/4/8 layouts; autosave, import/export, share | — |
| Market data | **Partial** | Five crypto venues verified live (native WebSocket candles on four; Lighter is polled); live seconds bars in both services (Rust: `e7278f8d`, `5c82f5c1`); recorded-trade persistence, day archives (Binance Vision, Bitget, Lighter parquet) and true deltas — in the Rust engine as well as Python (`53e69981`); TWSE/TPEx recorded intraday minutes from the Market Information System, with the MIS recorder flushed at shutdown (`9aca6aad`, `81791370`); live order books for every crypto venue but Deriv in both services, an order-book channel in the Rust market stream (`74573e78`, `b29fc057`, `de15b063`) and a fix keeping a stream refusal from poisoning the REST snapshot path (`a7ab2453`); Alpaca daily bars over the multiplexed WebSocket stream with trade previews, so day/week/month stop polling (`7e017b1f`, `1073e3e7`); instrument listings with byte-identical goldens — TWSE/TPEx parsers, the Nasdaq-Trader symbol directory, Treasury (`c19a45cd`, `44f316bd`, `81791370`); `/v1/venues` describes all sixteen venues from the completed capabilities fixture (`a36d1d42`). TWSE/TPEx (official, optional SinoPac), Nasdaq/NYSE/Cboe BZX via Alpaca with official closing prints, Treasury yields; XTAI/XNYS/USBOND calendars; classified stock delta; persistent sparse-bar coverage; aggregated timeframes; MEXC Protobuf; the delayed Yahoo fundamentals board `/v1/fundamentals` (up to 50 symbols, honest per-row errors) behind `JOSEPH_YAHOO_ENABLED` in both services (`66512ef7`, `9b01240d`) | Deriv publishes no order book (its instruments answer `VALIDATION_FAILED`) and the Python stream hub refuses order-book channels — Python serves books on demand over REST only; Lighter WebSocket candles unused (both services poll; the venue channel exists); official Taiwain data has no seconds bars and history only since recording began; MEXC and Hyperliquid seconds bars only since recording began; Alpaca passed the 2026-12-06 credentialed smoke on daily bars (69,007 of 69,007 identical), but its multiplexed streams and US seconds bars are tested against hand-written fixtures in the documented shapes, not yet live with a key |
| Screening and indicators | **Partial** | Screener of built-in `Filter` scripts combined with AND (liquidity qualification with strict turnover, open-interest, spread, slippage and funding gates; price, change, volume, turnover, relative volume, gap, moving average, RSI, new high/low) and owned filters, scanned in batches with progress, cancellation and unavailable-data reporting; ten built-in indicators (SMA, EMA, VWAP, regression channel, Bollinger Bands, RSI, ATR, volume delta, pivot points, smart money), all `joseph_script.Indicator` classes ([ADR 0011](adr/0011-indicators-are-joseph-script-classes.md)) reproducing hand-derived golden scenarios, now also re-checked in-process against the `ta-lib` crate itself (#45, `ab46d1f1`) — the default catalogue (`JOSEPH_SCRIPT_RUST_BUILTINS=true`) lists the 102 Rust built-ins in place of the six Python classes they alias, the ten Python classes serving DEMO mode and extension-less engines ([catalogue](scripting/INDICATORS.md#the-built-in-catalogue)); the cross-symbol `correlation` built-in is proven end to end by the `indicator-correlation` guest — a peer-symbol request paired with the chart's bars by start, gaps left missing (`477712ba`; the Python `ta` binding is single-series, so the guest is the example, not a catalog twin); plugin indicators through `joseph.scripts` entry points with isolated failures; one study system in the terminal for built-in, plugin and own scripts; closed bars only, no look-ahead | TradingView parity exports not compared yet |
| Strategies and alerts | **Done** | Strategy scripts in Rust, Python and Pine ([ADR 0010](adr/0010-python-strategy-scripts.md), [ADR 0012](adr/0012-strategy-backtests-from-strategy-scripts.md)): three built-ins (EMA trend long, RSI reversion short, pivot bounce long), plugin and tenant strategies; backtests run only from strategy scripts on the shared TradingView-style broker emulator — orders, trades, equity, TV-verified metrics and the full Strategy Report (Monte Carlo fan chart, rolling windows, seasonality, trade outcomes, benchmark comparison), CSV/XLSX exports, an opt-in run history with side-by-side comparison, parameter sweeps and walk-forward analysis in the Strategy Lab's Backtest tab (fold and train-share controls with bound checks, the verdict banner, robustness score, fold averages and the OOS-versus-buy-and-hold grid, on the engine's `POST /v1/backtests/walk-forward`; `b9a17cb8`); multi-instrument backtests run one strategy script over preset groups, watchlists or explicit ids as a background job — each per-instrument report identical to the single run, plus one Rust-computed pooled aggregate (pooled equity, per-symbol table, leaderboard, contributions, correlation, breakdowns, tag statistics, exposure, open trades, drawdowns) with deep links into every stored Strategy Report and a persisted multi-run history ([reference](MULTI_BACKTEST.md), [ADR 0013](adr/0013-multi-instrument-backtest-aggregation.md)); persisted activations (ALERT_ONLY, PAPER, SHADOW; AUTO_LIVE refused) that signal entries (`ENTRY_CONFIRMED`) and exits (`POSITION_EXITED`) on newly closed bars and never on history; seven built-in `Alert` scripts (price crossing, channel, moving-average cross, RSI level, volume spike, percent change, breakout) run as alert jobs without Docker (`CUSTOM_ALERT` signals), managed in the Alert manager; quick price alerts (crossing, crossing up/down, greater/less than a value on the last price or a bar source); TradingView's trigger frequencies (only once, once per bar and every time on the live stream including the forming bar, once per bar close on closed bars), expiry, Active/Triggered/Expired states, fire count and last fire, and messages with `{{ticker}}`-style placeholders, alike in both Market services; alert outbox, quiet hours; signals and notification filters stored by the removed declarative strategies are migrated at startup | External channels tested only against mocks; tenant strategies need the Docker runner; DEMO strategy results are labelled sample data; multi-run v1 pools equity as a sum of independent per-instrument capital (no shared-cash portfolio simulation; mismatched quote currencies are warnings only, never converted), cannot be cancelled and the terminal launch control carries only part of the strategy properties |
| Paper and shadow trading | **Done** | Preview tokens, idempotency, outbox, partial fills, cancel/fill race, `UNKNOWN_RECONCILING`, brackets, reduce-only close, kill switch, audit chain, deployments | — |
| Execution hardening | **Partial** | Deny-by-default risk gateway (crypto and securities, date-aware Taiwan tax), AES-GCM vault, step-up, account arming, signed adapters and private streams for five venues, IBKR and SinoPac, LIVE reconciliation; Cathay fails closed | No runs with real keys; no KMS; no OIDC/MFA (deferred by decision 2026-12-22 — future work) |
| Live pilot | **Partial** | Global gate on in the deploy configuration; accounts trade only after verification, arming or consent, preview and risk checks | Testnet, IBKR paper and SinoPac simulation runs with real credentials; a kill-switch drill |
| Production readiness | **Partial** | Extension guides, plugin lifecycle, latency smoke test; PostgreSQL in CI (the storage suites on `postgres:17` via `JOSEPH_TEST_POSTGRES_URL` in `rust-migration.yml`, and the PostgreSQL system-test mixes in `system-tests-rust.yml`); multi-process write safety — the cross-stack single-writer lock on the Execution database (SQLite `flock`, or a PostgreSQL session advisory lock fenced by a pre-commit check and a two-second monitor, shared with the Python `writer_lock.py`) plus the transaction-scoped migration lock in schema-migrations | Load and disaster-recovery drills; the stale "multi-worker leases" item is redefined — no lease subsystem exists or is planned: one writer per Execution database, enforced by those locks |

## Cross-cutting requirements

All **Done** except accessibility:

- Same symbol on two venues = two instruments (`InstrumentId`, contract regex).
- Decimal strings for money, no floats on order paths (`decimals.py`, TS `Decimal`, fixtures reject numbers).
- No silent synthetic fallback (full-stack test "unavailable venue shows an error").
- NATIVE_WS returns UNSUPPORTED instead of polling (feed router tests).
- Equal-to-threshold fails; missing data never qualifies (liquidity qualification filter vectors, property and UI tests).
- Higher-timeframe bars visible only after close (property tests; `last_closed_start`).
- Built-in strategies on deterministic bars queue the expected orders, stops and targets and fill at the next open; activations dedupe signals, never replay history across pause, resume or restart, and forward only PAPER/SHADOW entries (unit, integration and system tests).
- One pathway intent → risk → OMS → adapter (import-linter; positive-control live-gate test); a lost ACK never duplicates an order (chaos tests).
- Kill switch blocks opening, allows reduce-only; tenant isolation over REST and WebSocket (unit, integration, security and system tests).
- Editing a strategy script creates a new immutable version that existing activations and deployments do not adopt; a changed built-in reports an error instead of evaluating; removing a plugin or tool keeps saved data.
- Golden scenarios for every built-in indicator (`fixtures/indicators/`), licensing reviewed ([licensing](reports/LICENSING_REPORT.md)); indicators beyond the built-ins live in plugin packages outside the platform ([ADR 0011](adr/0011-indicators-are-joseph-script-classes.md)).
- Signal sorting and snooze (Vitest + Playwright); the signal contract has only the kinds and fields Python strategies and alerts emit, and stored legacy signals, pending deliveries and subscription kind filters are migrated (contract fixtures, SQL migration tests).
- **Partial — accessibility:** no serious or critical axe issues, but chart canvas captions are not readable by screen readers (pane headers are).

## Landed 2026-12-21/22 — parity-mission wave

The Rust-parity mission closed every documented Rust-vs-Python parity gap
([mission record](migration/RUST_PARITY_MISSION.md)); the terminal wave
landed on the product Terminal. Commit evidence per area:

- **Recorded trades and archives** — pure rules, archive tables, engine
  recorder, day archives (Binance Vision, Bitget, Lighter parquet),
  `RecordedServing` with true deltas and the compose passthrough:
  `f0258219`, `ff0e7b9b`, `1ded50da`, `c7e50201`, `61e98f28`, `70a9cb5d`,
  `b8021ce0`, `53e69981`, `7e88534f`.
- **TWSE/TPEx recorded minutes (MIS)** — quote client and snapshot-bar
  builders, the `Mis` transport label, the read path over the sparse
  store, the recorder write side and live intraday layer, engine wiring
  and the shutdown flush: `1b692af1`, `2586b8a4`, `24f1f10f`, `9aca6aad`,
  `29969ea9`, `81791370`.
- **Alpaca US streams** — the multiplexed minute stream and trade
  preview, the daily-bars stream (day/week/month stop polling) and the
  multiplexed seconds/trades: `1073e3e7`, `7e017b1f`.
- **Instrument listings** — TWSE/TPEx parsers and the Nasdaq-Trader
  directory, treasury listings, live wiring behind the Python's gates
  (US listings with the Alpaca keys, TW listings with Fugle): `c19a45cd`,
  `44f316bd`, `81791370`; bitget/deriv/lighter/mexc goldens `85e5751d`,
  replayed by `ceffa694`; the bitget/deriv/mexc/lighter listing parsers
  themselves landed in `551c6ef2`.
- **Venue capabilities** — the fixture completed to all sixteen venues,
  so `/v1/venues` lists the exchange and rate venues with Python's
  descriptions: `a36d1d42`.
- **Order books** — the Rust stream refusal no longer poisons the REST
  snapshot path for sixty seconds: `a7ab2453` (the streams and on-demand
  books themselves: `74573e78`, `b29fc057`, `de15b063`). Deriv's native
  10m bars: `217a2a63`.
- **Scripts** — tenant `/v1/scripts` versions accept Rust source,
  validated by the offline single-use build sandbox behind the
  `JOSEPH_SCRIPT_RUST_*` switches: `35c9e6ed`; the editor's Rust branch
  and the engine's `rust_enabled` flag: `dfc11ee4`; the peer-symbol
  correlation guest: `477712ba`; the runner image ships both wheels:
  `262adb03` ([guide](scripting/RUST_SCRIPTS.md)).
- **MCP** — the standalone Rust MCP HTTP transport verifies
  audience-bound, revocable connection grants exactly like Python:
  `cd9e9650` ([capabilities](MCP_CAPABILITIES.md),
  [server status](migration/RUST_MCP.md)).
- **Terminal** — the nine new chart styles and their settings:
  `ed2d3170`, `ae2d9646`, `20a4a0f4`; the news and sentiment widget:
  `3d39233e`; the order-flow depth ladder: `74f269ec` (tick grouping and
  the value/coin toggle remain out of slice — the study's WP-F10/F11
  sub-features); walk-forward in the Strategy Lab: `b9a17cb8`; the
  watchlist flags and the extended-hours session badge: `495304be`;
  the end-to-end coverage: `97b926c4`.

### Testing note

The Rust live-alert forming-bar tests
(`script_alert_fires_on_the_forming_bar` and
`plot_condition_fires_on_the_forming_bar` in
`crates/market-engine/tests/live_alerts.rs`) are load-flaky: a dual
candle-source race can miss the forming bar under parallel load, while
isolated re-runs pass (verified 1/1 on 2026-12-22; the terminal wave
reported 10/10 isolated). Judge them on a quiet machine, like the
terminal vitest suite.

## Landed 2026-12-22 — second wave: agent chat, i18n, fundamentals, guest lockfile

The program that followed the parity mission landed five families; the
first-pass sections above and the area table carry the rest.

- **Agent chat full stack** (desktop + Terminal) — the one-shot bridge
  grew into a chat surface: a Tier-1 status panel (`192cdf90`), a
  Tier-2 conversation panel with streaming, queueing and continuity
  through the CLIs' own threads (`27341b42`, `a550f277`, `67a63a28`,
  `0cd57b05`), three backends — Claude Code, Codex and Hermes with
  profile selection (`efb7a49d`, `7dfe3212`) — and Tier-3 ACP
  approvals: one long-lived `hermes acp` server per shell hosting every
  chat, approval cards with the turn deadline paused, fail-closed
  hardening with 24 adversarial tests, live-verified against hermes
  v1.0.8 (`9e406ba4`, `d0b5506b`, `aed4e4db`), card clearing when a
  session ends (`c2f8add8`) and a rail badge for pending approvals
  (`75e88d63`). The approvals policy reads the profile's stance — the
  default mode is `smart`, where the guardian auto-approves clearly
  safe commands and uncertain ones reach the human surface. C4
  (targeted ops in chat) is deliberately deferred pending
  trading-domain input. Queued turns stream like direct sends
  (`ea581d2c`), and the turn argv hosts Hermes through the
  gateway-sanctioned `--in` flag after v1.0.8 rejected the old
  `--no-restore-cwd` (`f2300942`, live-verified). Recorded seams:
  the Codex `app-server` protocol stays a one-shot seam, Claude token
  deltas need `--include-partial-messages`, the Codex access token on
  the dev machine is expired (user re-auth needed) and the `claude`
  CLI is not installed there — both backends user-deferred (no
  subscriptions). Residual C5 risks: a cancelled-with-card turn
  self-heals only within Hermes's own timeout (≤300 s), an ACP frame
  over 16 MiB is dropped and self-denies, and `write_frame` blocks the
  reader (pre-existing).
- **i18n Waves 0–5** — the `@joseph/i18n` foundation (i18next, English
  source text as the key, locale-picker in the top bar, `fc3b0198`)
  through the extraction waves for shell chrome, dialogs, features,
  packages, keymap render sites and the agent namespace (`7c55c414`,
  `210575ac`, `38d0186b`, `41f3d806`, `823ac265`, `8c142b7d`,
  `fddb6bf3`, `bdc317de`, `a5b1781a`, `aa20a689`, `28ef8ce9`). The
  catalog now holds ~3,000 keys per locale with en and zh-TW at
  parity, enforced by the audit tests. The zh-TW values are
  machine-translation drafts awaiting a human review pass; the
  safety-critical keys (order refusals, risk warnings, kill-switch
  confirmations) are flagged as its priority. Data labels — engine
  text, venue names, the report-model vocabulary in CSV/XLSX exports —
  stay English source by design.
- **Fundamentals E3, both stacks** — `market_get_fundamentals` and
  `GET /v1/fundamentals`: the Rust feeds reuse the Yahoo cookie+crumb
  client (throttle, host failover, in-flight cap) behind a six-hour
  serve-then-refresh cache, and the engine serves the frozen contract
  with honest degradation — per-symbol failures are error rows on
  HTTP 200, a wholly throttled batch answers 429, an absent provider
  answers 503 naming `JOSEPH_YAHOO_ENABLED` (`66512ef7`); the Python
  proxy mirrors the rust_sp500_overview adapter pattern and the MCP
  catalog regenerated to 117 tools with `tool_parity` passing
  (`9b01240d`).
- **Sandbox guest lockfile** — the guest crate's shape is fixed, so a
  deterministic lockfile template ships inside script-runner and every
  guest build runs `--locked --offline`: resolution never selects a
  version and a yanked pin can no longer strand a cache-only CI
  runner (`512bc566`, deduplicated by `32ee8ae1`), with a staleness
  guard naming the regeneration command that honestly skips on a cold
  runner cache (`2a67d731`). The yanked-pin class was root-caused to
  serde 1.0.229 (yanked) → 1.0.230 in both the root workspace
  (`856905ab`) and the guest workspace (`67651769`).
- **TA-Lib PR #45** — an external contributor's parity cases were
  adopted: every indicator parity case now also runs in-process
  against the `ta-lib` crate itself (0.8.4, BSD-3-Clause, exact pin)
  with the same tolerances, first-value pins and convergence windows
  as `tools/indicator_parity.py`, and a guard fails if a case has no
  ta-lib mapping (`ab46d1f1`).
