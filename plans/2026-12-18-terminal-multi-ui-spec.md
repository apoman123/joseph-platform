# Joseph Terminal — Multi-Instrument Backtest UI: implementation spec

Spec for Task 10 of `plans/2026-12-18-multi-instrument-backtest-v1.md:40` (UI) against the
aggregate bundle contract in `crates/backtest-multi/src/bundle.rs` and its contract test
`crates/backtest-multi/tests/bundle_contract.rs:87-107`. Read-only research document: no code
changed. Every claim cites a file:line actually read in this repo (WSL
`/home/apoman123/joseph-platform`).

Legend: **TM** = `joseph-terminal/`, **ME** = `joseph-market-engine/`, **CR** = `crates/`.

## 0. Grounding: how the pieces work today

- **Feature model.** Features are `WebFeature`s (manifest + `activate(ctx)` disposer) composed in
  `TM/apps/web/src/composition/features.ts:79-88` (`extensionFeatures()`), registered through
  `packages/feature-registry` (`TM/packages/feature-registry/src/types.ts:77-104` manifest,
  `:30-39` UI slots `side-panel`/`bottom-panel`, `:411-448` `FeatureContext` with scoped
  `clients`, `slots`, `commands`, `events`, `settings`, `notifier`). Slot contributions are
  `{id, title, order, icon, view}` (`registries.ts:316-348`). The strategy feature contributes
  `side-panel` id `strategy` order 30 and `bottom-panel` id `strategy.report` order 50
  (`TM/apps/web/src/features/strategy/index.ts:26-86`); the analytics feature contributes
  `bottom-panel` order 55 (`TM/apps/web/src/features/backtest-analytics/backtest-analytics-feature.tsx:33-88`).
- **Single-instrument backtest flow.** `StrategyPanel` tabs are inputs/backtest/history/activate/
  signals/source (`strategy-panel.tsx:54-55,161-183`). The Backtest tab holds the script select,
  timeframe, closed-bars input (`strategy-panel.tsx:101-160`), a Properties fieldset (initial
  capital, commission bps, slippage bps; `:490-539`), the Run backtest button (`:541-548`),
  results, and the `SweepSection` (`:631-639`). The controller calls
  `client.backtestStrategy(script_id, {instrument_id, tf, limit, inputs, initial_equity,
  commission_bps, slippage_bps, ...runFieldsOf(settings)})` (`strategy-store.ts:366-386`).
- **Strategy properties + backtest range (must be reused).** `StrategyPropertiesDialog`
  (`strategy-properties-dialog.tsx:38-52` props: name, settings, used, onApply, onClose) renders
  capital/order-size/costs/margin/recalc/fills fieldsets and the **Backtest range (UTC)**
  From/To `datetime-local` inputs (`:208-246`). All form logic lives in `strategy-properties.ts`:
  `PropertiesForm` (`:112-122`), `formOf` (`:131-147`), `formProblems` (`:176-210`, includes the
  range-end-after-start check `:206-208`), `settingsOf` (`:219-240`), `runFieldsOf` →
  `{strategy_properties?, from_ms?, to_ms?}` (`:242-275`), `toDateInput`/`fromDateInput`
  (`:282-295`), `TRADINGVIEW_DEFAULTS` (`:70-85`), `CURRENCIES` (`:47-67`). User-visible
  behaviour is documented at `docs/USER_MANUAL.md:342`.
- **History.** `HistoryTab` lists `ctx.clients.strategy.listBacktestRuns()` rows newest first,
  opens a stored run via `controller.openSaved(run_id)` (→ `getBacktestRun`,
  `strategy-store.ts:460-467`), deletes, and compares up to `MAX_COMPARE` runs
  (`history-tab.tsx:49-241`). The Strategy Report reaches a stored run through the
  `saved:<run_id>` report source (`report-sources.ts:28-47,94-151`; panel picker selects it at
  `strategy-report-panel.tsx:235-239`, picker aria-label `Report strategy` `:342`). This is the
  existing deep-link mechanism the per-symbol tab must reuse.
- **Bundle-driven panel precedent.** `features/backtest-analytics` is the repo's existing
  "render a frozen JSON bundle" feature: a runtime gate `parseAnalyticsBundle`
  (`contract.ts:291`), a single fetch seam `AnalyticsSource` with a mock-fixture source and an
  engine HTTP source (`data-source.ts:23-47,82-114`), fixture `fixtures/mock-bundle.json`, and
  hand-written SVG charts (`charts/equity-chart.tsx`, `charts/heatmap-chart.tsx`).
- **Picker primitives.** Cross-venue symbol search already exists in the shell:
  `instrument-selector.tsx:8-20` (asset-class tabs, venue filter, name search over exact-venue
  instruments) backed by `MarketDataClient.listInstruments(query: InstrumentQuery)` with
  `{venue, marketType, q, limit, prefer}` (`packages/contracts/src/client/ports.ts:170-183,240`).
  Asset-group/venue mapping helpers live in `shell/markets.ts:28-55` (`MarketGroup`,
  `MARKET_GROUPS`, `GROUP_VENUES`, `searchRank`). Instrument ids are
  `{venue}:{market_type}:{symbol}` with the venue list in `contracts/src/identity.ts:23-24,73-114`.
- **Watchlist import.** `WatchlistsClient.list()` (`ports.ts:284-330`) and the watchlist feature
  publish the open list on the typed event `watchlist.active` `{watchlistId, name,
  instrumentIds}` (`feature-registry/src/types.ts:253-258,296-303`; emitted at
  `features/watchlist/index.ts:148-155`). Section instruments flatten via `instrumentsOf`
  (`features/watchlist/sections.ts`).
- **Job progress precedent.** The screener polls a job with `SCREEN_POLL_MS = 1000`, latest
  submission wins, cancel keeps rows (`features/screener/use-screen-job.ts:18-90`); `ScreenJob`
  carries `status pending|running|complete|failed|cancelled`, `total`, `scanned`, `unavailable`,
  `errors` (`contracts/src/generated/contracts.ts:5806-5830`). Multi-run progress should mirror
  this shape (plan Task 9 runs long batches as jobs, `plans/...-v1.md:38`).
- **Heatmap/chart primitives available.** Plain-DOM-grid diverging heatmap:
  `features/backtest-analytics/charts/heatmap-chart.tsx:8-14` ("Plain DOM grid, no SVG needed");
  inline-background cell colouring: `features/strategy/sweep.tsx:131` and
  `seasonality.tsx:62-69`; SVG equity chart with zoom/tooltip: `features/strategy/equity-chart.tsx`
  + `equity-model.ts`; generic SVG helpers (`polyline`, `ticks`, `xAt`, `yScale`):
  `features/backtest-analytics/chart-model.ts` used by `charts/equity-chart.tsx:1-50`.
- **Testing tiers.** Vitest projects `packages` (jsdom), `web` (jsdom), `architecture` (node)
  (`TM/vitest.config.ts:14-45`); component tests use `createFakeContext`/`renderFeature`
  (`features/trading/testing/fake-context.tsx:1-50`) with `data-testid` conventions
  (`history.test.tsx:39-58`); contract fixtures are validated by ajv in
  `packages/contracts/tests/fixtures.test.ts:16-48` **and** by Python in
  `ME/tests/contract/test_shared_fixtures.py:19-47` (same `packages/contracts/fixtures/`
  directory); Playwright DEMO e2e specs live in `TM/apps/web/e2e/*.spec.ts` with helpers
  `loadTerminal`/`openPanel` (`e2e/trading-helpers.ts:22-30`; see `e2e/strategy-report.spec.ts`).
  Generated types come from `packages/contracts/schemas/*.schema.json` via `pnpm contracts:gen`
  (`packages/contracts/scripts/generate-types.mjs:8-30`; `$defs` names must be unique across
  files). Boundary rules: packages stay framework-free, features never import the chart library
  (`TM/.dependency-cruiser.cjs:17-110`); cross-feature imports inside `apps/web/src/features`
  are established (strategy imports `../trading/ui/primitives`, `strategy-panel.tsx:34`).
- **DEMO obligations.** `composition/features.test.ts:24-44` requires every composed feature to
  activate in DEMO mode; DEMO clients are seeded in `packages/mock-provider` (e.g. the strategy
  demo client seeds three run-history rows, `demo-strategy-client.ts:258-285,316-344`).

## 1. Component tree

One new feature, `MULTI_BACKTEST_FEATURE` (id `multi-backtest`, owner `terminal-strategy`,
`requiredCapabilities: ['strategy']`, `permissions: ['strategy:read','strategy:write']`,
`settingsSchemaVersion: 1`, `contractVersion: 1`, removal notes: stored multi-runs stay on the
server), registered in `extensionFeatures()` after `STRATEGY_FEATURE`
(`composition/features.ts:79-88`). It contributes a `side-panel` tab ("Multi backtest", order 35)
and a `bottom-panel` view ("Multi Report", order 52 — between `strategy.report` 50 and
`backtest-analytics` 55). It imports shared pieces from `../strategy/*` and `../trading/ui/*`
(per the existing cross-feature import convention).

```
MULTI_BACKTEST_FEATURE  (features/multi-backtest/index.ts)
│
├── SidePanel  "Multi backtest"  (MultiBacktestPanel)
│   ├── ScriptBar — strategy-script select (reuse catalog via ctx.clients.strategy
│   │   .listStrategyScripts, same optgroup layout as strategy-panel.tsx:101-128),
│   │   Timeframe select + Closed-bars input (TIMEFRAMES; clamp 50–2000 like
│   │   strategy-store.ts:345-347)
│   ├── InstrumentPicker (instrument-picker.tsx)
│   │   ├── SearchBox — debounced MarketDataClient.listInstruments({q, venue?, marketType?,
│   │   │   prefer}) (ports.ts:170-183); rows show canonical id, venue badge, highlights
│   │   ├── GroupTabs + VenueFilter — MARKET_GROUPS/GROUP_VENUES from shell/markets.ts:28-55
│   │   │   (asset-class tabs: Crypto / RWA / TW / US / India / Bonds & rates)
│   │   ├── PresetGroupChips — ctx.clients.multi.listInstrumentGroups(); chips per preset
│   │   │   (crypto-majors, crypto-top-n, sp500, us-equities, tw-equities, perps,
│   │   │   treasury-rates — CR/instrument-groups/src/groups.rs:166-178); crypto-top-n chip
│   │   │   gets a top_n number input (optional top_n, CR/instrument-groups/src/request.rs:28);
│   │   │   clicking resolves via GET /v1/instrument-groups/{id}/instruments?top_n=… and adds
│   │   │   members, labelling the resolution timestamp (resolved_at_ms,
│   │   │   CR/instrument-groups/src/resolver.rs:38-59)
│   │   ├── WatchlistImportMenu — ctx.clients.watchlists.list(); choose a list → append
│   │   │   instrumentsOf(list) (dedupe by instrument_id)
│   │   └── SelectionList — selected instruments as removable rows (checkbox list semantics,
│   │       venue-scoped ids never merged; count badge)
│   ├── LaunchControls (multi-launch.tsx)
│   │   ├── PropertiesButton → reuse StrategyPropertiesDialog
│   │   │   (features/strategy/strategy-properties-dialog.tsx:38-52) with formOf/settingsOf/
│   │   │   formProblems and runFieldsOf (strategy-properties.ts:131-147,219-240,259-275) —
│   │   │   gives capital/costs/margin + the Backtest range (UTC) From/To controls
│   │   │   (strategy-properties-dialog.tsx:208-246; docs/USER_MANUAL.md:342) for free
│   │   ├── KeepInHistory checkbox (persist semantics like sweep.tsx:235,376)
│   │   └── Run multi-backtest button → ctx.clients.multi.launchMultiRun({script_id, version?,
│   │       tf, instrument_ids | group_ids | watchlist_id, top_n?, limit?, inputs?,
│   │       strategy_properties?, from_ms?, to_ms?, persist?}) (Task 9 route; see §3.3)
│   ├── MultiProgressView (multi-progress.tsx) — polls GET /v1/backtests/multi/{run_id} at
│   │   1 s like use-screen-job.ts:18-90; overall progress (done/total), per-instrument rows
│   │   (pending | running | complete | failed + error text), Cancel button; a failed
│   │   instrument shows an error row, never a crash (plan verification, :50)
│   └── MultiHistoryList (multi-history.tsx) — listMultiRuns() rows: created, script, N
│       instruments, status, headline net_pnl; Open report / Delete
│       (mirrors history-tab.tsx:163-231 row layout and testids)
│
└── BottomPanel  "Multi Report"  (MultiReportPanel, multi-report-panel.tsx)
    ├── SourcePicker — recent multi-runs / the opened run (pattern: strategy-report-panel.tsx
    │   :342 picker; sources from listMultiRuns + getMultiRun)
    ├── SummaryTab
    │   ├── HeadlineTiles — bundle.headline (net_pnl, trades, wins/losses, win_rate,
    │   │   profit_factor, avg_win/avg_loss, best/worst_trade, max_drawdown, sharpe, sortino,
    │   │   volatility, cagr, instruments)
    │   ├── PooledEquityChart — SVG line, reuse equity-model helpers / chart-model.ts
    │   │   (⚠ the bundle carries no pooled-equity series today — see §3.4)
    │   ├── LeaderboardTable — bundle.leaderboard (metric × best/worst {instrument_id, value})
    │   ├── PerSymbolTable — bundle.per_symbol, sortable columns, paginated
    │   │   (TRADE_PAGE precedent strategy-report-panel.tsx:145); each row's "Open report"
    │   │   deep-links the instrument's stored single run (§2, Per-symbol tab)
    │   ├── ContributionsTables — bundle.contributions.symbols/.sectors/.venues
    │   ├── BreakdownTables — bundle.breakdown.by_asset_class/.by_venue/.by_market_type and
    │   │   daily/weekly/monthly/yearly P&L bars (key formats CR/…/breakdown.rs:95-101)
    │   ├── CorrelationHeatmap — DOM grid (heatmap-chart.tsx pattern), labels = bundle.correlation
    │   │   .labels, diverging ±1 scale via cellColor (sweep.tsx:131 pattern), sticky header
    │   │   row + scroll; shows average_pairwise and diversification_score
    │   ├── TagsTables — bundle.tags.by_exit_reason/.by_direction
    │   ├── ExposureSection — bundle.exposure.per_instrument (time-in-market bars) +
    │   │   .concurrent tiles
    │   ├── OpenTradesTable — bundle.open_trades
    │   └── DrawdownSection — bundle.drawdown.pooled_max_drawdown, pooled_episodes table,
    │       per_instrument_max_drawdown bars
    └── PerSymbolTab — bundle.per_symbol rows; per row: net_pnl, trades, win_rate,
        profit_factor, max_drawdown, sharpe + **Open report** (deep link) and **Show on chart**
        (ctx.select({instrumentId})) buttons
```

### Cross-feature navigation (deep links)

Two typed events are added to `TerminalEventMap`
(`packages/feature-registry/src/types.ts:197-266`, following the `watchlist.active` precedent):

1. `'multi-backtest.openReport': {runId: string}` — emitted by the strategy `HistoryTab` (new
   "Multi runs" section) and by any surface listing multi-runs; the multi feature subscribes,
   fetches the run and shows the Multi Report panel via the `shell.showPanel` command
   (`shell/shell-features.ts:123`; used e.g. `strategy-panel.tsx:472-476`).
2. `'strategy.openSavedRun': {runId: string; instrumentId?: string}` — emitted by the Multi
   Report per-symbol row's *Open report*; the strategy feature subscribes in `activate()`, calls
   `controller.openSaved(runId)` (`strategy-store.ts:460-467`) and shows `strategy.report`. The
   stored-run report source already renders it exactly like a fresh report
   (`report-sources.ts:56-81,136-149`; proven by `history.test.tsx:132-152`). Degradation: when
   the multi-run stored no per-run id for an instrument, the button falls back to
   `ctx.select({instrumentId})` (open the instrument on the chart).

Commands remain the escape hatch for panel visibility; no hotkey bindings are added in v1.
## 2. Contract and type additions

### 2.1 `packages/contracts` — new schema file `schemas/backtest-multi.schema.json`

Types are generated from JSON Schema (`scripts/generate-types.mjs:8-30`; `pnpm contracts:gen`,
CI runs `contracts:check`). `$defs` names must be unique across all schema files. Field names
below mirror `crates/backtest-multi/src/bundle.rs` **exactly** (snake_case, as emitted):

**`MultiBundle`** — the 11 top-level sections (`bundle.rs:67-79`, pinned by
`tests/bundle_contract.rs:91-105`):

| Section | Shape (exact field names) | Source |
|---|---|---|
| `meta` | pass-through JSON object (whatever the request carried, e.g. `run_id`) | `bundle.rs:52,68` |
| `headline` | `instruments`, `net_pnl`, `trades`, `wins`, `losses`, `win_rate`, `profit_factor`, `avg_win`, `avg_loss`, `best_trade`, `worst_trade`, `max_drawdown`, `sharpe`, `sortino`, `volatility`, `cagr` | `bundle.rs:82-101` |
| `per_symbol` | array of `{instrument_id, venue, asset_class, market_type, net_pnl, trades, wins, losses, win_rate, profit_factor, avg_win, avg_loss, best_trade, worst_trade, max_consecutive_wins, max_consecutive_losses, max_drawdown, sharpe, sortino, volatility, cagr}` | `bundle.rs:103-127` |
| `leaderboard` | array of `{metric, best, worst}` where metric ∈ `net_pnl` \| `profit_factor` \| `sharpe` \| `max_drawdown` (`summary.rs:146-152`) and best/worst are `{instrument_id, value}` or `null` | `bundle.rs:129-142` |
| `correlation` | `{labels: string[], matrix: (number\|null)[][], average_pairwise, diversification_score}` | `bundle.rs:144-155` |
| `contributions` | `{symbols: [{instrument_id, asset_class, venue, net_pnl}], sectors: [{key, instruments, net_pnl}], venues: [{key, instruments, net_pnl}]}` | `bundle.rs:157-185` |
| `breakdown` | `{by_asset_class, by_venue, by_market_type: [{key, instruments, net_pnl, trades, wins, losses}], daily_pnl, weekly_pnl, monthly_pnl, yearly_pnl: [{key, pnl}]}`; keys `YYYY-MM-DD` (daily), ISO-Monday `YYYY-MM-DD` (weekly), `YYYY-MM`, `YYYY` | `bundle.rs:187-218`; `breakdown.rs:95-101` |
| `tags` | `{by_exit_reason, by_direction: [{tag, count, wins, losses, total_pnl, avg_pnl, win_rate}]}` | `bundle.rs:220-242` |
| `exposure` | `{per_instrument: [{instrument_id, time_in_market_ms, time_in_market_frac}], concurrent: {max_concurrent, avg_concurrent, time_with_any_position_ms}}` | `bundle.rs:244-261` |
| `open_trades` | `[{instrument_id, direction, entry_time_ms, entry_price, quantity, pnl, exit_reason}]` | `bundle.rs:263-273` |
| `drawdown` | `{pooled_max_drawdown, pooled_episodes: [{start, valley, end, days, max_drawdown, max_drawdown_99}], per_instrument_max_drawdown: [{instrument_id, max_drawdown}]}` | `bundle.rs:275-298` |

Numeric-null convention: every non-finite metric is emitted as JSON `null` (`bundle.rs:8-10,
32-35`) — schema types must be `number | null` throughout, and the runtime parser must render
`—` for nulls (existing `fixed()` helper pattern, `strategy-panel.tsx:383-387`).

Units to encode in schema descriptions (matters for rendering): `win_rate` and
`time_in_market_frac` are fractions 0–1 (`persymbol.rs:77-81`, `exposure.rs:28,68-76`);
pooled/per-symbol `max_drawdown`, `sharpe`-family and headline metrics are raw floats;
`pooled_episodes[].max_drawdown`/`max_drawdown_99` are **percent** (×100) per
`crates/backtest-analytics/src/series.rs:234-237`; `days` is inclusive of both endpoints
(`series.rs:237,246`).

**`MultiRun` / `MultiRunItem` / `MultiRunList`** (plan Task 9, `plans/...-v1.md:38`) — mirror
the existing `BacktestRun`/`BacktestRunItem`/`BacktestRunList` shapes
(`schemas/python-scripts.schema.json:691-884`; `contracts.ts:3702-3775`) with a run `kind` or a
separate definition: `run_id`, `script_id`, `version`, `language`, `timeframe`, `from_ms?`,
`to_ms?`, `created_at_ms`, `status` (`pending|running|complete|failed|cancelled` — mirroring
`ScreenJob.status`, `contracts.ts:5806-5830`), `instrument_ids` (or group refs + resolution
timestamps `resolved_at_ms`), `summary` (headline subset), per-instrument progress
(`scanned`/`total`/`errors` like `ScreenJob`), `run_ids` map instrument→stored single run (for
the per-symbol deep link), and `report` = the `MultiBundle`. Exact names land with Task 9; the
UI schema should be written against this shape and reconciled when the engine router exists.

**Group API types** (plan Task 6, `plans/...-v1.md:32`): `GET /v1/instrument-groups` →
`{groups: [{id, name, description, rule}]}` where ids are the preset constants
(`crypto-majors`, `crypto-top-n`, `sp500`, `us-equities`, `tw-equities`, `perps`,
`treasury-rates`, `groups.rs:166-178`) plus user groups; `GET
/v1/instrument-groups/{id}/instruments?top_n=…` → the resolver's resolution object
`{group_id, members: string[], resolved_at_ms, rule}` (`resolver.rs:38-59`, `request.rs:28`
for `top_n`). User-group CRUD is modelled on the watchlists router
(`ME/src/joseph/api/routers/watchlists.py:38-135`, models `ME/src/joseph/watchlists/models.py`)
— TS side reuses the `Watchlist`-shaped conventions (`contracts.ts:7520-7600`).

**Fixtures**: add `fixtures/backtest-multi.fixture.json` in the shared fixture format
(`{schema, definition, valid[], invalid[]}`, consumed by ajv in
`packages/contracts/tests/fixtures.test.ts:16-48` and by Python in
`ME/tests/contract/test_shared_fixtures.py:19-47`). Seed `valid` from the hand-built
two-instrument request in `crates/backtest-multi/tests/bundle_contract.rs:25-68` run through
`multi_bundle_json` so the fixture is the real Rust output, not a hand guess.

### 2.2 Client ports (`packages/contracts/src/client/ports.ts`) + HTTP client (`http.ts`)

New `MultiClient` port (or methods on `StrategyClient`; a separate port keeps the strategy
client's contract version untouched — recommend separate, added to `BackendClients`
(`ports.ts:780-802`) and wired in `composition/clients.ts:149-246`):

- `listInstrumentGroups(): Promise<InstrumentGroupList>` — `GET /v1/instrument-groups`
- `resolveGroup(groupId: string, topN?: number): Promise<GroupResolution>` —
  `GET /v1/instrument-groups/{id}/instruments`
- `launchMultiRun(input: MultiRunInput): Promise<MultiRun>` — `POST /v1/backtests/multi`
  (Task 9; job-style 202 like `script_jobs.py:35-103`)
- `multiRunStatus(runId): Promise<MultiRun>` — `GET /v1/backtests/multi/{run_id}`
- `listMultiRuns(): Promise<MultiRunList>` — `GET /v1/backtests/multi`
- `deleteMultiRun(runId): Promise<void>` — `DELETE /v1/backtests/multi/{run_id}`

HTTP implementations follow `HttpStrategyClient`'s `http.request(...)` pattern
(`http.ts:724,851-878`). DEMO implementation goes in `packages/mock-provider` (seed a couple of
completed multi-runs + a running one, mirroring `demo-strategy-client.ts:258-285`) so DEMO mode
and e2e work before Task 9 lands.

### 2.3 Runtime validation

Add `isMultiBundle(value): value is MultiBundle` to `contracts/src/validation.ts` (pattern:
`isStrategyReport`, `validation.ts:40-51`) driven by an ajv standalone validator for the new
schema, and a `parseMultiBundle`-style gate in the feature (pattern:
`backtest-analytics/contract.ts:291`) so a malformed payload surfaces as a contract error
instead of a broken render (`data-source.ts:50-58` `AnalyticsContractError` precedent).

### 2.4 Known contract gap: pooled equity series

The bundle emits **no pooled equity curve** — pooled equity is computed internally
(`transforms.rs:76-101`, forward-filled sum) but only its derived statistics reach the JSON
(`summary.rs:119-140`, `drawdown.rs:44-62`). The Summary tab's pooled-equity chart therefore
needs one of: (a) the engine attaches a `pooled_equity: [[time_ms, equity], ...]` series to
`meta` or a new section (small: one point per distinct bar time across the window), or (b) the
UI fetches each instrument's stored single run and sums curves client-side (N extra requests —
rejected for 50+ instruments). **Recommend (a)**; flag to the Task 8 owner. Until then the
chart renders from `meta` if present and shows an empty-state note otherwise.

## 3. File-by-file change list

Conventions: every new file carries the MIT license header (`SCRIPT_HEADER`, enforced by
`scripts/lint/license-header.mjs` via `licenses:check`), JSDoc on every export
(`eslint-plugin-jsdoc`), CSS modules per feature, `data-testid` hooks for tests.

### New — `apps/web/src/features/multi-backtest/`

| File | Purpose | Pattern source |
|---|---|---|
| `index.ts` | `MULTI_BACKTEST_FEATURE` manifest + `activate()` (slot contributions, event subscriptions, disposers) | `features/strategy/index.ts:26-86` |
| `multi-store.ts` | controller/state: selection, groups cache, launch, polling, opened run | `features/strategy/strategy-store.ts` |
| `instrument-picker.tsx` (+`.test.tsx`) | search/filters/chips/watchlist-import/multi-select | `shell/instrument-selector.tsx`, `features/watchlist/watchlist-panel.tsx` |
| `multi-launch.tsx` (+`.test.tsx`) | script bar, properties dialog reuse, range, persist, launch button | `strategy-panel.tsx:101-160,490-548`, `strategy-properties-dialog.tsx` |
| `multi-progress.tsx` (+`.test.tsx`) | polling hook + per-instrument status rows + cancel | `features/screener/use-screen-job.ts:18-90` |
| `multi-history.tsx` (+`.test.tsx`) | multi-run history rows | `strategy/history-tab.tsx:138-231` |
| `multi-report-panel.tsx` (+`.test.tsx`) | bottom-panel view, Summary/Per-symbol tabs, source picker | `strategy/strategy-report-panel.tsx` |
| `multi-report-model.ts` (+`.test.ts`) | pure bundle→rows/heatmap/series transforms, unit formatting | `strategy/report-model.ts`, `backtest-analytics/contract.ts` |
| `charts/pooled-equity-chart.tsx` | SVG pooled equity line | `backtest-analytics/charts/equity-chart.tsx` + `chart-model.ts` |
| `charts/correlation-heatmap.tsx` (+`.test.tsx`) | DOM-grid diverging heatmap, sticky labels | `backtest-analytics/charts/heatmap-chart.tsx`, `strategy/sweep.tsx:131` |
| `multi.module.css` | feature styles | `strategy/strategy.module.css` |
| `fixtures/mock-multi-bundle.json` | DEMO/engine-less fixture bundle | `backtest-analytics/fixtures/mock-bundle.json` |

### Modified — existing files

| File | Change |
|---|---|
| `packages/contracts/schemas/backtest-multi.schema.json` | **new** schema file (§2.1); regenerate `src/generated/contracts.ts` + `validators.cjs` (`pnpm contracts:gen`) |
| `packages/contracts/fixtures/backtest-multi.fixture.json` | **new** shared fixture (§2.1) |
| `packages/contracts/src/validation.ts` | add `isMultiBundle` (§2.3) |
| `packages/contracts/src/client/ports.ts` | `MultiClient` port + `BackendClients.multi` (§2.2) |
| `packages/contracts/src/client/http.ts` | `HttpMultiClient` (§2.2) |
| `packages/contracts/src/index.ts` | re-export new port types if not covered by `client/ports` glob (`index.ts:11-21`) |
| `packages/contracts/tests/http-clients.test.ts` | route-shape tests for the new client |
| `packages/mock-provider/src/strategy/` (or new `multi/`) | `DemoMultiClient` + seeded runs; export via `mock-provider/src/index.ts:12-17` |
| `packages/feature-registry/src/types.ts` | two `TerminalEventMap` entries (§1 navigation, `types.ts:197-266`) |
| `apps/web/src/composition/clients.ts` | wire `HttpMultiClient` / `DemoMultiClient` + capability name (`clients.ts:149-246`) |
| `apps/web/src/composition/features.ts` | register `MULTI_BACKTEST_FEATURE` in `extensionFeatures()` (`features.ts:79-88`) |
| `apps/web/src/features/strategy/history-tab.tsx` | "Multi runs" section listing `listMultiRuns()` rows; Open report emits `multi-backtest.openReport` (`history-tab.tsx:138-241`) |
| `apps/web/src/features/strategy/index.ts` | subscribe `strategy.openSavedRun` → `controller.openSaved` + show panel (`index.ts:44-85`) |
| `apps/web/e2e/multi-backtest.spec.ts` | **new** DEMO e2e (§4) |
| `docs/USER_MANUAL.md` (Backtests, ~:311-342) + `docs/FEATURE_STATUS.md:16` | Task 12 documentation work — UI spec only notes the anchor points |

Untouched by design: `crates/**`, `joseph-market-engine/src/**` (other agents),
`strategy-properties.ts`/`strategy-properties-dialog.tsx` (reused as-is — the dialog's
`onApply(settings)` contract already carries `from_ms`/`to_ms`, `strategy-properties.ts:219-240`).

## 4. Testing approach (per monorepo conventions)

1. **Unit (vitest `web` project, jsdom)** — `multi-report-model.test.ts`: pure transforms over
   the fixture bundle (row sorting, leaderboard labels, heatmap cell colours incl. null cells,
   breakdown key formatting, fraction-vs-percent rendering per §2.1 units). Mirror
   `report-model.test.ts` / `equity-model.test.ts` style.
2. **Component (Testing Library + fake context)** — `instrument-picker.test.tsx` (search via
   demo client, chip resolve adds members with timestamp label, watchlist import dedupes),
   `multi-launch.test.tsx` (properties dialog reuse: range validation message from
   `formProblems`, `strategy-properties.test.ts:1-153` precedent), `multi-progress.test.tsx`
   (fake timers, 1 s poll, failed-instrument row, cancel), `multi-report-panel.test.tsx`
   (both tabs render from fixture, per-symbol Open report emits the event, empty/DEMO states).
   Use `createFakeContext`/`renderFeature` (`features/trading/testing/fake-context.tsx`) and
   `data-testid`s as in `history.test.tsx:39-58`.
3. **Contracts** — new fixture validated by ajv (`fixtures.test.ts`) and by the Python suite
   (`test_shared_fixtures.py`) automatically once the file exists; `http-clients.test.ts`
   covers the new routes' request shapes; `contracts:check` in CI guards regeneration.
4. **Architecture** — `tests/architecture/boundaries.test.ts` (dependency-cruiser) must stay
   green: the new feature imports only `@joseph/*` packages, sibling features and shell
   primitives; no chart-library imports (`features-use-chart-port` rule,
   `.dependency-cruiser.cjs`); `composition/features.test.ts:24-44` proves DEMO activation and
   clean disposal of the new feature.
5. **E2E (Playwright, DEMO)** — `apps/web/e2e/multi-backtest.spec.ts`: load terminal, open
   *Multi backtest* panel (`openPanel` helper, `trading-helpers.ts:22-30`), pick instruments via
   search + a preset chip, launch against the demo client, watch progress complete, open the
   Multi Report, verify headline/leaderboard/heatmap render, deep-link a per-symbol report into
   the Strategy Report, and confirm the run appears in the strategy *History* tab — this is the
   plan's verification criterion at `plans/...-v1.md:52`. Fullstack e2e
   (`e2e-fullstack/`) stays untouched until Task 9 routes exist.

## 5. Sequencing vs Tasks 6/8/9

**Buildable now against fixtures (no engine dependency):**
- Schema + generated types + fixtures + `isMultiBundle`/parse gate (§2.1, §2.3) — the bundle
  contract is already frozen in Rust (`bundle.rs`, contract test green per plan Task 1 `[x]`).
- Whole feature UI behind a `MultiSource` seam like `AnalyticsSource`
  (`data-source.ts:33-47`): mock source serves `fixtures/mock-multi-bundle.json`; every
  component, the model, heatmap, charts, picker (search/watchlist endpoints already exist:
  `ports.ts:240,284-330`) and all unit/component/e2e-DEMO tests.
- `DemoMultiClient` in mock-provider so DEMO mode exercises launch→progress→report end to end.

**Blocked on Task 6 (group routes):** preset chips + `resolveGroup` wiring and the
resolution-timestamp label. Interim: chips can render from a static preset list constant
(ids/names are already fixed in `groups.rs:166-178`) with resolution disabled.

**Blocked on Task 9 (multi-run routes):** launch, status polling, history list, delete, and the
per-run-id deep link. Interim: the launch button posts through the seam which the demo client
answers; the engine wiring swaps the source only.

**Blocked on Task 8 decision:** pooled-equity series (§2.4) — raise early; it is the only
contract shape question that changes Rust output.

Suggested order: contracts+fixtures → feature skeleton + picker (existing endpoints) → model +
report panels (fixture) → demo client + e2e → swap in engine client when Tasks 6/9 land →
History-tab integration + events.

## 6. Effort and risk notes

- **Effort (rough, terminal-only):** contracts/schema/fixtures 1–2 d; picker 2–3 d (search UI
  exists in shell but must be re-cast as multi-select); launch+properties reuse 1 d (dialog is
  reusable as-is); progress+history 1–2 d; report panels (11 sections, 2 tabs) 3–4 d; charts
  1–2 d; tests/e2e 2–3 d. ≈ 11–17 dev-days, excluding Tasks 6/8/9 engine work.
- **Payload size for 50+ instruments:** the bundle is summary-only by design — per-symbol
  tables are 21 numeric-ish fields × N rows and per-symbol *time breakdowns deliberately stay
  behind the crate API* to avoid bloating the summary (`bundle.rs:14-17`). The heavy data
  (equity curves, trade lists, full Strategy Reports) stays in the stored per-instrument runs and
  is fetched lazily per instrument id — matching plan risk #2 (`plans/...-v1.md:59`) and the
  deep-link design here. The correlation matrix is the quadratic term: N=50 → 2,500 cells
  (fine for a DOM grid, ~N² divs); N=200+ → 40,000 cells, so the heatmap should cap rendered
  rows (e.g. top 50 by |average pairwise| contribution or a venue filter) or switch to canvas.
  The DOM-grid approach of `heatmap-chart.tsx` is acceptable to N≈100; beyond that, virtualise.
- **Riskiest integration points:**
  1. **Pooled-equity series absent from the bundle** (§2.4) — the Summary tab's headline chart
     has no data source today; needs a Task 8 contract decision before the chart ships.
  2. **Task 9 shape drift** — `MultiRun`/progress field names are not yet frozen; keep them
     behind the `MultiSource` seam and the §2.2 port so a rename touches one client + one model.
  3. **Unit mix-ups** — fractions (`win_rate`, `time_in_market_frac`) vs percents
     (`pooled_episodes[].max_drawdown`, `max_drawdown_99`) vs raw ratios coexist in one bundle
     (§2.1); encode units in schema descriptions and unit-test the formatters.
  4. **Deep link into stored single runs** depends on Task 9 storing per-instrument `run_ids`;
     without them the per-symbol tab degrades to "show on chart" only.
  5. **History-tab coupling** — adding a multi-runs section to `history-tab.tsx` touches the
     single-run feature; keep it additive (separate table + event emit) so
     `history.test.tsx:47-130` stays green (plan parity guard, `plans/...-v1.md:53`).
  6. **DEMO parity** — `composition/features.test.ts` activates every feature in DEMO; the
     demo client must implement the full port or activation fails the architecture test.