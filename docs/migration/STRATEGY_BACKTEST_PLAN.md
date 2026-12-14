# Strategy Backtest Redesign — Implementation Plan

Status: Delivered (2026-12-14). The whole wave — Phases 1–5, 33 commits from
the plan-doc commit `728275b` through the Phase 5 docs commit `2942ef6` —
passed every offline gate on the development host; Appendix B below records
the gate results and the delivered feature list. Phase 1 was verified on
2026-12-12 (backend rejection in both engines: integration tests + clippy +
ruff/pydoclint green), UI hardening applied (editor runBody), strategy panel
audited (already strategy-only), DEMO audited, language allowlist documented
as enforced-at-source (Task 1.2). Open questions Q1-Q3 (§7) were asked and
timed out unanswered; the provisional defaults (Q1: opt-in persistence YES,
Q2: sensitivity YES, Q3: align sessions) shipped with Phases 3–4. This plan
is the prerequisite the user asked for before implementation; phases
executed in order 1 → 5.

**Goal:** make a backtest runnable only from a Rust, Python or PineScript strategy
script; bring the Strategy Tester to full TradingView parity (features and usage);
add algorithmic-trading analytics beyond TradingView; make every Rust and Python
strategy use case expressible exactly as in PineScript; cover the full backtest
functionality through the MCP server.

**Constraints (user):** Google style guides per language; a compact annotation on
every class and function; update the related docs after implementation; at most 2
concurrent subagents (the LLM endpoint has little parallelism).

**Repo conventions:** platform and strategy stay separate (no private strategy
content in platform code/docs); built-ins subclass the `joseph_script` bases;
gates are `make test`, `make lint`, `make typecheck`; no force-push of main;
generated artifacts (OpenAPI snapshots, contracts, MCP fixtures, goldens) are
regenerated, never hand-resolved; timing-sensitive tests are rerun in isolation
before being judged.

Line numbers below come from a read-only exploration on 2026-12-12 (main @
cabe6f1); verify each against source before editing.

---

## 1. Requirements

- R1 — Restriction: only Rust, Python or PineScript strategy scripts may produce a
  backtest. No other way (no declarative/config-driven path, no non-strategy
  scripts, no separate engine).
- R2 — TradingView Strategy Tester parity: every feature of TradingView's tester,
  including the same usage (authoring semantics and report behavior).
- R3 — Beyond TradingView: extra statistics and charts that help algorithmic
  backtesting (design in Phase 4).
- R4 — Language parity: every Rust and Python strategy use case and usage pattern
  matches the PineScript strategy scripts.
- R5 — Plan first, then implement (this document).
- R6 — Google style guides; compact annotation on every class and function.
- R7 — Update the related docs after implementation.
- R8 — The MCP server covers the full backtest functionality.

## 2. Verified current state

### 2.1 The shared engine

`crates/backtest` (`joseph-backtest`) is a pure-library TradingView-style broker
emulator ported from OpenTern (see `crates/backtest/README.md`, read fully during
exploration): `Props` (the `strategy()` arguments with TradingView defaults), the
`Command` enum (Entry, Order, Exit, Close, CloseAll, Cancel, CancelAll, Risk),
TradingView fill rules (next-bar fills, the intrabar path, order types, slippage,
fill-limits assumption, pyramiding, brackets, trailing stops, OCA groups, sizing,
commission, margin calls, risk rules), `Session`/`ScriptSession`, the replayable
`Tape`, `verify_run`/`verify_json` host verification, and `Report` (Overview,
Performance, Trades analysis, ratios, List of trades, Properties). Every consumer
shares it: the Pine engine (`crates/pine`, `crates/pine-host`), the Rust SDK
(`crates/script-sdk`, Wasm guests), the Python SDK (`joseph_script` + the
`joseph_backtest` PyO3 extension `crates/backtest-py`), and both Market services
(host-side verification through `accounting.reconcile`).

### 2.2 The run path

- HTTP: `POST /v1/scripts/{script_id}/run` in both engines
  (`crates/market-engine/src/api/scripts.rs:217`,
  `joseph-market-engine/src/joseph/api/routers/scripts.py:512`); batch and NDJSON
  stream variants exist. `ScriptRun` carries `version, instrument_id, tf, limit,
  from_ms/to_ms, inputs, initial_equity, commission_bps, slippage_bps,
  strategy_properties/strategy_settings`
  (`joseph-market-engine/src/joseph/scripts/models.py:562-616`).
- Kind enforcement is DOWNSTREAM ONLY: the endpoint accepts all five script kinds
  (`indicator`, `strategy`, `library`, `filter`, `alert`); broker settings are
  built only for `kind == "strategy"`
  (`crates/market-engine/src/scripts/mod.rs:660,1150`;
  `joseph-market-engine/src/joseph/scripts/service.py:_strategy_overrides`), and a
  non-strategy result carrying fills/orders is rejected
  (`crates/market-engine/src/scripts/mod.rs:1100` "only strategies can publish
  simulated fills"; `service.py:1876`). Net effect: backtests already occur only
  for strategy scripts; the restriction needs hardening, not construction.
- Languages today: `python` (built-in, plugin, tenant version), `pine`
  (`language` column, migration `0004_script_language.sql`), `rust` (Wasm guests
  from `JOSEPH_SCRIPT_WASM_DIR`, catalog id `plugin:wasm:<id>`,
  `crates/market-engine/src/scripts/wasm.rs`).
- Verification: the guest reports a `Backtest` record; the host replays the tape
  over its own bars and refuses differing fills (`crates/backtest/src/script.rs`
  `verify_run`/`verify_json`; Python through `joseph_backtest.verify`).
- Persistence: script versions (`python_script_versions`, immutable, with
  `language`), activations, signals. NO backtest-runs table exists — results are
  returned inline in `ScriptResult` and never stored (verified across all
  migrations in both engines).

### 2.3 Non-script paths today (R1 audit)

- Legacy declarative Rule AST strategies: REMOVED (ADR 0010 supersedes ADR 0005;
  git `a41e856` deleted `strategy/`, `backtest/`, `pipeline/` and the routers).
  This is why `joseph-market-engine/src/joseph/backtest` holds only `__pycache__`.
- Built-in strategies (`builtin:ema-trend-long`, `builtin:rsi-reversion-short`,
  `builtin:pivot-bounce-long`) run through the same script-run path — they ARE
  scripts, so they satisfy R1.
- Strategy activations (ALERT_ONLY/PAPER/SHADOW) signal on closed bars; they are
  not backtests.
- DEMO/sample mode: synthetic client-side results in
  `joseph-terminal/packages/mock-provider/src/strategy/` (demo-strategy-client,
  demo-strategy-catalog, demo-sample-strategy, demo-strategy-report) — no engine
  involved; results are labelled DEMO.
- Test harnesses use the library directly (fine — tests, not a product path).

### 2.4 The three authoring surfaces

- Python (`joseph-market-engine/src/joseph_script/__init__.py`,
  `.../scripts/worker.py`): `Strategy.on_bar(ctx)`; `INPUTS`/`REQUESTS`/
  `PROPERTIES` ClassVars (18 allowed property names,
  `joseph_script/__init__.py:315`); original API `ctx.entry(side, quantity,
  stop, target, comment)` / `ctx.close(comment)`; full broker API
  `ctx.strategy` (Pine-named `entry/order/exit/close/close_all/cancel/cancel_all/
  risk` + a SUBSET of readers); full visual API (plot family, drawings, tables,
  bgcolor, alertcondition); multi-timeframe `REQUESTS` + `ctx.request/intrabars/
  closed_bar/period/extra_series`; isolated Docker runner.
- Rust (`crates/script-sdk`): `Declaration` builder + `export_script!(strategy:)`;
  original API `entry/entry_with/close/cancel`; `ctx.strategy()` Orders with
  every Pine `strategy.*` command; readers via the raw `Broker`; visuals limited
  to `plot`/`plot_with` (64 series); NO requests/multi-timeframe ("Rust scripts
  declare no requests or periods", `crates/market-engine/src/scripts/wasm.rs`);
  Wasmtime runner with fuel/wall-clock limits
  (`crates/script-runner`, pinned guest toolchain 1.88.0).
- Pine (`crates/pine`): `strategy()` with 34 named arguments
  (`src/compile.rs declaration()`); `strategy.*` natives — 17 functions and 35
  variables incl. indexed `closedtrades.*`/`opentrades.*` accessors
  (`src/natives/strategy.rs:615-655`); order params incl. `when`,
  `alert_message`, `disable_alert`, `alert_profit/loss/trailing`; full `input.*`
  kinds and UI params; full plot/drawing family; `request.*`/`security`.
- Parity evidence today: `crates/script-runner/tests/parity/`
  (`strategy_cross.py`, `strategy_orders.py`, `strategy_orders.pine`,
  `generate.py`, `expected.json`) + `crates/script-runner/tests/strategy_parity.rs`
  — "Pine, Python and Rust strategies with the same logic get the same fills and
  the same Strategy Report"; both SDK records pass `verify_run`.

### 2.5 Known gaps (documented + verified)

- G1 (C-WP17): SDK strategies cannot use `calc_on_order_fills`,
  `calc_on_every_tick`, `use_bar_magnifier`, `currency` — `PINE_ONLY`
  (`crates/backtest/src/script.rs:84-89`) refuses them; hosts lack the
  lower-timeframe feed and currency rates for SDK runs.
- G2: Pine-only order parameters (`when`, `alert_message`, `disable_alert`,
  `alert_profit/loss/trailing`) and the 35 Pine-named broker variables have no
  SDK counterparts (Python readers are a subset; Rust exposes the raw `Broker`
  only).
- G3: Rust lacks requests/multi-timeframe and the full visual API.
- G4: Rust/Python lack the Pine-only `input.*` kinds and UI params; session
  semantics differ (Pine: instrument time zone; SDK: UTC days); error behavior
  and input-validation timing differ (SDK raises eagerly; Pine ignores silently;
  Python validates lazily).
- G5: The Terminal report panel has 6 tabs (`overview|performance|trades|ratios|
  list|properties`, `strategy-report-panel.tsx:77-84`) — TradingView's current
  report is Metrics (5 sections with All/Long/Short columns, sub-tabs, charts) +
  Trades (column setup, CSV) + Properties; the panel also omits the
  equity/commission/slippage controls (`strategy-store.ts` does not send them;
  server defaults 10,000/0/0 apply).
- G6: No XLSX export (TradingView exports XLSX; Joseph has CSV only).
- G7: Report metrics marked "Unverified" against TradingView exports in
  `crates/backtest/README.md`: Sharpe/Sortino, buy-and-hold basis, account size
  required, margin efficiency, intrabar run-up, cash sizing and the
  per-contract/per-order commission forms of percent-of-equity sizing,
  trailing-stop activation.
- G8: MCP reaches backtesting only through the generic script-run tools; no
  history (nothing is persisted), no report/trades retrieval endpoints, no
  sensitivity/batch ergonomics beyond `run_batch`; the catalog is a static
  OpenAPI snapshot (`tools/mcp_tool_catalog.py` → `crates/market-mcp/contracts/
  market-openapi.json` + `fixtures/python-tools.json`, parity enforced by
  `crates/market-mcp/tests/tool_parity.rs`); `/run` is classified read-only
  (`crates/market-mcp/src/catalog.rs:23`).
- G9: Report numbers TradingView has that the engine does not compute yet: trade
  streaks, time patterns (entry hour/day/month), per-signal breakdown, run-up/
  drawdown period tables, capital-efficiency detail tables, gross (pre-commission)
  equity curve, drawdown duration/recovery stats.

## 3. Design decisions

- D1 — Restriction mechanism: enforce at BOTH engines' run entry (request
  validation: backtest settings require `kind == "strategy"`; language must be
  one of python/pine/rust) and keep the downstream fills/orders rejection as
  defense in depth. No new engine, no new strategy format.
- D2 — DEMO mock: keep, but only reachable in mock/demo mode (no backend),
  results stay labelled DEMO, and document it. (Default; override on request.)
- D3 — C-WP17 closure: remove `PINE_ONLY`, extend `ScriptSession` with the
  fill-group loop, and give hosts the intrabar feed (`BarInput::intrabar`) and
  currency rates (`BarInput::fx_rate`) for SDK runs. TradingView parity (R2/R4)
  requires these for every strategy language.
- D4 — Report structure: extend `Report`/`Summary` and the contract schema with
  the missing TradingView sections (streaks, time patterns, per-signal breakdown,
  run-up/drawdown periods, capital efficiency, gross curve, drawdown stats);
  restructure the Terminal panel to TradingView's Metrics/Trades/Properties
  layout. All/Long/Short columns become a display concern over `SideStats`.
- D5 — Language parity is enforced by an extended parity suite: every use-case
  vector exists as `.pine` + `.py` + `.rs` guest with one `expected.json`;
  identical fills and identical Strategy Report across the three languages is the
  acceptance test for R4.
- D6 — Run history: opt-in persistence (see Q1). When enabled, a run stores its
  settings, inputs, Summary and full report snapshot; list/get/compare endpoints
  and MCP tools derive from them. TradingView does not persist; this is a
  deliberate beyond-TV extension (R3/R8).
- D7 — Parameter sensitivity (see Q2): script-driven input grids through the
  existing `run-batch` endpoint — the same script runs multiple times, so R1 is
  honored. This is the "Strategy Lab" wave the backtest README deferred.
- D8 — Session semantics (see Q3): align SDK intraday sessions to the
  instrument's time zone like Pine, or keep UTC and document. Recommended:
  align, because R4 demands identical usage semantics.
- D9 — Error behavior and input-validation timing differences (G4) are kept and
  documented: SDKs raising actionable errors is the platform convention; Pine's
  silent-ignore is TradingView behavior. Parity means equal CAPABILITY, not equal
  failure modes.
- D10 — XLSX export (G6): client-side generation from the `ScriptResult` the
  Terminal already holds (no new endpoint); a minimal writer dependency is added
  if none exists in the workspace. (Default; override on request.)
- D11 — Forward testing: TradingView's forward testing maps to Joseph's
  activations (PAPER/SHADOW signal loops). Parity is delivered as documentation
  plus a report-panel link to the activation's live/paper results; no new engine.

## 4. Phases and tasks

Execution order is the phase order. Each task lists files, the test to write or
extend first, and the verification command. Annotations (R6) are part of every
task: each new/changed class and function gets a compact doc comment.

### Phase 1 — Restriction hardening (R1)

Task 1.1 Rust engine: reject backtest settings for non-strategy kinds.
- Modify: `crates/market-engine/src/scripts/mod.rs` (run path ~640-676),
  `crates/market-engine/src/api/scripts.rs` (217), request models.
- Behavior: a run whose `entry.kind != "strategy"` but which carries
  `initial_equity`, `commission_bps`, `slippage_bps`, `strategy_properties` or
  `strategy_settings` fails validation (422) with an actionable message. Keep
  `mod.rs:1100` as defense in depth.
- Test first: `crates/market-engine/tests/scripts_api.rs` — indicator run with
  strategy settings → 422; strategy run with settings → 200; alert run with
  settings → 422.
- Verify: `cargo test -p joseph-market-engine` (targeted test file).

Task 1.2 Language allowlist {python, pine, rust} — enforced at source (verified
2026-12-12; run-path guard intentionally not added).
- Finding: language is already constrained where scripts are created and run.
  Python: `ScriptLanguage = Literal["python", "pine"]` (scripts/models.py:45) +
  the importer (scripts/importer.py:72) reject other languages at save. Rust
  engine: strategies run via pine-host, the wasm runtime (`wasm.rs:197` sets
  `language: "rust"`) or the Python worker/docker — no runtime exists for any
  other language, so an invalid-language strategy cannot execute and cannot
  produce fills.
- The resolved run entry (`Resolved`, scripts/mod.rs:121-144) exposes no unified
  `language` field, so a run-path allowlist would be source-matching dead code.
  Decision: enforce at creation + runtime availability; no run-path guard.
- Test: existing run tests cover python/pine/rust strategies running; no new
  matrix test (an invalid-language script is not creatable through the API).

Task 1.3 Python engine: mirror Tasks 1.1-1.2.
- Modify: `joseph-market-engine/src/joseph/scripts/service.py` (run ~1768,
  `_strategy_overrides` ~455), routers as needed.
- Test: `joseph-market-engine/tests/integration/` script-run tests (settings +
  kind rejection; language matrix).
- Verify: `uv run pytest` (targeted files) in `joseph-market-engine/`.

Task 1.4 UI hardening.
- Audit + fix: `joseph-terminal/apps/web/src/features/strategy/strategy-panel.tsx`
  and `strategy-store.ts` ("Run backtest" only offers `kind == "strategy"`
  scripts); `apps/web/src/shell/python-editor.tsx` ("Run backtest" button only
  for strategy scripts).
- Test: vitest/Playwright assertions that non-strategy scripts cannot trigger a
  backtest from the panel.

Task 1.5 DEMO audit (D2).
- Verify the mock provider is reachable only in mock/demo mode; keep labels;
  record the finding for the docs task (Phase 5).
- Files: `joseph-terminal/packages/mock-provider/src/strategy/*`, composition
  wiring.

Phase 1 acceptance: no path produces simulated fills/orders/trades/equity except
a python/pine/rust strategy script; rejection tests green in both engines; MCP
parity test still passes (`crates/market-mcp/tests/tool_parity.rs`).

### Phase 2 — TradingView Strategy Tester parity (R2)

Task 2.1 Remove `PINE_ONLY` (G1/C-WP17), part 1 — engine.
- Modify: `crates/backtest/src/script.rs` (84-89 removal; `check_names` 210;
  `script_props` 244), `crates/backtest/README.md` ("Still open" section).
- Test: `crates/backtest` unit/script tests accept the four properties for SDK
  runs; unknown names still refused.

Task 2.2 Fill-group support in `ScriptSession` (C-WP17, part 2).
- Modify: `crates/backtest/src/session.rs`, `src/script.rs` (ScriptSession 669):
  expose the low-level fill-group loop from the README (begin_fill_bar /
  next_bar_fill_group / begin_close_fills / finish_fill_bar, `resume_fill_bar`
  for live bars) through the session the SDK hosts drive.
- Test: port `tests/order_fills.rs` cases as SDK-style sessions; identical fills.

Task 2.3 Host intrabar feed for SDK runs (C-WP17, part 3).
- Modify: run bundles in `crates/market-engine/src/scripts/mod.rs` and
  `joseph-market-engine/src/joseph/scripts/service.py`/`worker.py`; wire format
  `crates/script-sdk/src/wire.rs` (GuestInput) and
  `crates/script-runner` job plumbing; `BarInput::intrabar` population. When
  `use_bar_magnifier` is set, the host fetches the lower-timeframe bars (TradingView
  mapping: e.g. 60m for 1D, 30m for 4h) and passes them per chart bar.
- Test: a magnifier SDK run reproduces the Pine oracle results
  (`crates/backtest/tests/oracles/`).

Task 2.4 Currency and FX rates for SDK runs (C-WP17, part 4).
- Modify: `RunSettings`/`RunRequest` (`crates/backtest/src/script.rs:108-158`),
  host rate resolution (`BarInput::fx_rate`, previous daily close of the pair),
  both engines' bundles.
- Test: an SDK strategy with `currency` + rates matches the Pine result.

Task 2.5 SDK property surfaces.
- Modify: `joseph-market-engine/src/joseph_script/__init__.py` (STRATEGY_PROPERTIES
  315 — accept the four names), `.../scripts/worker.py` property plumbing;
  `crates/script-sdk/src/declare.rs` (`Declaration::property` accepts them);
  docs follow in Phase 5.
- Test: Python + Rust guests declaring `calc_on_order_fills`,
  `calc_on_every_tick`, `use_bar_magnifier`, `currency` run and verify.

Task 2.6 Report engine: missing TradingView numbers (G9).
- Modify: `crates/backtest/src/report.rs`, `src/outcome.rs`, `src/ledger.rs`;
  contract schema `joseph-terminal/packages/contracts/schemas/
  strategy-report.schema.json`.
- Add: streaks (winning/losing runs by count and amount), time patterns (entry
  hour/day-of-week/month buckets with win rates), per-signal (comment) profit/
  loss breakdown, run-up/drawdown period tables (alternating segments: duration,
  amount, % of initial capital), capital-efficiency detail tables (avg margin per
  trade, max margin, avg profit per unit margin, liquidated volume — extend what
  exists), gross (pre-commission) equity curve, drawdown duration and recovery
  statistics. All/Long/Short splits reuse `SideStats`.
- Test: `crates/backtest/tests/report.rs` hand-worked goldens for every new
  field; contract validation via `crates/pine-host/tests/report_contract.rs`.

Task 2.7 Verify the unverified metrics (G7).
- For each README "Unverified" formula (Sharpe/Sortino with `risk_free_rate`,
  buy-and-hold basis, account size required, margin efficiency, intrabar
  run-up, cash sizing, percent-of-equity with per-contract/per-order commission,
  trailing-stop activation): derive expectations from TradingView's published
  formulas and the existing oracles, add golden scenarios, and mark the README
  items verified (or corrected).
- Test: new/extended goldens in `crates/backtest/tests/report.rs`.

Task 2.8 Terminal report UI to the TradingView layout (G5).
- Modify: `joseph-terminal/apps/web/src/features/strategy/` (strategy-report-panel,
  report-model, equity-chart/equity-model, strategy-properties-dialog,
  strategy-store), `apps/web/src/styles/shell.css`, execution marks for
  scroll-to-trade.
- Build: Metrics tab with the five sections (Key stats; Return details with
  Overview/Returns/Benchmarking/Risk-adjusted; Trades analysis with distribution
  histogram + winners/losers donut + streaks + time patterns; Equity run-ups and
  drawdowns; Capital efficiency), All/Long/Short column switch, sub-tabs; Trades
  tab with TradingView's columns (Trade #, Type, Signal, Date and time, Price,
  Size, Return %, Favorable/Adverse excursion, Cumulative P&L, Duration), column
  setup, sorting, CSV download; Properties tab (date range, symbol info, inputs,
  properties); header controls: testing period (from_ms/to_ms), initial capital
  and account currency, deep-backtest toggle (magnifier), buy-and-hold overlay;
  hover tooltip + click-to-scroll-to-trade on the equity chart.
- Test: vitest for report-model computations; Playwright specs for tabs, column
  setup, controls, export.

Task 2.9 Exports (G6, D10).
- Add client-side XLSX export (all report tabs incl. Properties, matching
  TradingView's export) beside the existing CSV (`report-model.ts` tradesCsv/
  metricsCsv); minimal writer dependency if none exists in the workspace.
- Test: Playwright download assertions; unit tests for the writer.

Phase 2 acceptance: the TradingView checklist in Appendix A is fully covered;
SDK strategies honor the four previously Pine-only properties with fills
identical to Pine equivalents (parity suite); report goldens green; Terminal
tests green.

### Phase 3 — Three-language usage parity (R4)

Task 3.1 Rust: requests and multi-timeframe (G3).
- Modify: `crates/script-sdk/src/declare.rs` (request declarations mirroring
  Python `REQUESTS`/`Request`), `src/context.rs` (request/intrabars/closed_bar/
  period/extra_series), `src/wire.rs` (requested series in GuestInput/RunResult),
  `crates/market-engine/src/scripts/wasm.rs` (host fetches requested series),
  `crates/script-runner`.
- Test: parity vector using `request()` (e.g. an HTF filter) across all three
  languages.

Task 3.2 Rust: full visual API (G3).
- Modify: `crates/script-sdk/src/context.rs` + wire plot kinds: plotshape,
  plotchar, plotarrow, plotcandle, plotbar, hline, bgcolor, barcolor, fill,
  linefill, line, polyline, box, label, table, alertcondition — mirroring the
  Python worker's set and Pine's draw natives.
- Test: guest plot output matches Python/Pine plot records in parity vectors.

Task 3.3 Python: full reader set (G2/G4).
- Modify: `crates/backtest-py/src/python.rs` (readers),
  `joseph-market-engine/src/joseph/scripts/worker.py` (`StrategyOrders` 204):
  add the Pine-named aggregates — avg_trade(_percent), avg_winning_trade
  (_percent), avg_losing_trade(_percent), grossprofit(_percent),
  grossloss(_percent), wintrades, losstrades, eventrades, max_runup(_percent),
  margin_liquidation_price, max_contracts_held_all/long/short,
  position_entry_name, account_currency, convert_to_account/symbol,
  default_entry_qty, and the indexed `closedtrades.*`/`opentrades.*` accessors.
- Test: reader parity vectors (values equal the Pine variables).

Task 3.4 Rust: Pine-named reader set (G2).
- Modify: `crates/script-sdk/src/context.rs` (`Orders` 770): the same named
  aggregates computed from the raw `Broker` (keep `broker()` for power users).
- Test: shared reader parity vectors.

Task 3.5 Order-level parameters (G2).
- Modify: `crates/backtest/src/strategy.rs` (EntryArgs/ExitArgs/CloseArgs/
  CloseAllArgs: `when`, `alert_message`, `disable_alert`, `alert_profit`,
  `alert_loss`, `alert_trailing`), Python `StrategyOrders`, Rust `Orders`,
  alert placeholder plumbing (`{{strategy.*}}`), Pine parity (already has them).
- Test: order-alert parity vectors; fills unchanged when alerts fire.

Task 3.6 Input parity (G4).
- Modify: Python `Input` (`joseph_script/__init__.py:39`) and Rust `Input`
  (`crates/script-sdk/src/declare.rs`): typed kinds (source/timeframe/session/
  symbol/text_area/enum/price/time/color equivalents) and UI params (confirm,
  inline, display, active); catalog/dialog plumbing where needed.
- Test: declaration parity vectors; Terminal dialogs render the new fields.

Task 3.7 Original-API `cancel()` in Python (G4).
- Modify: `worker.py` Context (mirror Rust `StrategyContext::cancel()` 715).
- Test: cancel vector in the parity suite.

Task 3.8 Session semantics (D8, Q3).
- Modify: `crates/backtest/src/script.rs` (`new_sessions` 293), Python
  `worker.py` `_start`/session handling, run settings (instrument time zone).
- Test: intraday risk-rule vectors identical across languages.

Task 3.9 Parity suite expansion (D5) — the acceptance mechanism for R4.
- Modify: `crates/script-runner/tests/parity/` (vectors + `generate.py` +
  `expected.json`), `crates/script-runner/tests/strategy_parity.rs`, guest
  workspace `crates/script-sdk/guests/`.
- Vectors (each `.pine` + `.py` + `.rs`): market/limit/stop/stop-limit entries;
  profit/loss/trailing exits; qty_percent partial exits; OCA groups; pyramiding;
  reversals; netting via strategy.order; FIFO/ANY close rules; all commission
  types; all sizing types; every risk rule; inputs + properties; plots;
  requests; calc_on_order_fills; currency.
- Verify: `cargo test -p joseph-script-runner` parity tests; guests rebuilt with
  the pinned toolchain.

Phase 3 acceptance: every vector produces identical fills and identical Strategy
Report in all three languages; documented differences are only D9 (error
behavior, validation timing).

### Phase 4 — Beyond TradingView + MCP coverage (R3, R8)

Task 4.1 Run history persistence (D6, Q1).
- Migrations: `backtest_runs` in `joseph-market-engine/src/joseph/platform/
  migrations/{sqlite,postgresql}/` (next number) + Rust mirror
  (`crates/market-store`, `crates/schema-migrations`); columns: run id, tenant,
  script id + version, language, instrument, timeframe, range, settings JSON,
  inputs JSON, Summary JSON, report snapshot JSON, created_at.
- API: opt-in `persist` flag on the run request (or service config);
  `GET /v1/backtests` (list), `GET /v1/backtests/{run_id}` (report),
  `DELETE /v1/backtests/{run_id}` in BOTH engines; OpenAPI export.
- Test: persistence tests in both engines; MCP tool parity regenerated.

Task 4.2 Monte Carlo / bootstrap analytics.
- Engine (`crates/backtest/src/report.rs` or a new `analytics.rs`): trade-order
  permutation (default 1000 draws) → equity fan-chart bands (P5/P50/P95), final
  equity distribution, max-drawdown distribution, risk of ruin.
- Report fields + contract + Terminal fan chart; golden tests with fixed seeds.

Task 4.3 Rolling-window metrics.
- Rolling Sharpe/Sortino/win-rate/net-profit series (configurable window in
  trades or bars); report series + Terminal multi-line chart.

Task 4.4 Seasonality analytics.
- Monthly/yearly P&L heatmap data, weekday P&L bars, entry-time vs outcome
  cross-tab; Terminal calendar-heatmap component.

Task 4.5 Trade-outcome analytics.
- Duration histogram; MAE/MFE scatter with exit-efficiency markers; exposure /
  time-in-market series; VaR/CVaR on trade returns and equity; recovery factor;
  pain index; ulcer index. Terminal charts for each.

Task 4.6 Benchmarks beyond buy-and-hold.
- Optional benchmark symbol per run (fetched like REQUESTS); alpha/beta/
  information ratio; comparison chart.

Task 4.7 Parameter sensitivity (D7, Q2).
- Input-grid sweeps through the existing `POST /v1/scripts/run-batch` (the same
  script, different inputs — R1 honored); heatmap UI (net profit / Sharpe /
  drawdown per parameter pair); result caching via run history (4.1).

Task 4.8 History and comparison UI.
- Terminal: past-runs list, open a stored report, compare N runs side by side
  (parameter diff + metrics table + equity overlay).

Task 4.9 MCP coverage audit and regeneration (R8).
- Ensure every backtest capability is MCP-reachable: run, batch/sweep, report
  retrieval (inline + stored), trades/CSV export, history list/get/compare,
  sensitivity. Regenerate `tools/mcp_tool_catalog.py` outputs
  (`crates/market-mcp/contracts/market-openapi.json`,
  `crates/market-mcp/fixtures/python-tools.json`), pass
  `crates/market-mcp/tests/tool_parity.rs`; revisit the `/run` read-only
  classification only if persistence changes `/run` semantics (D6 keeps it
  opt-in, so it should not).
- Document the tool surface in `docs/PYTHON_SCRIPTS_AND_MCP.md`.

Phase 4 acceptance: every new statistic has an engine computation with golden
tests, a Terminal chart, and an MCP-reachable path; docs updated.

### Phase 5 — Docs, contracts, gates (R6, R7)

Task 5.1 ADRs.
- New ADR: backtests only from strategy scripts (R1 mechanism); three-language
  usage parity enforced by the parity suite (D5); MCP backtest coverage (R8).
  Amend ADR 0010 (properties, sessions, parity); reference ADR 0005 as history.

Task 5.2 Scripting docs.
- `docs/scripting/STRATEGIES.md` (property table without PINE_ONLY, new order
  parameters, session semantics, reader set), `RUST_SCRIPTS.md` (requests,
  visuals, readers, cancel), `PINE_SCRIPTS.md` (any order-alert changes),
  `README.md` (overview + the restriction).

Task 5.3 Platform docs.
- `docs/FEATURE_STATUS.md` (Strategies and alerts row), `docs/USER_MANUAL.md`
  (Strategy Tester section: tabs, controls, exports, history, sensitivity),
  `docs/DESIGN_DECISIONS.md` if the decisions warrant it,
  `docs/PYTHON_SCRIPTS_AND_MCP.md` (MCP tool surface).

Task 5.4 Contracts and generated artifacts.
- Regenerate: OpenAPI snapshots, `strategy-report.schema.json` extensions,
  contracts validators, MCP fixtures; validate with `report_contract.rs`.

Task 5.5 Gates and evidence.
- `make test`, `make lint`, `make typecheck`; gitleaks; isolated reruns for any
  load-sensitive failures; record evidence (append a dated section to this plan
  or `docs/migration/OPENTERN_RUST_BASELINE.md` as appropriate).

## 5. Test strategy

- Unit/golden: `crates/backtest/tests/*` (engine, report, oracles) for every new
  computation; hand-worked goldens first, implementation second.
- Parity: the expanded `crates/script-runner/tests/parity/` suite is the
  acceptance gate for R2 (usage) and R4 (language parity): identical fills and
  identical Strategy Report across `.pine`, `.py`, `.rs`.
- Host verification: every SDK run still passes `verify_run`/`verify` — the
  restriction and property changes must not weaken it.
- Service tests: both engines' script-run suites (rejection paths, language
  matrix, persistence when enabled).
- MCP: `tool_parity.rs` against regenerated fixtures.
- Terminal: vitest for report computations; Playwright for tabs/controls/
  exports; existing strategy specs extended, not rewritten.
- Flake policy: timing/load-sensitive tests are rerun in isolation before being
  judged (the machine never idles — basalt).

## 6. Documentation update checklist (R7)

- docs/scripting/STRATEGIES.md, RUST_SCRIPTS.md, PINE_SCRIPTS.md, README.md
- docs/FEATURE_STATUS.md, docs/USER_MANUAL.md, docs/PYTHON_SCRIPTS_AND_MCP.md
- docs/adr/: new ADRs + amendment to 0010
- crates/backtest/README.md (PINE_ONLY removal, new report fields, verified
  metrics)
- docs/migration/OPENTERN_RUST_BASELINE.md (evidence section for the wave)

## 7. Risks and open questions

- Q1 (D6): run-history persistence — opt-in `persist` + list/get/compare + MCP
  tools? Recommended YES (needed for comparison and sensitivity ergonomics);
  adds a migration and storage.
- Q2 (D7): parameter-sensitivity sweeps — include? Recommended YES (script-driven
  via run-batch, so R1 is honored; this is the deferred "Strategy Lab" wave).
- Q3 (D8): align SDK intraday sessions to the instrument time zone (Pine
  behavior)? Recommended YES for R4 parity; changes intraday risk-rule behavior
  for existing SDK strategies (migration note).
- Q4 (D2, default): keep the DEMO mock (labelled, demo-mode only)? Recommended
  KEEP with the audit in Task 1.5.
- Q5 (D10, default): client-side XLSX export with a minimal dependency?
  Recommended YES.
- Risk: Task 2.3 (host intrabar feed) touches both engines' data paths — the
  largest Phase 2 item; sequence it after 2.1/2.2 land.
- Risk: report-schema extensions ripple into the contracts, the Terminal and MCP
  fixtures — regenerate everything in one pass per phase, never hand-resolve.
- Risk: the parity suite expansion (3.9) grows `expected.json` significantly —
  generate, review, and commit it as a generated artifact.
- Scale honesty: this is a multi-phase program (engine, two services, Terminal,
  MCP, docs). Phases 1-2 deliver the restriction and TradingView parity; Phase 3
  delivers language parity; Phase 4 delivers the beyond-TV analytics and MCP
  coverage; each phase ends green with its own evidence.

## Appendix A — TradingView Strategy Tester checklist

Source: TradingView Pine strategies docs + Help Center (retrieved 2026-12-12).

| TradingView feature | Joseph today | Phase/Task |
| --- | --- | --- |
| strategy() properties: initial_capital, currency, order size (fixed/cash/percent_of_equity), pyramiding, commission (percent/cash_per_contract/cash_per_order), fill-limits assumption, slippage, margin_long/short, process_orders_on_close, risk_free_rate | engine supports all; SDK refuses currency (G1) | 2.1-2.5 |
| calc_on_order_fills / calc_on_every_tick | Pine only (G1) | 2.1-2.5 |
| use_bar_magnifier (deep backtesting) | Pine only; hosts need intrabar feed (G1) | 2.3 |
| Forward testing | activations (PAPER/SHADOW) — map + link (D11) | 5.3 (docs) + 2.8 (panel link) |
| Fill rules (next bar, intrabar path, order types, gaps, slippage) | done (crates/backtest tests/oracles) | — |
| Metrics: Key stats (total P&L, max DD, % profitable, profit factor; equity/B&H/excursions/run-up charts) | partial (overview tab) | 2.6, 2.8 |
| Metrics: Return details (profit structure, benchmarking, returns All/Long/Short, risk-adjusted Sharpe/Sortino) | partial | 2.6, 2.8 |
| Metrics: Trades analysis (distribution histogram, donut, streaks, time patterns, details) | partial; streaks/time patterns missing (G9) | 2.6, 2.8 |
| Metrics: Equity run-ups and drawdowns (periods tables, comparisons) | partial (G9) | 2.6, 2.8 |
| Metrics: Capital efficiency (margin usage chart, CAGR, min account size, margin-call stats) | partial (G9) | 2.6, 2.8 |
| All/Long/Short columns | engine SideStats exist; UI lacks switch | 2.8 |
| Trades tab: columns, column setup, sorting, CSV, show-on-chart | partial (list tab, CSV, marks) | 2.8 |
| Properties tab (date range, symbol info, inputs, properties) | exists (dialog) | 2.8 |
| Testing-period selector, capital/currency controls, deep-backtest toggle | missing in panel (G5) | 2.8 |
| XLSX export | missing (CSV only) | 2.9 |
| strategy.* query built-ins inside scripts | Pine 35 variables; SDK partial (G2) | 3.3-3.4 |
| Order-level when/alert_message/disable_alert/alert_* | Pine only (G2) | 3.5 |
| input.* kinds and UI params | Pine only (G4) | 3.6 |
| 9000-trade limit vs deep mode | Joseph keeps all trades — document | 5.2 |
| Publications compact report | out of scope (no publication system) — note in docs | 5.3 |

## Appendix B — Verification on 2026-12-14 (backtest redesign wave)

The whole wave (Phases 1–5; 33 commits from the plan-doc commit `728275b`
through the Phase 5 docs commit `2942ef6`) passed every offline gate on the
development host:

| Gate | Result |
| --- | --- |
| `make test-python` | 2576 + 1054 + 6 passed, 85 skipped, 0 failed |
| `make test-terminal` | 191 files / 1670 tests passed; contract, boundary/architecture, secret and license checks passed |
| `make test-system` | 141 passed (both engines booted) |
| `make lint` / `make typecheck` | 0 / 0 |
| `cargo fmt --all --check` | 0 |
| `cargo test` (backtest, market-engine, pine, pine-host, script-runner, market-mcp) | 70 suites ok, 0 failed — parity suite, report contract and MCP tool parity included |
| Goldens (`tools/market_v1_goldens.py --check`) | 0 — every case matches on both hosts |
| `export_openapi.py --check` (both engines), `make contracts`, MCP catalog regeneration | no drift |

`make test-e2e` (Playwright) could not run on this host: Chromium needs
`libasound.so.2`, which is absent and cannot be installed without sudo. The
E2E tier stays as CI defines it. No load-sensitive failure occurred in this
run, so no isolated reruns were needed; the two heavy terminal tests that
timed out under the 191-worker load during the wave pass in isolation
(flake policy, §5).

Delivered: backtests only from Rust, Python or Pine strategy scripts
([ADR 0012](../adr/0012-strategy-backtests-from-strategy-scripts.md));
TradingView Strategy Tester parity enforced by the three-language parity
suite; the analytics beyond TradingView (Monte Carlo fan chart, rolling
windows, seasonality, trade outcomes, benchmark comparison) with engine
computations, golden tests and Terminal charts; the opt-in run history
with side-by-side comparison and parameter sweeps; and full MCP
reachability.